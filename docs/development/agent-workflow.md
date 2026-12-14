# AI-assisted development

This is a routing guide, not a new research methodology.
[AGENTS.md](../../AGENTS.md) and [CONTRIBUTING.md](../../CONTRIBUTING.md)
remain authoritative. Reuse GitHub, Git, Cargo, nextest and existing CI.

## Start and choose a route

Read the issue and comments, dependencies and existing PRs. When resuming,
follow the [remote recovery rule](../../CONTRIBUTING.md#durable-topic-checkpoints)
before trusting a local checkout. Locally run `git status --short --branch`,
`git rev-parse HEAD` and `git diff --stat`; inspect relevant changes before
creating or resuming a branch. Do not overwrite unrelated edits or duplicate
implementation.

| Situation | Action |
| --- | --- |
| Outcome and constraints are clear | Implement the smallest sufficient verifiable slice. |
| A missing fact can be resolved | Inspect relevant source, ADR or existing evidence; run a bounded offline probe if needed. Record the result and continue if resolved. |
| Product or research decision is genuinely unresolved | Define the question and evidence/stopping rule using the investigation form. Keep competing hypotheses and inconclusive outcomes visible. |
| Human decision, authority, material or prerequisite is missing | Stop the dependent action; record the exact question, options, evidence, owner/prerequisite and next safe action. Continue only independent authorized work. |
| Multi-session investigation | Use an existing parent issue as the map; create only sharp decision tickets and native dependencies where useful. Do not pre-plan the unknown. |

Apply the [automatic skill selection](../agents/skills.md#automatic-selection)
at the start, resume, or material change of scope. Do not wait for a
manual skill command or load irrelevant skills.

Read the [domain docs](../agents/domain.md) and relevant rows of the
[module map](../architecture/module-map.md), not all historical research.
Start with the owning subsystem directory and its private children. Inspect
`src/lib.rs` and the relevant `mod.rs` for the actual Rust module path;
physical paths and logical module names can differ for compatibility. Expand
`git grep -n` to other directories when a caller or invariant crosses an owner
boundary. Use `cargo metadata --locked --no-deps --format-version 1` for actual
Cargo target names and the current nextest inventory for exact test selectors.
The [module organization rules](coding-style.md#module-organization) govern
new module placement and compatibility changes. For research claims use
[known limitations](../limitations/known-limitations.md) and
[methodology](../../research/methodology/README.md).

## Iterate and validate

Use [targeted commands](build-and-test.md) for affected behavior.
Establish a reproducer or failing regression where applicable, then fix
and rerun. Expand coverage for cross-boundary changes to persistence,
authorization, provider wire, source lineage or privacy. Use actual
offline Demo smoke for player-visible changes, with a disposable session.
Never weaken a guard or retry a live send to save time.

The existing quality workflow runs required final checks on the proposed
merge. A matching successful run can supply full validation instead of
repeating the entire suite in every agent session. A local targeted pass,
skipped job, stale SHA or pending CI is not full verification. Investigate
the first failing step, targeted test and existing artifacts rather than
downloading all logs or rerunning every job. Rerun infrastructure failures
only after identifying the reason; do not retry deterministic failures
unchanged. Inspect the pinned toolchain and existing environment before
installing missing tools. Do not substitute a live run for offline tests.

## Handoff and review

Before creating or updating a pull request, reread the PR requirements in
[CONTRIBUTING.md](../../CONTRIBUTING.md) and the
[PR template](../../.github/pull_request_template.md) at the current revision.
Check the actual title, description, tested revision and validation evidence;
do not rely solely on an earlier agent handoff or a cached summary.
Correct PR metadata directly rather than rewriting published commits.

Use one branch or isolated `git worktree` per independent write task
where supported; keep caches local and do not share runtime databases or
writable output directories. A single writer owns overlapping paths.
Use the [durable topic checkpoint rules](../../CONTRIBUTING.md#durable-topic-checkpoints)
throughout implementation, not just at handoff. Give independent reviewers
the GitHub checkpoint, exact base and published head SHA, issue, changed
paths, relevant standards and validation links. They start from that exact
published revision and do not edit, merge or delegate writes unless asked.

Record a compact checkpoint in the draft PR, or record the blocker in the
existing issue when there is no published branch:

```text
Issue / base SHA / GitHub topic branch / published head SHA (or not pushed)
Outcome and explicit exclusions
Changed paths and decisions (links, not duplicated text)
Validation: command, scope, exit/result, evidence location
Remaining work or blocker: precise question/prerequisite and owner
Next safe action
```

After recovering the remote branch, inspect the actual status and diff.
Reuse results only for the matching candidate and environment. Do not replay
completed side effects, repeat setup or wait indefinitely for unavailable
maintainers. Keep sensitive logs and operator material out of public
issues. Review the issue/spec and engineering standards separately.
Record recurring friction in the existing issue or PR and improve
canonical tools or documentation only when the benefit is clear.

## Delegate only when it saves work

Work directly for routine, well-specified changes. Do not require a
separate planner or reviewer for every edit. Escalate only when a real
decision, cross-boundary correctness risk, failed diagnosis or conflicting
evidence requires it. Delegate only within the maintainer's authorized
workflow. The repository imposes no model, provider, reasoning-effort or
budget selection; follow the maintainer's choices.

For a bounded delegation, send the existing issue/PR, immutable base and
branch, owned paths, outcome, relevant invariants, permitted tools and
acceptance checks. Give the executor authority to inspect and implement
within that boundary. The existing PR checkpoint above is also the return
contract: require the published head SHA or an explicit blocker, actual
test results and remaining work. Do not demand a duplicated implementation
narrative. Use the available host delegation mechanism; do not add another
scheduler or spawn recursive reviewers by default.

| Returned state | Leader action |
| --- | --- |
| Completed | Verify commit identity, changed paths and evidence; review the changed behavior rather than independently rebuilding it. |
| Partial | Resume from the recorded commit; assign only the remaining verifiable slice if another attempt is justified. |
| Blocked | Stop dependent work; record the missing human decision, tool or prerequisite. Do not retry the same request or replace the executor automatically. |
| Failed verification | Use the failing check and actual diff; send a targeted correction if independently resolvable, or escalate the precise risk. |
| Missing or inconsistent report | Inspect branch/PR status and evidence before any retry. Do not assume no side effects occurred. |

A reviewer starts read-only. If a correction is needed, return a specific
finding to the writer, or explicitly transfer write ownership. A single
review can examine spec and standards separately; use independent
parallel reviewers only when risk justifies the extra context. Final
verification belongs to the integrated candidate, not each agent separately.
Limit each dispatch to a concrete deliverable. Set attempt and time/cost
bounds in the host where supported; after the bound or a repeated
unchanged failure, checkpoint and stop or escalate rather than looping.

Architecture work remains coordinated with Issue #15.
