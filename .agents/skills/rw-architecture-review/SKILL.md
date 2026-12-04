---
name: rw-architecture-review
description: Investigate architectural friction across RealWorld modules, such as scattered invariants, leaky dependencies, shallow wrappers or costly navigation and testing. Use for substantive architecture reviews, not routine fixes.
---

# Architecture review

- Start with the requested subsystem or observed change pain. Follow the [module map](../../../docs/architecture/module-map.md), relevant ADRs, actual callers, tests and recent changes. Expand the review only as the evidence or requested scope warrants.
- Trace where a representative change or failure propagates. Look for responsibilities split across unrelated modules, duplicated policy, leaked representation or lifecycle knowledge, unnecessary forwarding and expensive test setup. Ask whether removing a wrapper eliminates incidental work or merely redistributes necessary behavior to callers.
- Identify opportunities that concentrate related rules and change within a coherent owner, reduce caller obligations and coupling, and preserve independent trust boundaries. Assess impact on real callers, failure paths, testability and migration cost; file count and line count are not quality metrics.
- Compare the current design with credible improvements. Prioritize recurring friction, correctness risk and expected change locality, not speculative abstractions. In the existing issue or PR record only material candidates, supporting paths, trade-offs and recommendation. Use [interface design](../rw-interface-design/SKILL.md) when a candidate needs a materially different contract.
- If implementation is in scope, select and implement justified improvements autonomously, with regression coverage. If it is review-only, stop at findings. Coordinate structural work with Issue #15; do not introduce competing changes. Reopen conflicting ADRs or protected contracts only with explicit authority.
- Verify affected behavior and boundaries using the [build matrix](../../../docs/development/build-and-test.md). Preserve immutable evidence and independent authorization, privacy, replay and ownership checks. Do not conflate simplified engineering with stronger research results.

No mandatory report format, diagrams, secondary review agent or human selection round. Delegate only if independent work saves meaningful effort.
