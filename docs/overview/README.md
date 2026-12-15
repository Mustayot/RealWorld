# RealWorld

**English** | [简体中文](README.zh-CN.md)

![version](https://img.shields.io/badge/version-v0.1.0--research-informational)
![license](https://img.shields.io/badge/license-MIT-blue)
![rust](https://img.shields.io/badge/rust-1.99.1%20%C2%B7%20edition%202024-orange)

RealWorld is a research prototype of an LLM-driven open-world role-play (RP)
world written in Rust: **the model decides world semantics, the program only
maintains trusted history.** The authoritative record is a hash-chained event
log in SQLite; every semantic proposal a model makes is validated, admitted and
reduced deterministically before it can become history.

The project was previously named AfunWorld. It is a prototype published for
research and review, not a product.

## Status

| Field | Value |
| --- | --- |
| Stage | Research prototype, engineering closeout (CLOSEOUT) |
| Version | Research snapshot name `v0.1.0-research`; Cargo package `0.1.0`, edition 2024; tag points to `5cdc19e`, not current HEAD |
| License | MIT, covering original code only |
| Research verdict | **CONDITIONAL / NOT_READY** — not GO |
| Toolchain used for the recorded measurements | rustc / cargo 1.99.1, rustfmt 1.10.0, MSVC 17.14 (Windows) |

Engineering closeout passing does **not** mean the R1 research question is
answered. See [Research status](#research-status).

## Overview

The research baseline runs one authoritative world with five NPCs and
three locations. Product sessions can also load a variable roster and
map from [reviewed data](../getting-started/quickstart.md#reviewed-origins).
Each store keeps its own database or session files. A model is only ever asked for a
*semantic proposal* (what an actor intends, what a fact means, what an NPC
believes). The program keeps the parts that must not be guessed: identity,
numeric fields, time, ordering, idempotency, write ownership, and the event
chain.

Three stores stay separate, and each keeps its own file:

| Store | File (product session) | Holds |
| --- | --- | --- |
| Open world store | `open.sqlite` | `open_v1_*` events, projection, admission, audit |
| Research host store | `research.sqlite` | `open_research_v2_*` calls, tickets, records, mind items |
| Product session files | `session.json`, `cursor.json`, `product_slots.json`, `product_control.json` (during a transition), `transcript.jsonl`, `trace.jsonl` | session identity, derived cursor, send-slot ledger, lifecycle intent, transcript |

## Capability classification

Five words are used with fixed meanings throughout this repository, in English
and Chinese respectively: Implemented / Verified / Experimental / Unsupported /
Unresolved (已实现 / 已验证 / 实验性 / 不支持 / 未解决). See
[docs/development/terminology.md](../development/terminology.md).

### Implemented

| Capability | Where |
| --- | --- |
| Authoritative persistent world state, hash-chained events, projection (CAP-001) | `src/legacy/storage.rs`, `src/legacy/domain.rs`, `src/open/storage/mod.rs` |
| Deterministic reducer and offline replay (CAP-002) | `src/open/reducer.rs`, `src/legacy/runtime/mod.rs` |
| Deterministic scheduler with pause/reopen fences (CAP-003) | `src/legacy/scheduler.rs`, `src/research/scheduler.rs` |
| NPC mind, retrieval, summaries (CAP-004) | `src/legacy/mind.rs`, `src/product/mind.rs`, `src/legacy/retrieval.rs` |
| Observation barriers and read views (CAP-005) | `src/legacy/observation.rs`, `src/legacy/view.rs`, `src/product/view.rs` |
| Open-world semantic layer, LLM judges semantics (CAP-007) | `src/open/` |
| Provider transport behind a single authorization path (CAP-010) | `src/model/permit.rs`, `src/model/http.rs` |
| G2 admission ledger for frozen transport (CAP-011) | `src/model/admission_ledger.rs`, `src/model/live_admission.rs` |
| Managed transfer: authority fence/registry, bundle export/import (CAP-014…CAP-018) | `src/migration/fence.rs`, `src/migration/authority_registry.rs`, `src/migration/export.rs`, `src/migration/import/mod.rs`, `src/bin/managed_transfer.rs` |
| Research host and multi-NPC experiments (CAP-006) | `src/research/` |
| Product layer and player CLI (CAP-022) | `src/product/`, `src/bin/realworld_demo.rs` |
| Evidence verifier (CAP-024) | `src/verification/evidence_verifier.rs` |

Capability identifiers (`CAP-###`) refer to the capability archaeology ledger
described in [research/history/README.md](../../research/history/README.md).

### Verified

The following are historical engineering and local-determinism measurements,
not new verification of the current HEAD. See the build document for commit,
platform and scope:

| Claim | Measurement |
| --- | --- |
| The default feature set compiles | `cargo check --all-targets`, 0 errors |
| The offline test suite passes | `cargo test`, 597 passed / 0 failed / 4 ignored |
| The full research feature set compiles and passes | `cargo test --features research-pilot,offline-admission`, 719 passed / 0 failed / 17 ignored |
| Formatting is clean | `cargo fmt --check` passes |
| No lint errors | `cargo clippy --all-targets --features research-pilot,offline-admission`, 0 errors, ~419 pre-existing style warnings |
| The release build produces the expected executables | `cargo build --release --features research-pilot,offline-admission`, historical Windows build, 15 executables; sizes by snapshot in the build document |
| The offline product loop works | `init` → `play` (`/look`, `/say`, `/wait`, `/status`, `/pause`, `/quit`) → `replay`; one `/wait` round emits one event per NPC (5) |

Reproduction details and the exact commands are in
[docs/development/build-and-test.md](../development/build-and-test.md).

### Experimental

| Claim | Limitation |
| --- | --- |
| Real model calls through `ProviderPermit` exist and have run | The released Windows Demo completed three standard-layout rounds after the gateway recovered. All 33 responses were JSON. The run committed 15 NPC decisions, 15 mind updates and one player model decision. |
| G1 multi-NPC exploration reached 10/10 real POSTs once | A single exploratory batch, not a research verdict (E0206–E0208, E0212) |
| G2 cognition cells and the C4D isomorphic comparison were run | Coverage is partial and model identity is unverified (E0070, E0098) |
| Prompt-cache behaviour was measured | Provider-reported counters, different denominators across rounds (E0180, E0187, E0195) |

### Unsupported

These claims are contradicted by the evidence, or are refused by the code:

| Claim | Why unsupported |
| --- | --- |
| "The R1 research question has passed" | Gate P, G4 and E are BLOCKED; only 6 of 60 cases are SCOPED_PASS and 39 were never run (E0116, E0119) |
| "G3 has real semantic causal evidence" | Both real G3 batches stopped on failure: HTTP 200 with empty content, then HTTP 200 with an invalid provider schema (E0062, E0063, E0129, E0130) |
| "G4 long-term personality has an effect" | No real batch, no second model, no blind rating (E0168) |
| "Open semantics SEM-01…05 are proven" | All five are BLOCKED (E0105, E0119) |
| Running a live model without the `live-model` feature | The product path fails closed with `LIVE_MODEL_UNAVAILABLE` |
| `test-authority` together with `live-model` | Refused at compile time by a `compile_error!` guard in `src/lib.rs` |

### Unresolved

Upstream model identity (`LABEL_VARIANT_UNVERIFIED`, E0219), independent WP5
ACTIVE-origin initiation (E0122, E0176), and the five SEM cases (E0105) remain
unresolved. Issue #3 reconciled the engineering accounting discrepancy (P0-2)
and distinguished input-only affordances from the role output schema (P0-1);
historical prompt-causality attribution remains unresolved (L-12). The product
fixture also declares specific unsupported authority and observation behavior.
See the [current debt inventory](../limitations/debt-inventory.md) for the
remaining obligations and their evidence, rather than treating the historical
limitation list as the current backlog.

## Quick start

Use the current [pinned Rust toolchain](../../rust-toolchain.toml) (1.100.1 at
this baseline) and, on Windows, the MSVC build tools. The 1.99.1 measurements
above are historical. The build is offline-capable when a local registry cache is
present.

### Visit a reviewed world offline

From the repository root, build and start the ordinary player menu:

```powershell
cargo build --locked --bin realworld_demo
.\target\debug\realworld_demo.exe visit
```

On Linux or macOS, run `./target/debug/realworld_demo visit` instead.

1. Choose `1` (New life), then enter a reviewed opening file with playable roles,
   or a completed creation-output directory, and a new save directory. Enter
   paths without quotes. For a public synthetic example, follow the
   [ferry setup](../getting-started/quickstart.md#choosing-a-role) once to
   prepare the opening; a player given a prepared opening can skip setup.
2. If prompted, choose a starting point, then choose a person by number.
   You arrive paused. Use `/look`, then `/resume` when you are ready.
3. Use `/fork <new directory>` while running to keep a separate branch.
   You are still playing the original. Use `/quit` to save and leave, then
   run `visit` again and choose `2` (Continue) with the original or branch
   directory. The return starts paused; you do not choose the role again.

This rehearsal uses no model. It demonstrates entry, supported actions and
save continuity, not unfamiliar actions or improvised character replies.

### Direct fixture and replay commands

```powershell
# 1. Build the product binaries
cargo build --release --features research-pilot,offline-admission

# 2. Create a session (writes open.sqlite, research.sqlite, session files)
target\release\realworld_demo.exe init --session local-run\session-1

# 3. Play interactively in the offline fixture mode
target\release\realworld_demo.exe play --session local-run\session-1

# 4. Replay the committed history with no model call at all
target\release\realworld_demo.exe replay --session local-run\session-1
```

Inside `play`, the available commands are `/look`, `/say <text>`, `/wait`,
`/pause`, `/resume`, `/status`, `/quit` and `/fork <dir>`; other input is treated
as an attempt. The offline fixture only handles supported actions; a live
session can ask its authorized model to interpret an unfamiliar attempt.
`init` also accepts
`--world product-demo-snowbound-mountain-inn-v1`.

Ordinary timers, `/step` and `/silent` use
[shared world time](../decisions/adr-0010-world-opportunities.md).
NPC waits overlap and a new receipt may interrupt a plan. Use
`/pace slow|normal|fast` to adjust the host interval. The coarse
`/wait` still explicitly requests a fixed round.

For a predeclared command schedule use `command-stream --session <dir>`:
it reads the same commands from stdin without background rounds and stops
on an operational failure rather than advancing another actor. The matched
[preflight](../../research/experiments/matched-product-causal-loop.md) describes
the controls and remaining live-authorization requirements.

Without any feature the same binaries build and the offline path still works, but
a live session fails closed with `LIVE_MODEL_UNAVAILABLE`. A walk-through with
expected output and operator live configuration are in
[docs/getting-started/quickstart.md](../getting-started/quickstart.md).

## Architecture

Start with [docs/architecture/overview.md](../architecture/overview.md). It
contains a real end-to-end trace of one product session with file and function
names, the SQLite schema families, the safety and causality invariants, and a
"question → code" navigation table.

| Topic | Document |
| --- | --- |
| Module inventory and layering | [docs/architecture/module-map.md](../architecture/module-map.md) |
| LLM judges semantics, program keeps history | [docs/mechanisms/open-semantics.md](../mechanisms/open-semantics.md) |
| ProviderPermit, G2 ledger, fail-closed sending | [docs/mechanisms/provider-admission.md](../mechanisms/provider-admission.md) |
| Authority fence/registry and bundle export/import | [docs/mechanisms/managed-transfer.md](../mechanisms/managed-transfer.md) |
| Persistence, idempotency and replay | [docs/mechanisms/persistence-and-replay.md](../mechanisms/persistence-and-replay.md) |
| Why world semantics are model-decided | [docs/decisions/adr-0001-llm-world-semantics.md](../decisions/adr-0001-llm-world-semantics.md) |

## Research status

The research verdict for this release is **CONDITIONAL / NOT_READY**. It is not
GO, and no document in this repository may present it as GO.

The five research gates stand as follows:

| Gate | Status | Blockers |
| --- | --- | --- |
| H | SCOPED_PASS | B_ORACLE_QUAL, B_G123_REAL |
| P | BLOCKED | B_G123_REAL, B_SEM_REAL |
| G4 | BLOCKED | B_NO_NEW_LIVE_AUTH, B_G4_HUMAN |
| X | SCOPED_PASS | B_WP5_PROVENANCE |
| E | BLOCKED | B_ORACLE_QUAL, B_WP5_PROVENANCE |

Case matrix: 6 SCOPED_PASS, 15 BLOCKED, 39 NOT_RUN out of 60 (E0119). The six
SCOPED_PASS cases are scoped to the current engineering tests and the local
deterministic demo, and none of them is a real-model proof.

**Engineering closeout passing is not R1 research GO.** The two are separate
verdicts, recorded separately, and this release claims only the first.

Details: [research/results/README.md](../../research/results/README.md),
[research/experiments/README.md](../../research/experiments/README.md),
[research/evidence/README.md](../../research/evidence/README.md).

## Limitations

Use the [debt and capability-gap inventory](../limitations/debt-inventory.md)
for current status, priorities, ownership and dependencies; the
[known limitations](../limitations/known-limitations.md) preserve the
L-01–L-21 technical and historical details.

The R1 verdict remains **CONDITIONAL / NOT_READY**. Issue #3 closed the
engineering provider contract and recorded two scoped successful product
A3 cases, not general live reliability or research qualification. Upstream
model identity remains unverified; historical G3 failures are preserved.
New live calls require fresh approval and applicable admission. Product
managed transfer remains unsupported by the legacy chain. The inventory
records the scoped mixed-clause prerequisite fix, the historical C1
reconstruction stop, independent verification and remaining research cases.
The residual agent-workflow evaluation under #18 is deferred for this phase.

## Development and testing

```powershell
cargo fmt --check
cargo check --all-targets
cargo test
cargo test --features research-pilot,offline-admission
cargo clippy --all-targets --features research-pilot,offline-admission
```

The feature matrix, the per-target gating table, and how to run a single group of
tests are documented in
[docs/development/build-and-test.md](../development/build-and-test.md).
Documentation conventions are in
[docs/development/documentation-style.md](../development/documentation-style.md).

## License

MIT. See [LICENSE](../../LICENSE). The MIT grant covers original code in this
repository only. It does not extend to third-party material, model output, or
material the research evidence was captured against; see
[research/evidence/README.md](../../research/evidence/README.md) for the eligibility
rules that govern the research record.

Third-party crates keep their own licenses; the audit and the machine-readable
license list are in
[docs/development/dependencies-and-licenses.md](../development/dependencies-and-licenses.md)
and [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md). No third-party source is
vendored in this repository.
