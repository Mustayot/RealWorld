# Project skills

The repository retains three entry-point skills and their four required
companion skills under [`.agents/skills/`](../../.agents/skills/), pinned to
[Matt Pocock's skills](https://github.com/mattpocock/skills/tree/1429e4df7b36da88b03123bbe70dd62bb512bc18)
at `1429e4df7b36da88b03123bbe70dd62bb512bc18`, with complete supporting files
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

## Automatic selection

Every agent evaluates these triggers when starting or resuming an issue,
and again when the task changes materially. Select the matching entry
point without waiting for the maintainer to name it.

| Task condition | Required route |
| --- | --- |
| A genuinely uncertain decision path spanning multiple sessions, with unresolved decision dependencies | `wayfinder` |
| An explicit architecture review or evidence of systemic shallow modules, coupling, or navigation friction | `improve-codebase-architecture` |
| Designing or materially changing an interface, module seam, ownership boundary, or testability | `codebase-design` |
| Routine bug fix, documentation edit, dependency bump, or well-specified implementation without architectural decisions | No entry-point skill required |

Use the most specific applicable skill, not all three. Wayfinder may
identify an architectural decision that warrants one of the design
skills; Improve Codebase Architecture already calls Codebase Design.
Load the companion skills only when requested by the selected workflow.
If the host does not discover the project skill or only exposes a
manual-only global copy, read the canonical repository
`.agents/skills/<name>/SKILL.md` and its relevant references directly
and apply the same workflow. Do not ask the user to activate it.
A delegated agent receives the relevant skill path and reads it once
when it owns that stage of the task.

Automatic selection is not authorization to create issues, publish
branches, perform live research, launch unnecessary agents, or halt
unrelated authorized implementation. For a human decision, stop only
dependent work and record a compact checkpoint. Architecture
analysis does not require a human choice before every scoped edit:
apply delegated engineering decisions within the issue's constraints;
seek input only for genuinely reserved decisions. Use the existing
issue/PR rather than opening a new map or ticket for a known solution.
A missing Wayfinder label or tracker capability triggers the manual
decision route, not repeated setup or a demand for manual invocation.

All other general-purpose skills, including `code-review`, `tdd`,
`implement`, `handoff`, `grill-with-docs` and `retro`, remain
available from the maintainer's separately installed upstream suite;
they are not duplicated here. A compatible project-scope client may
discover the seven retained skills. If the host also discovers a global
copy, use one definition rather than loading both. The repository does
not modify the host's installed suite.

## Local adaptation and conflicts

The three entry-point descriptions and invocation flags are adapted
locally to support automatic selection. Each retained SKILL.md now has a short, authoritative RealWorld execution
contract overriding conflicting generic instructions. The two codebase-design
references also adapt delegation, dependency and test-retirement guidance.
Other bundled references remain upstream examples, not required workflows. Codex metadata
enables implicit invocation for these three entry points only; the four
companions are loaded on demand by their parent workflow. Existing
global skill invocation policies are not changed. Repository
[invariants](../../AGENTS.md), permissions, [domain docs](domain.md),
review authority and [validation matrix](../development/build-and-test.md)
override conflicting generic skill instructions.

- Prefer autonomous delegated engineering decisions; reserve questions for
  genuine human authority or intent. Do not impose one-ticket sessions,
  fixed agent counts, mandatory reports or fixed prototype formats.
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
preserve license and references, reapply the three automatic entry-point
descriptions and policies (including removal of manual-only front matter),
keep the four companion policies explicit-only, preserve the execution
contracts and local design reference changes, and inspect the diff before
committing. Compare changed upstream paths rather than assuming every new
commit affects the retained skills. Update the exact imported
Markdown list in [the repository checker](../../scripts/check_repository.py)
if file paths change. Do not auto-follow upstream main or auto-install
in CI. Use `git diff -- .agents/skills` and ordinary repository checks.
