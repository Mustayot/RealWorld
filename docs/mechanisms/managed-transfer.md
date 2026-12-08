# Managed transfer: authority fences, registry and bundle export/import

Moving a world between data roots is authority transfer, not file copying.
The source is paused and sealed, a registry state machine records each phase,
a bundle carries exported sections and a digest manifest, the destination is
strictly prechecked before staging, and activation requires a verified grant.
Uncertain states (`TRANSFER_UNCERTAIN`) are not automatically resolved.

## 1. The problem

Moving a world from device A to device B looks like copying a database but
is actually **transferring write authority**. Failures can be silent:

- Both sides write, creating two unrelated histories that cannot be merged.
- The source is sealed and the destination crashes halfway through activation;
  reopening cannot determine which side is authoritative.
- A transfer fails without distinguishing unsent requests from sent requests
  with missing responses.
- A bundle is imported directly; a digest mismatch is discovered afterward
  without a decision record.

Every step therefore needs reviewable state, not merely a completed copy.

## 2. State machine: `src/migration/authority_registry.rs`

Version constant: `r1.authority-registry/0.1`. Tables: `registry_meta`,
`writer_control`, `transfer_operations`.

Source writer state (`LocalWriterState`, alias `AuthorityState`):

```text
INACTIVE → ACTIVE → SEALING → SEALED → RELEASED
Abnormal condition at any stage → TRANSFER_UNCERTAIN
```

Destination reception state (`DestinationState`):

```text
EMPTY → OFFERED → STAGED → ACTIVE_PAUSED
```

Full transfer phases (`TransferPhase`):

```text
SOURCE_SEALING → SOURCE_SEALED → DESTINATION_OFFERED → DESTINATION_STAGED
→ ACTIVATION_PENDING → DESTINATION_ACTIVE_PAUSED      (source: SOURCE_RELEASED)
Abnormal termination → TRANSFER_UNCERTAIN
```

Key types:

| Type | Purpose |
| --- | --- |
| `AuthorityKey` | Instance identity and key material participating in authorization |
| `WriterControl` | Current write owner, generation and state |
| `DestinationOffer` / `DestinationBootstrap` | Authorized destination acceptance conditions |
| `TransferGrant` | Credential authorizing one transfer, bound to world/branch/both instances |
| `TransferBinding` / `TransferEvidence` | Transfer binding and evidence |
| `TransferOperationRecord` / `ActivationReceipt` / `TransitionReceipt` / `SourceSealReceipt` | Durable records of each operation |
| `SourcePauseProbe` / `ProbeImportRecord` / `ProbeImportReadback` | Probes before sealing/after import to establish source stopped and destination readback matches |
| `FencePurpose` | Fence purpose: `OrdinaryCommit` / `SealPause` / `Activation` / `Recovery` |

`TRANSFER_UNCERTAIN` is an explicit state, not an exception log. The system
does not guess a resolution; an operator must follow the runbook.

## 3. Fences: `src/migration/fence.rs`

`AuthorityFence`, `AuthorityToken` and `acquire_fences` provide cross-store
write-authority fencing. Managed-mode ordinary commits require a token for the
appropriate purpose. `storage::require_legacy_writable` / `begin_legacy_write`
(`src/legacy/storage.rs`) cooperate with `RuntimeWriterMode` (`src/legacy/runtime/mod.rs`) so
**legacy immediate writes to managed stores return `AUTHORITY_REQUIRED`**.

Once a world enters managed transfer, any incidental write path must prove
its write authority; otherwise it could continue writing after source
sealing and violate the handoff.

## 4. Export: `src/migration/export.rs`

A bundle is a directory, not a new database. Export produces:

- Sectioned data and objects.
- A digest for each object.
- A root digest (`root_digest`).
- Declarations: `data_portability`, `resource_closure_status`,
  `section_count`, `object_count`, `publication_durability`.

The `bundle-export` CLI output distinguishes supported mechanisms from
unclaimed properties: `process_resumability` is `NOT_CLAIMED` and
`writer_ownership` is `NOT_GRANTED`. Export success does not grant the
destination write authority.

Managed source export uses `export_managed_source`, sealing finalization
uses `finalize_managed_source_seal`, and grant issuance uses
`issue_managed_transfer_grant_verified`. All three reside in `src/migration/export.rs`
and are invoked by the `managed-transfer` CLI.

## 5. Import: `src/migration/import/mod.rs`

Import has three steps, each capable of rejection:

1. **Strict precheck** (`import`): validate file digests, path legality and
   resource closure individually. Any discrepancy rejects without producing
   a directory.
2. **Staged import** (`bind_managed_destination_stage_verified`): place the
   contents in destination STAGED state; the destination is not yet active.
3. **Activation publication** (`publish_managed_destination_activation_verified`
   / `admit_managed_destination_activation_verified`): only after authorization
   validation may the destination enter `ACTIVE_PAUSED`, followed by source
   release using `release_managed_source_verified`.

Known incomplete work: bundle **resource closure and typed-reference
resolution** remain outstanding (CAP-033, verdict `UNRESOLVED`).
`resource_closure_status` must be reported accurately, not treated as closed.

## 6. Format guard and frozen fixtures

`bundle-format-guard` (`src/bin/bundle_format_guard.rs`) adjudicates malformed
bundle inputs case by case. Fixtures in `tests/fixtures/wp5b0/**` comprise
277 files, 53 directories, 23 negative cases and two positive cases, with
25 frozen cases in `oracle/EXPECTED_CASES.csv`.
`tests/bundle_format_guard.rs` compares decisions for every case.

Bundle validation thus has expected outcomes for 25 frozen cases rather than
being an assumption based on code inspection.

## 7. Known evidence boundaries

- Historical black-box process validation exercised the full managed-transfer
  chain: six stages exited 0 and one negative case failed as expected
  (E0133, experiment E10).
- WP5's **ACTIVE → SEALING initiation entry point** lacks independent
  evidence (E0122, E0176). Existing records start at `SOURCE_SEALING`.
  This is one reason the X gate is SCOPED_PASS rather than PASS.
- Managed transfer (CAP-014…018) and the product layer (CAP-022/023) never
  coexisted in any of the 185 historical versions (capability archaeology).
  They entered the same tree only during closeout. Subsequent validation of
  product worlds confirmed that the existing managed-transfer chain does not
  apply; independent capability existence must not be described as an
  integrated product feature. See [known limitations](../limitations/known-limitations.md)
  L-15.
- Historical E10 conclusions are scoped acceptance; do not expand them into
  a full WP5/WP6 pass (E0116, E0122, E0123).

## 8. Where to make changes

| Change | Location |
| --- | --- |
| State machine and authorization | `src/migration/authority_registry.rs` |
| Write-authority fence | `src/migration/fence.rs` |
| Export sections and digests | `src/migration/export.rs` |
| Precheck, staging, activation, release | `src/migration/import/mod.rs` |
| Full-chain CLI | `src/bin/managed_transfer.rs` |
| Format guard and frozen cases | `src/bin/bundle_format_guard.rs`, `tests/fixtures/wp5b0/**`, `tests/bundle_format_guard.rs` |
| Legacy store write restrictions | `src/legacy/storage.rs` (`require_legacy_writable`), `src/legacy/runtime/mod.rs` (`RuntimeWriterMode`) |

Prohibited changes: allow source writes after sealing, activate a destination
without a grant, automatically downgrade `TRANSFER_UNCERTAIN` to a definite
state, or bypass precheck and write directly.
