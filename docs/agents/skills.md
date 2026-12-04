# Project skills

The repository retains three entry-point skills and their four required
companion skills under [`.agents/skills/`](../../.agents/skills/), pinned to
[Matt Pocock's skills](https://github.com/mattpocock/skills/tree/58af1d77d729302e277e034758973e42561a63f8)
at `58af1d77d729302e277e034758973e42561a63f8`, with complete supporting files
and the original [MIT license](../../.agents/skills/LICENSE-MATT-POCOCK).

| Entry point | Direct skill dependencies |
| --- | --- |
| `wayfinder` | `grilling`, `domain-modeling`, `research`, `prototype` |
| `improve-codebase-architecture` | `codebase-design`, `grilling`, `domain-modeling` |
| `codebase-design` | No additional skill; bundled design reference files |

`setup-matt-pocock-skills` is a conditional setup prerequisite, not a
runtime dependency: RealWorld already supplies the
[tracker conventions](issue-tracker.md) and [domain docs](domain.md).
Wayfinder's native labels must be provisioned before using its native
workflow; until then use the manual decision route. Additional skills
named by a particular Wayfinder map are task-specific, not fixed
dependencies of this repository.

All other general-purpose skills, including `code-review`, `tdd`,
`implement`, `handoff`, `grill-with-docs` and `retro`, remain
available from the maintainer's separately installed upstream suite;
they are not duplicated here. A compatible project-scope client may
discover the seven retained skills. If the host also discovers a global
copy, use one definition rather than loading both. The repository does
not modify the host's installed suite.

## Local adaptation and conflicts

Skill Markdown and bundled references remain unchanged upstream content.
The project copies' Codex metadata opts out of implicit invocation;
existing global skill invocation policies are not changed. Repository
[invariants](../../AGENTS.md), permissions, [domain docs](domain.md),
review authority and [validation matrix](../development/build-and-test.md)
override conflicting generic skill instructions.

- Do not create a second glossary or ADR tree.
- Do not interview an unavailable human or decide for them.
- Do not spawn parallel or background agents unless supported and
  justified by the task.
- Do not run full test suites redundantly, close issues, publish branches
  or merge as a side effect of a skill.
- Research and prototype skills never authorize live model calls or
  disclosure of evidence. Do not introduce throwaway Rust source into
  the integrated fingerprint or promote prototypes to research evidence
  without review.
- Coordinate architectural changes with Issue #15.

## Updates

Use the existing [skills CLI](https://github.com/vercel-labs/skills)
or a pinned Git checkout to inspect the full source and compare changes.
Retain only the three entry points and their required dependencies,
preserve license and references, reapply the explicit opt-in metadata
and inspect the diff before committing. Update the exact imported
Markdown list in [the repository checker](../../scripts/check_repository.py)
if file paths change. Do not auto-follow upstream main or auto-install
in CI. Use `git diff -- .agents/skills` and ordinary repository checks.
