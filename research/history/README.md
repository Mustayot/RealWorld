# Version lineage and capability archaeology

389 candidate trees collapsed into 173 independent content fingerprints; with
12 Git version rows, the ledger contains 185 deduplicated versions, each with
a file index. The capability ledger contains 33 entries (`CAP-001`–`CAP-033`)
with verdict and verification status. The key finding is that managed transfer
and the product layer never coexisted in those 185 versions, explaining their
closeout integration and lack of historical joint evidence.

The statements below describe historical version archaeology, not current
source paths or new per-capability verdicts. The [current inventory](../../docs/limitations/debt-inventory.md#capability-archaeology-crosswalk)
accounts for all 33 IDs and distinguishes integrated capabilities from
remaining gaps. The 2026-12-10 operator-side recovery report establishes the historical verdict and verification summary below. The original ledger remains outside this repository.

## 1. Version IDs

`V##` is the stable version-lineage ID. Key rows follow; all 185 are in
archived `versions.jsonl`.

| ID | Version | Description |
| --- | --- | --- |
| V01 | wp1-final | Process crash / scheduling / persistence evidence |
| V02 | wp2-final | Views, cognition, observation, knowledge |
| V03–V06 | WP3 three roots and A1/A2 | Compatibility and replay; interrupted terminal-state fence fix |
| V07 | r1-integrated (wp3-a3) | Integrated mainline head |
| V08 | wp4 architecture (wp4ab) | Full open-world `open_*` family |
| V09 | wp5b0-format-only | Bundle format guard + 277 fixtures |
| V10 | wp5b1a-source-inventory | Source inventory CLI |
| V11 | wp5b2a-root-bundle-export | Full bundle/authority/managed-transfer chain + E10 CLI |
| V12 | realworld-main | Three-parent merge view after WP4 fork (**not latest**) |
| V17 | Product delivery snapshot | Sole tree with runnable product, real LIVE evidence and failure-isolated sessions |
| V19 | G3-C1R4 line | Open semantics + provider transport (no product layer) |
| V31…V185 | Remaining independent fingerprints | Archived deliveries, experimental builds and patch-level packages |

## 2. Method

- Index every workspace file by SHA-256, excluding third-party registry and
  build outputs.
- Deduplicate by content fingerprint of relative paths, sizes and SHA-256
  for Rust files, `Cargo.toml` and fixtures: 389 trees containing
  `Cargo.toml` → 173 fingerprints → 173 non-Git version rows + 12 Git
  version rows = **185**.
- Prove worktree/Git commit equivalence by file-by-file Git blob SHA1 comparison.

## 3. Capability ledger

33 capabilities, each with verdict (`KEEP` / `MERGE` / `FIX` /
`ARCHIVE_ONLY` / `UNRESOLVED`) and verification status
(`executed_verified` / `reachable` / `implemented_only`).

| ID range | Contents | Representative location |
| --- | --- | --- |
| CAP-001…005 | Authoritative persistence, deterministic reduction, scheduling, mind, observation views | `src/storage.rs`, `src/open_reducer.rs`, `src/scheduler.rs`, `src/mind.rs`, `src/view.rs` |
| CAP-006…009 | Research host, open semantics, open execution, branch migration | `src/research_*.rs`, `src/open_*.rs` |
| CAP-010…013 | Provider authorization path, G2 ledger, G3 ledger, single send | `src/provider*.rs`, `src/g2_*.rs`, `src/g3_*.rs` |
| CAP-014…018 | Bundle export, strict import, authority fence, authority registry, managed-transfer CLI | `src/authority_*.rs`, `src/bundle*.rs` |
| CAP-019 | Bundle format guard + 277 frozen fixtures | `tests/fixtures/wp5b0/**` |
| CAP-020 | Source inventory CLI | `src/bin/wp5b1a_source_inventory.rs` |
| CAP-021 | G4 study workflow | `src/study_*.rs` |
| CAP-022…024 | Product layer, cache stable prefix, evidence verifier | `src/product_*.rs`, `src/evidence_verifier.rs` |
| CAP-025…026 | CLI entry points, implementation manifest and preflight evidence | `src/bin/*.rs`, `build.rs` |
| CAP-027…031 | Full-state continuation, cross-store crash probe, counterfactual gate, multi-NPC bridge, WP3 compatibility bridge | `tests/*`, `src/wp3_*.rs` |
| CAP-032 | Cache closeout evidence sessions (archive only) | Archive |
| CAP-033 | Bundle resource closure and typed-reference resolution | `src/bundle_import.rs`, verdict `UNRESOLVED` |

### Historical dispositions recovered on 2026-12-10

The operator-side recovery report reconciled all 33 ledger entries. This
sanitized classification summary is not a new assessment of current
implementation or research acceptance. No raw ledger is published.

| ID | Historical verdict | Historical verification |
| --- | --- | --- |
| CAP-001 | KEEP | executed_verified |
| CAP-002 | KEEP | executed_verified |
| CAP-003 | KEEP | executed_verified |
| CAP-004 | KEEP | executed_verified |
| CAP-005 | KEEP | executed_verified |
| CAP-006 | KEEP | executed_verified |
| CAP-007 | KEEP | executed_verified |
| CAP-008 | KEEP | executed_verified |
| CAP-009 | KEEP | executed_verified |
| CAP-010 | KEEP | executed_verified |
| CAP-011 | KEEP | executed_verified |
| CAP-012 | KEEP | executed_verified |
| CAP-013 | MERGE | reachable |
| CAP-014 | KEEP | executed_verified |
| CAP-015 | KEEP | executed_verified |
| CAP-016 | KEEP | executed_verified |
| CAP-017 | KEEP | executed_verified |
| CAP-018 | KEEP | executed_verified |
| CAP-019 | MERGE | executed_verified |
| CAP-020 | MERGE | reachable |
| CAP-021 | FIX | executed_verified |
| CAP-022 | KEEP | executed_verified |
| CAP-023 | KEEP | executed_verified |
| CAP-024 | KEEP | executed_verified |
| CAP-025 | KEEP | executed_verified |
| CAP-026 | MERGE | reachable |
| CAP-027 | MERGE | reachable |
| CAP-028 | MERGE | implemented_only |
| CAP-029 | MERGE | implemented_only |
| CAP-030 | MERGE | implemented_only |
| CAP-031 | KEEP | executed_verified |
| CAP-032 | ARCHIVE_ONLY | executed_verified |
| CAP-033 | UNRESOLVED | implemented_only |

Totals: 22 KEEP, 8 MERGE, 1 FIX, 1 ARCHIVE_ONLY, 1 UNRESOLVED;
25 executed_verified, 4 reachable, 4 implemented_only. The historical
verification column does not establish current HEAD verification. See the
[current debt crosswalk](../../docs/limitations/debt-inventory.md#capability-archaeology-crosswalk)
for remaining obligations.

## 4. Three hard findings

1. **Two capability discontinuities are factual, not insufficient coverage:**
   `research_*` / `provider` / `g2_*` / `g3_*` first appear on G2/G3 lines
   (V19 and later), none in 12 WP1–WP5 Git versions. `bundle` /
   `bundle_import` / `authority_*` / managed-transfer CLI appear only on the
   WP5 side; product V17 and V12 have zero matches.
2. **No version contains both capability chains:** managed transfer
   (CAP-014…018, 033) and product layer (CAP-022/023) have zero intersection
   across 185 versions. This is the largest structural gap at closeout and
   explains the lack of joint evidence for managed transfer of product
   worlds (see section 9 in [experiments](../experiments/README.md)).
3. **V12 is a merge view, not latest:** compared with V08, it adds one file
   and deletes 644 (moving generated outputs outside the main view); Rust
   files increase from 75 to 150 because subtrees were brought in, not
   because capabilities were added.

## 5. Active mainline selection

Use the product delivery line (V17) as baseline, reintegrate two WP5
orphaned deliverables (`wp5b0` format guard and `wp5b2a` managed transfer)
and fix the test baseline. See D-001 and D-003 in
[closeout decisions](../../docs/decisions/closeout-decisions.md).

Three supporting reasons:

1. It is the only version combining releasable binaries, real LIVE evidence
   and failure-isolated sessions.
2. It only adds to the G3 line (6 added, 9 modified, 0 deleted), minimizing
   migration cost and regression surface.
3. It contains the only quantitatively beneficial capability increment
   across versions (cache stable prefix).

Two reasons against direct closeout (addressed by D-003, consequences remain):

1. It contains no managed-transfer/authority-handoff implementation.
2. It starts with failing tests (`study_runner` fixture); closeout repair
   measured zero failures.

## 6. Using the lineage

- `V##` denotes a **content-fingerprint equivalence class**, not chronology.
  V12 versus V17 chronology depends on actual delivery rounds.
- Same-named directories may differ across rounds. Cite `V##`, not paths.
- Capability appearance means an implementation file family exists, not
  that the version runs or has evidence.

## 7. Closeout recheck on 2026-12-02

A new full-disk inventory identified 377 non-build source roots, grouped
into 170 content sets by paths and SHA-256 of source, tests, fixtures and
build descriptions. The original WP3 Git object database could recover
124 commits involving core source and 119 distinct core source trees.
Source snapshots and archive ZIPs were hash-cross-checked, recovering
eight unique historical source contents and seven duplicate-content
locations from three recent candidates (A290505–A290519).

G1 post-cross-store-crash cleanup tests were reintegrated into the formal
tests. Effective production implementations from C1R4/C4D/C5S, Phase 1/1.1
and cache deliveries were matched to formal source. Managed transfer
applies to legacy wp3c databases; product saves continue via local
branching. Candidate groups and path indexes remain in local RealWorld
workspace `closeout/source-families-final-recheck.jsonl`.
