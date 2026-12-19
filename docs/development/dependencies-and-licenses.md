# Dependencies and licenses

The project's own code uses MIT (see root `LICENSE`). **MIT covers only the
parts we are entitled to license**; third-party dependencies retain their own
licenses.

## Historical closeout findings

- `Cargo.lock` contains **177** package records, one of which is the repository
  itself (`realworld`).
- Among 176 third-party dependencies, **149 have a `license` field readable
  directly in the local offline registry cache**. All are permissive licenses
  (MIT / Apache-2.0 / ISC / Zlib / BSD-3-Clause / Unicode-3.0 / CC0-1.0 /
  Unlicense, individually or in combination).
- **27 were not readable in the local cache** (not present in the offline cache).
  Most are dependencies for **other target platforms** (`wasi`, `web-sys`,
  `wasm-bindgen-futures`, `windows_*` precompiled libraries, `jni*`,
  `security-framework*`, `schannel`, `core-foundation*`), plus transitive
  dependencies such as `syn` and `combine`. This document draws **no licensing
  conclusion** for these entries; it records `NOT-IN-LOCAL-CACHE` in
  `docs/evidence/dependency-licenses.jsonl`.
- No copyleft (GPL / LGPL / AGPL) licenses were identified among the inspected
  entries. This does not establish compliance for the unverified entries or
  eliminate license-text, attribution and notice obligations for redistribution.
- This repository **does not vendor third-party source**, and contains no
  third-party copyright headers. Binary redistributors must review and comply
  with applicable dependency license and notice obligations.

## License distribution (local offline registry license fields)

| Count | License expression |
|---:|---|
| 78 | `MIT OR Apache-2.0` |
| 27 | *Not readable locally (see above)* |
| 25 | `MIT` |
| 18 | `Unicode-3.0` |
| 6 | `Apache-2.0 OR MIT` |
| 4 | `MIT/Apache-2.0` |
| 2 | `Apache-2.0 OR ISC OR MIT` |
| 2 | `Unlicense OR MIT` |
| 2 | `ISC` |
| 2 | `Unlicense/MIT` |
| 1 | `Apache-2.0` |
| 1 | `Apache-2.0 AND ISC` (`ring`) |
| 1 | `BSD-3-Clause` |
| 1 | `Zlib` |
| 1 | `MIT OR Apache-2.0 OR Zlib` |
| 1 | `Zlib OR Apache-2.0 OR MIT` |
| 1 | `CC0-1.0 OR MIT-0 OR Apache-2.0` |
| 1 | `ISC AND (Apache-2.0 OR ISC)` (`aws-lc-rs`) |
| 1 | Multi-license combination (`aws-lc-sys`, all ISC/Apache-2.0/MIT/BSD-3-Clause/MIT-0) |
| 1 | `(MIT OR Apache-2.0) AND Unicode-3.0` (`unicode-ident`) |
| 1 | `WORKSPACE (own code)` |

`Unicode-3.0` is concentrated in the `icu_*` / `unicode-*` families;
`ring` and `aws-lc-*` are cryptographic backends for `rustls`.

## Historical direct dependencies

| Crate | Version | Purpose | License (local cache) |
|---|---|---|---|
| `rusqlite` | `=0.40.2` (`bundled`) | SQLite bindings, compiles bundled SQLite | `MIT` |
| `serde` | `=1.0.229` | Serialization derives | `MIT OR Apache-2.0` |
| `serde_json` | `=1.0.151` | JSON | `MIT OR Apache-2.0` |
| `sha2` | `=0.10.9` | SHA-256 | `MIT OR Apache-2.0` |
| `ring` | `=0.17.14` | ED25519 and HMAC | `Apache-2.0 AND ISC` |
| `reqwest` | `=0.13.5` (optional, `blocking`+`rustls`) | Live-model HTTP transport | `MIT OR Apache-2.0` |

At closeout all direct versions were pinned exactly with `=`; the current
manifest retains exact direct version pins.

## Current security update

Issue #16 matched `cargo metadata --locked --format-version 1 --features
research-pilot,offline-admission` against every one of the 176 registry
dependencies in the current lockfile. All 176 published package manifests
declare a license expression. The five update checksums also matched the
crate registry records.

| Updated crate | Version | License expression |
| --- | --- | --- |
| `rusqlite` | 0.41.1 | MIT |
| `libsqlite3-sys` | 0.39.1 | MIT |
| `url` | 2.5.9 | MIT OR Apache-2.0 |
| `form_urlencoded` | 1.2.3 | MIT OR Apache-2.0 |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT |

The full inventory includes `r-efi` 6.0.0, which declares LGPL-2.1-or-later
as one of three alternative licenses with MIT and Apache-2.0, and
`webpki-root-certs` 1.0.11, which declares CDLA-Permissive-2.0. The
historical inventory above records its original observation. For
redistribution, check the selected target's dependency graph and the
bundled license files and notices in addition to the manifest fields.
See [CI infrastructure](ci-infrastructure.md#validation-and-security-policy).

## Security advisory follow-up

On 2026-12-07, the dependency audit reported
[RUSTSEC-2026-0649](https://rustsec.org/advisories/RUSTSEC-2026-0649)
for `serde_json` 1.0.154. The direct pin and lockfile now select 1.0.157,
the first patched version. The published crate index confirms the checksum,
unchanged normal dependency requirements and feature definitions, and that the
release is not yanked. Its published manifest declares MIT OR Apache-2.0.
Historical license inventories and frozen research evidence are unchanged.
The implementation manifest includes `Cargo.toml`, so existing implementation
bindings must not be reused for the changed build. The Rust source-lineage
input is unchanged. Hosted quality gates must verify the new lockfile.

## Interactive terminal dependency

The interactive host uses `crossterm` 0.29.0 (MIT per the published crate
manifest) with events, Windows and bracketed paste support. It supplies
raw mode, key and focus event decoding and a portable terminal API without
new platform-specific unsafe code in the product. This is a direct dependency
even for the line-mode build. The lockfile adds the terminal stack without
updating existing pins. This does not revise historical inventories or
constitute a new redistribution audit.

The single-line draft editor uses `unicode-segmentation` 1.12.0 for extended
grapheme boundaries and `unicode-width` 0.2.2 for terminal cell widths. Their
published manifests both declare MIT OR Apache-2.0. These are two locked
direct dependencies with no new transitive dependencies; input parsing and
world execution do not use either crate.

## Recalculation

```powershell
# Dependency tree (offline, using the repository lockfile)
cargo tree --locked --offline

# Regenerate the license inventory (requires corresponding crates in the local registry)
#   docs/evidence/dependency-licenses.jsonl fields: name / version / license
```

`docs/evidence/dependency-licenses.jsonl` was generated during closeout by
reading `Cargo.lock` and local registry `Cargo.toml` files directly: 177 rows,
not manually edited.

## Known boundaries

1. The 27 `NOT-IN-LOCAL-CACHE` licenses were not verified locally. Dependencies
   exclusive to other platforms do not enter the Windows build. **Before
   releasing on other platforms, complete the relevant license verification.**
2. This document does not constitute legal advice.
3. The historical original E11 dependency/license reconciliation
   (`r1.e11.reconciliation/1`, 2026-11-18) is in the local archive
   `archive/research-originals/`, **not published with this repository** because
   it contains author-machine absolute paths. This document and
   `dependency-licenses.jsonl` are the corresponding publishable evidence from
   closeout.
