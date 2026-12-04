# Project skills

Eleven complete skill directories are committed under
[`.agents/skills/`](../../.agents/skills/) from
[Matt Pocock's skills](https://github.com/mattpocock/skills/tree/58af1d77d729302e277e034758973e42561a63f8)
at `58af1d77d729302e277e034758973e42561a63f8`, including supporting references and the original
[MIT license](../../.agents/skills/LICENSE-MATT-POCOCK).
A compatible project-scope client can discover them without a global
plugin or npm installer. Codex metadata opts out of implicit invocation
for all selected skills. Do not also install the same names globally;
on clients without this policy, invoke only the named skill and avoid
redundant installations.

| Need | Installed skill |
| --- | --- |
| Independent review of a concrete change | `code-review` |
| Focused behavior regression and implementation | `tdd`, `implement` |
| Review or design a module seam | `codebase-design` |
| Recover or transfer a session | `handoff` |
| Resolve a real design decision with a human | `grill-with-docs`, `grilling`, `domain-modeling` |
| Explore a multi-session decision frontier | `wayfinder`, `research`, `prototype` |

The last three are opt-in exploration tools, not the default delivery
workflow. Wayfinder also needs the native labels described in
[tracker conventions](issue-tracker.md); until provisioned, use the
decision route manually. A research or prototype skill does not
authorize live calls, push new branches or disclose evidence.
Do not introduce throwaway Rust source into the integrated fingerprint
or promote a prototype to research evidence without review.

## Local adaptation and conflicts

Skill Markdown and bundled references are unchanged upstream content.
Only `agents/openai.yaml` files without an explicit policy were augmented
with `policy.allow_implicit_invocation: false`. The original version and
license remain traceable in Git. Repository [invariants](../../AGENTS.md),
permissions, [domain docs](domain.md), review authority and
[validation matrix](../development/build-and-test.md) override conflicting
generic skill instructions.

- Do not create a second glossary or ADR tree.
- Do not interview an unavailable human or decide for them.
- Do not spawn parallel or background agents unless the host supports
  them and the task warrants it. A single review may cover both axes.
- Do not run full test suites redundantly, close issues, publish branches
  or merge as a side effect of a skill.
- Handoff files are temporary and redacted; durable status belongs in
  the existing issue/PR, not a duplicate tracker.

Other upstream skills (including Retro and its `writing-for-agents`
dependency, To Tickets and Improve Codebase Architecture) are not
installed by default. Inspect or install explicitly when recurring
evidence warrants them. Avoid duplicate skill descriptions and mandatory
orchestration for routine edits.

## Updates

Use the existing [skills CLI](https://github.com/vercel-labs/skills)
or a pinned Git checkout to inspect the full source and compare changes.
For an update, select the same dependency-closed directories from one
reviewed upstream commit, preserve license and references, reapply
explicit opt-in metadata and inspect the diff before committing.
Update the exact imported Markdown list in
[the repository checker](../../scripts/check_repository.py) if file
paths change. Do not auto-follow upstream main or auto-install in CI.
Use `git diff -- .agents/skills` and ordinary repository checks.
Review new skills for dependencies, discovery cost, permissions and
compatibility before adding them.
