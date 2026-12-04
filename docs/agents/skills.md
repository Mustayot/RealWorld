# Project skills

First-party, self-contained skills in [`.agents/skills/`](../../.agents/skills/)
adapt established engineering ideas to RealWorld. No external skill,
setup, label provisioning, installation or synchronization is required.

## Automatic selection

Evaluate the task at start, resume or material scope change. Select the
most specific matching route without a user command.

| Condition | Project skill |
| --- | --- |
| Unresolved evidence or dependent decisions obstruct an exploratory research/design path | [rw-wayfinding](../../.agents/skills/rw-wayfinding/SKILL.md) |
| Substantive architectural review or observed systemic coupling/locality/testability friction | [rw-architecture-review](../../.agents/skills/rw-architecture-review/SKILL.md) |
| Material interface, dependency seam, ownership or test-surface design | [rw-interface-design](../../.agents/skills/rw-interface-design/SKILL.md) |
| Bounded implementation, routine bug fix, documentation or dependency update with clear contracts | None |

Read the applicable repository SKILL.md directly if the host lacks
discovery or implicit invocation. Names are project-specific to avoid
collisions with globally installed skills. A delegated agent receives
only the relevant path and context; reuse already loaded instructions.
A second route is useful only if the work actually changes character.

Skills do not expand authority, require an interview or add approval
gates. Resolve facts and delegated engineering choices autonomously.
Stop dependent work for genuinely reserved decisions, missing inputs or
authority; do not repeatedly retry or pause unrelated work.
[AGENTS.md](../../AGENTS.md), the existing issue scope and
[validation matrix](../development/build-and-test.md) remain authoritative.
Use existing issue/PR records, terminology and ADRs.

## Maintenance

Revise first-party instructions only in response to observed friction or
changed project constraints. Keep the skill body short and link canonical
references rather than copying them. For a new skill, use a unique
`rw-` name, a matching SKILL.md with a task-specific description, and
agents/openai.yaml with implicit invocation enabled. Update the selection
table above; it is the canonical routing index. Supporting resources are
allowed when needed. The regression checks discover the skill directories
and verify their registration and invocation settings without a fixed
inventory. Other host skills are optional, never prerequisites or a
substitute for project invariants.

The [workflow evaluation](../development/agent-workflow-evaluation.md)
records the inspiration, rejected mechanisms and verification limits.
