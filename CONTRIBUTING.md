# Contributing to RealWorld

RealWorld is a research prototype. Read [AGENTS.md](AGENTS.md) before editing;
it defines the architecture and evidence constraints for humans and agents.

## Branches and reviews

Start from the current `main` on a short-lived branch such as
`docs/evidence-index`, `fix/cli-resume` or `maintenance/ci`. Record the base
commit and check the worktree; preserve unrelated edits. Keep changes scoped.
Resolve conflicts deliberately rather than accepting a whole side; rerun
affected checks after integration. Before merging, review the actual diff,
CI and any recorded limitations. Do not merge or publish without the
maintainer's authorization.

Use the [agent workflow](docs/development/agent-workflow.md) for task readiness,
decision dependencies, interrupted sessions and handoffs. For new work,
choose the implementation or investigation issue form when appropriate.

For parallel edits, name an integrator and agree on ownership of overlapping
files, interfaces and generated outputs. The integrator reviews the combined
diff and verifies the applicable checks on the combined tree. A matching
CI run can supply those results. Recheck affected behavior if integration
changes the tree after validation.

## Durable topic checkpoints

For authorized work, promptly commit and push each coherent implementation
phase to the topic branch you own. Inspect the outgoing diff and run the
applicable [publication checks](docs/development/provider-qualification.md#publication-check)
before pushing. Do not wait for the full test suite, CI or independent
review once a phase is safe to publish. For long work, push coherent WIP
checkpoints regularly and before planned pauses or handoffs. Open a draft
PR for work that needs review while implementation or verification is
incomplete. Record the published head SHA, what is unfinished and which
checks passed, failed, are pending or did not run.

An independent reviewer starts from the exact head SHA published on
GitHub, not from a local patch, backup or unpublished commit. Verify the
GitHub head and record that SHA and the comparison base with the findings.
Recheck the affected changes and evidence if the head changes. A checkpoint,
review or CI result for a different revision does not verify the new one.

After an interruption, executor reset or reconnect, inspect the GitHub
topic branch or PR first. Fetch the branch and recover from its verified
head before resuming writes. Compare any surviving unpushed work against
that head and preserve it privately if safe. If the remote or publishable
work is unavailable, state what could not be recovered or pushed; do not
treat a local copy as a published checkpoint or overwrite unfamiliar work.

Never push credentials, private configuration, private research records or
other sensitive material, including on draft branches. Checkpointing does
not authorize publication or release, change lineage or research rules, or
relax final review and CI gates. Never merge WIP, unreviewed or unverified
work into `main`.

## Commits

Use [Conventional Commits 1.0.0](https://www.conventionalcommits.org/en/v1.0.0/)
for new commits, in English:

```text
<type>[optional scope]: <description>

[optional body]

[optional footer(s)]
```

Use a concise imperative description that identifies the actual change.
Scope is optional and describes a real module or responsibility. Avoid
generic messages such as `update`, `fix again`, or `final fix`. Use the body
for the reason, consequences and important decisions. A breaking change
uses `!` and/or a `BREAKING CHANGE:` footer per the specification.

| Type | Use |
| --- | --- |
| feat | New behavior |
| fix | Defect correction |
| docs | Documentation only |
| refactor | Restructure without intended behavior change |
| perf | Performance improvement |
| test | Test additions or corrections |
| build | Build system or dependencies |
| ci | Continuous integration |
| chore | Repository maintenance |
| style | Formatting without behavior change |
| revert | Revert a prior change |

Each commit should be independently reviewable. Inspect the staged diff,
check whitespace and report scoped verification. Do not delay a safe
[topic checkpoint](#durable-topic-checkpoints) for final validation.
The repository checker validates new non-merge subjects and accepts
Git-generated revert messages. Fold local fixup/squash commits before
marking the PR ready. Preserve published history when correcting style.

Examples:

```text
docs: clarify research evidence boundaries
fix(cli): preserve command parsing on reopened sessions
ci: validate offline feature combinations
```

## Verification and documentation

Use English for engineering documents, agent handoffs, review reports and PR
descriptions, subject to the explicit exceptions in the documentation policy.
Direct maintainer communication may use the maintainer's preferred language.

Follow the [coding style guide](docs/development/coding-style.md) for new
and modified code. Review changes against its design and testing principles.
Use the [build and test matrix](docs/development/build-and-test.md) and
[documentation policy](docs/development/documentation-style.md). Documentation
changes require format and internal-link checks and review of paired language
versions; changes to Rust, tests, build inputs or CI require the relevant Rust
matrix and source-lineage checks. For authorization-sensitive changes, review
negative tests as well as successful cases. Never run ignored live experiments
as a substitute for offline verification. See the
[operator runbook](docs/development/operator-runbook.md).

## Pull request descriptions

Use English titles in the same Conventional Commits format as commit subjects.
Use the [PR template](.github/pull_request_template.md) to explain the change
and its verification. Omit optional sections that do not apply. Report actual
validation commands and results, including skipped or blocked checks. Do not
claim unexecuted checks passed. Describe compatibility impacts and changes to
public claims where applicable. A CI success is not an R1 research GO.
The independent PR metadata workflow checks the title and requires one
nonempty level-two Summary section followed by one nonempty level-two
Validation section. Template comments do not count as content. It runs on
creation, code updates, reopening and metadata edits, including draft PRs.
Changing draft status alone does not rerun either workflow. Structural
conformance does not verify the reported commands, results or claims.
Require both the Quality gate and PR metadata check before merging; see
[CI protection and rollout](docs/development/ci-infrastructure.md#repository-protection).

## Versions and artifacts

The package version is in `Cargo.toml`; the research snapshot name and Git tag
are separate from a GitHub Release. Record notable changes under Unreleased
in [CHANGELOG.md](CHANGELOG.md) using Keep a Changelog categories. Only an
authorized release operation updates the package version, creates a new tag or
publishes a release. Never move an existing tag or rewrite historical measurements.
Record the exact commit, toolchain, platform, feature set, build profile and
artifact hashes when publishing build products.

Runtime output, local archives, credentials and approval material are outside
the public source tree. Preserve immutable fixtures and evidence by byte;
see [the evidence index](docs/evidence/README.md) and
[research publication rules](research/evidence/README.md).
