# Evidence directory

This directory contains **publishable**, machine-readable verification
artifacts. Original research evidence (requests/responses, ledgers, SQLite and
historical deliveries) is large and contains author-environment paths. It is
preserved in local archives, not published with the repository.

| File | Contents | Generation |
| --- | --- | --- |
| `dependency-licenses.jsonl` | `name` / `version` / `license` for 177 packages | Read from `Cargo.lock` and local offline registry `Cargo.toml` files; not manually edited |

## Unpublished evidence and locations

The `archive/` and `workspace/` locations below refer to operator preservation
archives or historical workspaces, not paths in the public Git tree. Ordinary
builds and offline tests must not depend on these external archives. Special
historical reviews locate assets by ID and hash.

| Evidence | Reason for non-publication | Local location |
| --- | --- | --- |
| E11 original dependency license reconciliation (`r1.e11.reconciliation/1`, 2026-11-18) | Author machine absolute paths (old workspace) and old package name | `archive/research-originals/`; excluded copy: `workspace/closeout/publication_excluded/dependency-preflight.wp5b2a.json` |
| G1–G4 real-batch request/response/ledger/SQLite | Large; includes original provider responses and runtime credential reference locations | `archive/large-binary-evidence/`, `archive/research-originals/` |
| Historical delivery ZIPs (seven formal packages plus inputs) | Large (about 732 MB); includes internal handoffs | `archive/deliveries/` |
| 60-case matrix and original five-gate adjudication | Historical project archive, strongly context-dependent | `archive/research-originals/` |

Each asset's publication eligibility (`public` / `pending-license` /
`restricted` / `unknown`) and SHA-256 are recorded in `archive/MANIFEST.jsonl`;
the research index is in local `workspace/closeout/evidence.jsonl`.

## Citing research conclusions

Public documents cite stable evidence IDs (for example, `E0219` for unverified
model identity), not copies of original bytes. ID-to-file mappings are in
local `workspace/closeout/evidence.jsonl`. Consequently, **readers cannot
reproduce historical conclusions byte for byte from the public repository
alone**. This is intentional; see `docs/limitations/known-limitations.md`.

## Recovery and index reconciliation (2026-12-10)

The operator-side recovery report records SHA-256 and provenance agreement
for E0105 (11,884 bytes) and the authoritative E0119 matrix (9,638 bytes),
and reconciliation of all 33 historical CAP verdict and verification
statuses. A different companion matrix was not substituted for E0119.
The raw preservation copies are restricted even when the corresponding
claim is classified as public. See the [results](../../research/results/README.md)
and [capability ledger](../../research/history/README.md#3-capability-ledger)
for sanitized summaries.

The report records 293,732 manifest entries against 290,519 in older
closeout indexes, a difference of 3,213. This is a versioned index
discrepancy, not proof of missing payloads. Preserve the older counts as
historical observations and reconcile membership and final audit privately
under [GAP-015](../limitations/debt-inventory.md). The report's sample
restorations are not a fresh exhaustive archive integrity audit.

## Restoring originals from local archives

Run the following commands from the formal repository root. The restoration
script locates the file by MANIFEST asset ID, validates content and writes to
the specified new path. For a standalone checkout, pass `-ArchiveRoot` to
identify the preservation archive directory.

    powershell -File scripts/resolve_archived_asset.ps1 -AssetId A041586 -Destination local-run/g4-protocol.json
    powershell -File scripts/resolve_archived_asset.ps1 -AssetId A041588 -Destination local-run/g4-parameters.json

The exact original Phase 1 and Phase 1.1 delivery packages are A290520 and
A290521 respectively; the last real-model verification package is A290288.
The manifest contains late offline saves, original model requests and responses,
and migration and fault-control assets. The archive_member identifies the path
inside the package from which to restore the original without accessing the
old workspace.
