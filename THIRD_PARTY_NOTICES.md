# THIRD_PARTY_NOTICES

RealWorld's own code is released under MIT (see `LICENSE`). Runtime
third-party code is obtained as crate dependencies at build time.
The project also includes third-party development instructions.

The historical closeout license inventory is in
[`docs/evidence/dependency-licenses.jsonl`](docs/evidence/dependency-licenses.jsonl)
(177 rows, read directly from `Cargo.lock` and `Cargo.toml` files in the local
offline registry). The distribution and direct dependency table are in
[`docs/development/dependencies-and-licenses.md`](docs/development/dependencies-and-licenses.md).

## Development instructions

Selected Matt Pocock skills, copyright (c) 2026 Matt Pocock, are included
under the MIT license. See the
[original license](.agents/skills/LICENSE-MATT-POCOCK) and
[skill provenance](docs/agents/skills.md). These are development-only
instructions, not runtime crate dependencies.

## Main dependencies

| Crate | Version | License expression |
|---|---|---|
| `rusqlite` | 0.41.1 (`bundled`) | MIT |
| `serde` | 1.0.229 | MIT OR Apache-2.0 |
| `serde_json` | 1.0.151 | MIT OR Apache-2.0 |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 |
| `ring` | 0.17.14 | Apache-2.0 AND ISC |
| `reqwest` | 0.13.5 (optional) | MIT OR Apache-2.0 |

The `bundled` feature of `rusqlite` incorporates SQLite source at compile time;
SQLite is in the public domain. `reqwest` is built only when `live-model` is
enabled.

## Notes

The Issue #16 security update changes five package versions. The original
machine-readable inventory describes the previous lockfile, not a new
license audit. See [dependency findings](docs/development/ci-infrastructure.md#dependency-audit-findings).

- Full dependency license texts are available from the corresponding versions
  on <https://crates.io> or in the local Cargo registry cache.
- When redistributing project binaries, retain this file and `LICENSE`, and
  satisfy all applicable dependency license and notice requirements.
- This project claims no copyright over the third-party code above and does
  not relicense it under MIT.
