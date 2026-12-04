# Issue tracker

GitHub Issues in `Mustayot/RealWorld` are the canonical backlog. Use
the GitHub CLI or an equivalent connected client. PRs are implementation
and review records, not a second backlog.

## Conventions

- Read the full issue and comments; check existing open PRs before
  starting. For CLI use `gh issue view NUMBER --json number,title,body,state,assignees,labels,comments`
  and `gh pr list`, `gh pr view NUMBER`, `gh pr diff NUMBER`.
- Use native GitHub issue dependencies and sub-issues for actual blocking
  edges and parent work. If unavailable, use explicit issue links and a
  `Blocked by:` line. Missing dependency access is unknown, not unblocked.
- Confirm repository and branch before writes. Claim work with an
  assignee and branch or draft PR link when permitted; assignment alone
  is not a lock (multiple sessions may use the same GitHub identity).
- Use the [issue forms](../../.github/ISSUE_TEMPLATE/) for new work;
  CLI-created issues should supply equivalent relevant facts. Do not
  create tickets or labels merely to satisfy a workflow.
- Use `Refs #N` for partial work; use a closing reference only for complete
  implementation with applicable verification. Never close or merge on
  the maintainer's behalf without authorization.

## Wayfinding operations

For multi-session efforts with unresolved dependencies, use a parent
issue as a map: destination, links to resolved decisions, unresolved
questions not yet sharp enough to ticket, and scope exclusions.
Give specific questions child issues, link actual blockers, and start
only an unclaimed unblocked question with available authority. Record
the answer once in the child issue or ADR and link it from the parent.
Do not mark a decision ticket implementation-ready just because it is
unblocked. If using upstream Wayfinder directly, its required
`wayfinder:map`, `wayfinder:research`, `wayfinder:prototype`,
`wayfinder:grilling` and `wayfinder:task` labels need provisioning;
they are absent at the Issue #18 baseline. When label creation is
authorized, provision only the missing labels using native GitHub tooling
(for example `gh label create wayfinder:map --repo Mustayot/RealWorld`,
and the four ticket-type names above); do not overwrite existing labels.
If access or authorization is unavailable, follow the same decision
route with explicit links and existing issues. Do not auto-dispatch work.

See [agent workflow](../development/agent-workflow.md) for blocked work
and recovery. No skill installation or additional credential is needed
for the manual workflow.
