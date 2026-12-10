# Agent workflow evaluation

**Current disposition (Issue #69): DEFERRED / NOT PLANNED FOR THE CURRENT
PHASE** for the remaining skill activation, behavioral compliance and
efficiency measurements. Issue #18 remains closed. The implementation,
static verification and completed engineering work below are preserved;
no new activation or measurement work is authorized by this disposition.
See [GAP-008](../limitations/debt-inventory.md#provider-operations-and-quality).

## Baseline and observed friction

Issue #18 was inspected at integrated main
`7bcf379a6bc67f5b06a0f9e60d3b3bfceaf2b9b6` (PR #17, Issue #16).
The tracked tree has 578 entries including directories. It already has
a module map, terminology, ADRs, a source-lineage guard, bounded test
fixtures, nextest and an exhaustive quality gate. Issue #15 remains the
place for deeper architecture work. No session transcript, token telemetry
or maintainer workstation was accessible; the following are repository
observations, not measured agent behavior.

| Observed at baseline | Implemented response |
| --- | --- |
| No distinct issue forms for known implementation versus uncertain investigation | Two native GitHub forms, optional dependency/authority fields, no automatic dispatch. |
| Semantic filenames differ from preserved historical Cargo selectors | Direct metadata discovery and canonical map links; no renaming or generated inventory. |
| Repeated locked, feature and profile flags in local commands and CI | Native Cargo aliases reused in CI without changing checks, features, partitions or filters. |
| Instructions lack explicit readiness, blocked-work and recovery routing | Linked guide, issue/PR checkpoint, explicit review scope and stop condition. |
| Existing vocabulary and evidence could be duplicated by generic skill setup | First-party skills reuse the canonical terminology, ADRs and tracker. |

## Upstream implementations inspected

- Course Video Manager at
  [aae5d13](https://github.com/mattpocock/course-video-manager/tree/aae5d135d16485672553f06cd083b5d1e970c3fb):
  [agent entry point](https://github.com/mattpocock/course-video-manager/blob/aae5d135d16485672553f06cd083b5d1e970c3fb/CLAUDE.md),
  [targeted testing](https://github.com/mattpocock/course-video-manager/blob/aae5d135d16485672553f06cd083b5d1e970c3fb/docs/agents/testing.md),
  [quality workflow](https://github.com/mattpocock/course-video-manager/blob/aae5d135d16485672553f06cd083b5d1e970c3fb/.github/workflows/test.yml),
  [implementation prompt](https://github.com/mattpocock/course-video-manager/blob/aae5d135d16485672553f06cd083b5d1e970c3fb/.sandcastle/implement/prompt.md),
  [review prompt](https://github.com/mattpocock/course-video-manager/blob/aae5d135d16485672553f06cd083b5d1e970c3fb/.sandcastle/review/prompt.md)
  and [bounded retries](https://github.com/mattpocock/course-video-manager/blob/aae5d135d16485672553f06cd083b5d1e970c3fb/.sandcastle/run-with-retry.ts).
  It uses isolated worktrees, vocabulary, ADRs, targeted local checks,
  exhaustive CI, lint ratchets and actual application verification.
  Its agent workflows check for existing PRs and bound attempts. Reuse
  RealWorld's quality and offline Demo gates rather than adopting
  application-specific lints or browser infrastructure. No auto-merge,
  Sandcastle service, agent runner or new credentials are introduced.
- [Matt Pocock's engineering skills](https://github.com/mattpocock/skills/tree/1429e4df7b36da88b03123bbe70dd62bb512bc18/skills/engineering)
  at `1429e4df7b36da88b03123bbe70dd62bb512bc18`: Wayfinder separates
  decisions from executable tickets; Grill with Docs preserves domain
  language; Codebase Design emphasizes depth and locality; Improve
  Codebase Architecture scopes exploration; To Tickets uses verifiable
  slices and blockers; Implement uses targeted feedback; Code Review
  separates standards from spec; Retro fixes observed friction. Setup
  supplies tracker/domain pointers. Use the underlying ideas, not the upstream skill text or dependency graph. The maintainer's separate installation is unaffected.
  Architecture deepening belongs to #15.
- [Cargo aliases](https://doc.rust-lang.org/cargo/reference/config.html#alias),
  [Cargo metadata](https://doc.rust-lang.org/cargo/commands/cargo-metadata.html),
  [nextest selection](https://nexte.st/docs/selecting/) and
  [Git worktrees](https://git-scm.com/docs/git-worktree) provide native
  tools. GitHub issue forms and issue dependencies reuse the existing tracker.

## Additional independent implementations

- [Symphony specification](https://github.com/openai/symphony/blob/be10a1b79df723d6d7612b5651c8522704dafb2e/SPEC.md)
  uses stable issue/workspace identities, eligibility checks, claims,
  bounded concurrency, attempt state and reconciliation. Adapt return-state
  and retry discipline to issue/PR checkpoints; do not deploy a new tracker,
  polling service or persistent runner.
- [Aider's repository map](https://github.com/Aider-AI/aider/blob/5dc9490bb35f9729ef2c95d00a19ccd30c26339c/aider/repomap.py)
  caches tags, ranks definitions and references and fits a token budget.
  Reuse the existing module map, Git symbol search and Cargo metadata first.
  A new indexing service is not justified by the observed selector
  mismatch; consider existing repo-map tooling only if navigation traces
  show a remaining bottleneck.
- [rust-analyzer's repository guidance](https://github.com/rust-lang/rust-analyzer/blob/8331f2ce9a3b914946c6ae16befe4d13b4c2cfc4/AGENTS.md)
  routes readers to relevant architecture/testing docs and nearest
  existing harnesses, runs narrow tests before wider checks and guards
  generated outputs. Adopt locality and targeted fixtures; retain
  RealWorld's distinct contribution and fail-closed policies.
- [Vercel skills CLI installer](https://github.com/vercel-labs/skills/blob/71e158fd4abf3aa2f1c9d51d06e83d74a1cfa862/src/agents/installer.ts)
  uses project `.agents/skills` as a canonical directory for compatible
  agents and offers copying/linking. Use native project discovery for first-party instructions, without an
  installer, symlink scheme or dependency manager.
- [OpenAI harness engineering](https://openai.com/index/harness-engineering/)
  recommends short entry-point instructions backed by navigable sources
  of truth. [Evaluating AGENTS.md](https://arxiv.org/abs/2602.11988)
  reports that extra generated context can increase cost without reliable
  accuracy gains; this is not a RealWorld benchmark. Keep mandatory
  instructions small and skill activation conditional on the task.

## Cross-model efficiency and evidence

The [delegation workflow](agent-workflow.md#delegate-only-when-it-saves-work)
uses the same task/return contract for implementation, review or a single
direct agent. Model, provider, reasoning effort and budget are selected
by the maintainer, not prescribed by the repository.
A completed commit is reviewed, not reimplemented; missing inputs stop
dependent execution, and host budget/attempt bounds govern retries.
Reuse linked artifacts rather than copying their full contents. This targets reported duplicated work and unattended
blocking, not measured quota savings.

When evaluating ordinary tasks, record issue/base/head, model/effort
only if useful and available, tool calls, elapsed time, failed or repeated commands,
accepted diff and verification outcomes. Compare like scope and evidence
standards; do not treat interrupted or unobserved phases as free.
Do not add a telemetry service, publish private logs or require paid-model
A/B experiments.

## Skill invocation verification

The three first-party entry points have task-specific descriptions,
unique project names and enabled implicit invocation. The root agent
guide requires task-based routing with a direct-file fallback for clients
that cannot invoke a discovered skill. The repository regression suite
discovers project skills and checks their canonical registration, invocation
settings and ordinary Markdown rules without fixing the inventory size.
This protects configuration, not probabilistic model compliance.

Use ordinary work or a local smoke session to check positive and negative
activation without a paid-model comparison: a multi-session uncertain
research issue should select `rw-wayfinding`; a broad architectural health
review should select `rw-architecture-review`; a concrete module
interface redesign should select `rw-interface-design`; a routine typo fix
should select none. Inspect the actual skill invocation or file-read
trace, not just the agent's assertion. If a matching task fails to
activate, inspect skill discovery, duplicate host definitions and the
trigger description before adding more instructions. The current
repository session cannot execute local Codex to verify these traces.

## Verification and limitations

Static comparison checks that expanding the shared aliases preserves
the prior CI command argument sets, including locked/offline operation,
profile, partitions, targets and features. Flag order changes only.
Relative link targets and form field IDs are also checked before commit.
No source, fixtures, lockfile or source-lineage bytes are changed.

Exercise bounded implementation using the implementation form and the
existing product test surface:
`cargo rw-test --lib -E 'test(product_demo::)'`.
Exercise feature-gated work using
`cargo rw-test-research --test admission_live_entry_preflight`.
A selector matching nothing must fail. Nextest does not cover doctests;
the existing CI runs those separately.

For unresolved research, use an existing R1 issue to identify missing
evidence or human decisions. An unapproved live send remains blocked
even if its test target is known. Record a draft PR checkpoint and
resume from its revision; do not claim a new R1 result.

The GitHub connector can inspect and commit text and inspect CI, but
remote text review does not execute the pinned Rust toolchain. Alias execution, live form rendering after merge, actual
agent-session outcomes and matched full CI require separate verification.
No quota savings, faster wall time or research validity are claimed.

## Skill suitability follow-up

Review of the previous seven-skill candidate found conflicting instructions:
Wayfinder prescribes one-ticket sessions, labels, mandatory interviews and
subagents; the architecture workflow requires an HTML report and human
selection; the design references prescribe fixed parallel alternatives
and adapter-count heuristics. The local override layer did not remove
those instructions or the recurring synchronization cost.

| Retained idea | Native adaptation |
| --- | --- |
| Progressive discovery and a decision frontier | Resolve the next evidence-dependent question, update the existing issue only when useful, and implement resolved slices. |
| Domain modeling, research and prototypes | Use canonical terminology/ADRs, primary evidence and bounded offline probes as needed; no companion prompts. |
| Deep modules, cohesion, coupling and locality | Trace real callers and change propagation; protect independent trust boundaries and avoid file-count metrics. |
| Small interfaces and alternative designs | Compare credible options proportional to risk; explicit Rust ownership and contracts, no fixed agent count or speculative adapters. |
| Testability | Exercise observable behavior and failure contracts; preserve distinct invariant and research coverage. |

The replacement is independently authored, with no vendored upstream
files or synchronization obligation. Project names are distinct from
the globally installed suite. The previous 22 imported skill files
become six project files (three instructions and three metadata files).
No changes to the existing issue forms, delegation contract, Cargo
aliases or quality matrix are needed for this replacement.
Actual agent activation, behavioral compliance and quota savings remain
unverified; static configuration tests cannot establish them.
