# Engineering closeout decisions (D-001 … D-004)

Four decisions governed the engineering closeout. All four are still ACTIVE.
They explain why one source tree was chosen as the single line, why the
toolchain was self-contained, why two orphaned capabilities were merged back
instead of archived, and why the baseline test configuration was strict rather
than convenient.

Date: 2026-12-01. All statuses: ACTIVE.

## D-001 Active mainline selection

**Decision:** Use the product delivery source tree (the snapshot without
`target`) as the sole active mainline baseline, copying it into the closeout
worktree. Other historical trees are archaeological and archival sources,
not mainlines.

**Rationale:** It was the only version combining the R1 core invariants,
`open_*` open semantics, provider transport, G2 admission ledger, research host,
`product_*` product layer and `realworld_demo` CLI. In contrast, `R1/current`
had no provider, the WP4 tree had no bundle/authority, and both WP5 trees
lacked `open_*` and `research_*`. Choosing another mainline would require
recovering missing capabilities first; this tree needed only two orphaned
deliverables reintegrated (D-003).

**Cost:** The tree had no Git history, only packaged artifacts and runtime
evidence. Closeout therefore required a clean repository, explicitly
documenting that evidence came from archives and could not be self-proven
by Git metadata (one reason the X gate could only be SCOPED_PASS).

**Evidence:** The capability matrix shows that this line covered 21 of 33
capabilities; the managed-transfer and product-layer capability chains had
never intersected historically.

## D-002 Self-contained toolchain

**Decision:** Copy the required Rust toolchain (stable 1.99.1) and Cargo
registry cache into the new workspace, using its own bootstrap script to set
`RUSTUP_HOME` / `CARGO_HOME` / `PATH`. Operation in the new workspace does not
depend on old workspace paths.

**Rationale:** Closeout required a usable cold start in a new directory without
references to the old workspace. Offline builds were a prerequisite for
regression verification and depended on a local registry cache. Existing local
MSVC build tools were reused and documented as prerequisites rather than
packaged.

**Consequence:** Build commands had to run in the bootstrapped environment.
Documented versions are the measured versions (rustc/cargo 1.99.1, rustfmt
1.10.0, MSVC 17.14).

## D-003 Disposition of orphaned deliverables

**Decision:** MERGE the `wp5b0` bundle-format guard and `wp5b2a` managed
transfer into the active mainline: the storage authority fence, runtime write
fence, four library modules (`authority_fence`, `authority_registry`, `bundle`,
`bundle_import`), five binaries, 18 managed-transfer integration tests and
277 bundle-guard fixtures.

**Rationale:** WP5 E10/E11 review accepted these as scoped implementations,
but subsequent mainlines did not absorb them. They were valid unmerged
deliverables. The contract explicitly prohibited silently discarding accepted
work. Archival isolation would lose the black-box-verified capability of moving
a world from device A to device B and activating it atomically.

**Consequences:**

- The mainline combines two historically disjoint capability chains, so there
  is **no real evidence for the combined scenario** (managed transfer of a
  product world was not actually run). This limitation is documented in
  [known limitations](../limitations/known-limitations.md).
- The merge introduced `RuntimeWriterMode` and `require_legacy_writable` into
  `src/runtime.rs`, `src/action.rs`, `src/mock_runtime.rs` and `src/summary.rs`,
  requiring legacy writes to pass the write-authority fence too.

## D-004 Baseline test scope

**Decision:** Use `--features r1-research-pilot,g2-admission-offline` for the
full test configuration, while **retaining the default feature set in the
matrix**. Treat and fix default compilation failures as actual defects.

**Rationale:** The contract prohibited achieving PASS by reducing the feature
set. Default features are the most common entry point and must work; removing
them from the matrix would hide a broken common path.

**Results:** Default feature compilation defects were fixed:
`cargo check --all-targets` 0 errors, `cargo test` 574 passed / 0 failed / 4
ignored; the full research combination yielded 697 passed / 0 failed / 17
ignored. Both historical results are retained in
[build and test](../development/build-and-test.md), not selectively cited.

**Cost:** The full configuration requires both features because
`G2AdmissionLedger::freeze_approval` is gated by `g2-admission-offline` and
some G2 test files depend on it. This coupling already existed; closeout did
not change feature gating, only restored the requirement that default features
compile.

## Relationship to closeout gates

These four decisions do not change research adjudication. The verdict remains
CONDITIONAL / NOT_READY; this record explains engineering trade-offs only and
does not constitute a research conclusion.
