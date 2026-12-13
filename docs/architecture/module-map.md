# Module map

For current capability dispositions and remaining compatibility obligations,
see the [debt inventory](../limitations/debt-inventory.md). This map describes
module ownership, not an independent assessment of capability readiness.

An ownership-oriented inventory of crate modules, binaries and test targets.
Physical directories identify the subsystem responsible for each contract.
Use this when you know what to change but not where it lives.
See [overview.md](overview.md) for the conceptual flow.

The compile-time source lineage fingerprint covers every Rust file under
`src/`. See the [generated inventory](../../SOURCE_LINEAGE.md).

Source file names describe responsibilities. Cargo executable and integration
test selectors with historical labels remain explicit compatibility names in
`Cargo.toml`; they do not identify a second implementation or test harness.
See the [coding style](../development/coding-style.md).

## 1. Layers

```text
src/
  lib.rs          Curated public API and stable module compatibility names
  main.rs         Legacy CLI
  bin/            Executable entry points (stable Cargo selectors)
  product/        Player session, world fixtures, actor step, scoped views
  open/           Open-world domain, admission, replay, runtime, storage
  legacy/         Fixed-effect runtime, actions, projection, cognition
  actor/          Shared actor request and response contracts
  model/          Provider permits, admission ledger, transport, fake
  migration/      Transfer authority, bundle export/import, branch registry
  research/       Research host, record store, scheduling, experiment runbook
  study/          Study contracts, execution, materials, analysis, intervention
  verification/   Independent evidence verification and implementation manifest
  foundation/     Shared strict wire parser and fault hook
```

The legacy core (WP1–WP3) coexists with open semantics (WP4 onward).
The former uses fixed effect primitives; the latter is the current direction.
The product uses open semantics; CLI and compatibility tests still use the
legacy `Runtime` path, which must not be removed.

### Module compatibility and ownership

The package has one library and its executable targets. A directory expresses
physical ownership, not necessarily a logical Rust module or an enforced
dependency boundary. The private subsystem declarations and compatibility
entries in `src/lib.rs` are authoritative for logical module paths.

| Source | Actual logical owner | Compatibility |
| --- | --- | --- |
| `src/actor/request.rs` | `crate::actor::request` | Existing internal alias `crate::actor_request` |
| `src/model/live_admission.rs` | `crate::model::live_admission` | Public `realworld::provider_live_admission` re-export |
| `src/open/runtime/mod.rs` | `crate::open_runtime` | Explicit root path preserves existing unit-test identities |
| `src/product/world/mod.rs` | `crate::product_world` | Existing public path and unit-test identities |
| `src/verification/evidence_verifier.rs` | `crate::evidence_verifier` | Physical grouping only; no `verification` logical module |

Native children use normal Rust module declarations. Existing root
`#[path]` declarations preserve established logical identities and their
private children. This is a compatibility transition, not a permanent rule
that implementation modules belong at the crate root. Do not infer a
`crate::product::world` or `crate::open::runtime` import from the directory
name; inspect the declaration first.

Use the [module organization rules](../development/coding-style.md#module-organization)
when adding a new module or removing a compatibility declaration. The
existing public and crate-private visibility, transaction scopes, provider
permits, writer fences and independent verification remain the controlling
contracts. Physical organization improves navigation without establishing a
new crate dependency graph or proving lower coupling.

## 2. Product layer

| File | Responsibility |
| --- | --- |
| `src/product/session/mod.rs` | Player session and `realworld_demo` CLI: `init_session_for_world`, `ProductSession` (`open` / `banner` / `dispatch` / `look` / `player_action_or_speech` / `player_speech` / `wait_round` / `status` / `fork`), `replay_session`, `provider_exchange`, `run_cli` |
| `src/product/session/create.rs` | Local author console, bounded text intake, private preview, confirmation and new-directory output. No player or provider input. |
| `src/product/session/pacing.rs` | Interactive deadlines, attention holds and line input; `pacing/terminal.rs` owns opt-in terminal events |
| `src/product/view/recall.rs` | Ordinary NPC testimony and player place cues over authorized receipts only. See [ADR-0011](../decisions/adr-0011-receipt-recall.md). |
| `src/product/view/scene.rs` | Ordered player observations, witnessed custody, attribution and visible corrections |
| `src/product/session/presentation.rs` | Deterministic ordinary text, return context and opt-in evidence references |
| `src/product/session/stepping.rs` | Typed host events, decision boundaries, pause signals and receipt-backed frames |
| `src/product/session/stepping/calendar.rs` | Ordinary due times, scoped deadline checks and bounded grants. See [ADR-0010](../decisions/adr-0010-world-opportunities.md). |
| `src/product/session/offline.rs` | Ordered synthetic input and ordinary offline mind updates; study-specific decisions stay in the calibration policy |
| `src/product/actor_step.rs` | One actor step: identity, authorized request orchestration, product decision and authority summaries, and receipt-backed experience updates |
| `src/product/session/session_lifecycle.rs` | Private product lifecycle owner: durable control intents, legal transition states, writer-open recovery and cursor publication |
| `src/product/session/player_input.rs` | Classifies player input as a typed action, clarification or bounded model plan using the selected world's vocabulary. Compares requested steps with recorded execution. |
| `src/product/world/mod.rs` | Fixture selection, shared schema, validation and pack construction. `ProductWorldFixture` exposes the selected world's vocabulary and material to the product. Built-in shortcuts stay outside their pack and seed. |
| `src/product/world/reviewed.rs` | Validate and lower owned reviewed data, resolve a digest-bound save and preserve scoped evidence. Reviewed aliases participate in the origin digest. See [ADR-0006](../decisions/adr-0006-reviewed-worlds.md). |
| `src/product/world/reviewed/interpretation/creator.rs` | Frame source revisions, check creator selections and prepare a snapshot or dated entries for the existing source reviewer. |
| `src/product/world/reviewed/interpretation.rs` | Review private source evidence and compile one selected entry to the owned resolver. See [ADR-0007](../decisions/adr-0007-source-interpretation.md). |
| `src/product/world/archive.rs`, `src/product/world/snowbound_inn.rs` | Each private module owns one world's actors, profiles, routes, rules, seed facts and input shortcuts. Edit the selected world's file to change its content. |
| `src/product/world/seed.rs` | Builds ordered seed batches, checks the committed prefix and publishes remaining batches through the runtime. |
| `src/product/view.rs` | Authorized views: `read_product_player`, `read_product_actor`, `product_actor_sources`, `validate_product_communication` |
| `src/product/mind.rs` | NPC mind structure, `product_actor_state` injection, `actor_mind_source` |
| `src/product/mind/continuity.rs` | Starting perspective and per-change citation checks for ordinary NPCs. See [ADR-0012](../decisions/adr-0012-personal-continuity.md). |
| `src/product/wire.rs` | Ordered `model-context/2` message layout (`build_ordered_product_messages`) and cache stable prefix |

To exercise both registered fixtures, run `cargo rw-test --lib -E 'test(product_world::tests::)'`.

### Actor execution dependencies

Before this split both player and NPC execution imported the actor-step
executor and shared response/request machinery from `research_vertical_slice`.
The research vertical slice was also implemented in that module.

```text
Before: player / NPC round -> research_vertical_slice -> ResearchHost / OpenRuntime
        research vertical slice -> research_vertical_slice
After:  player / NPC round -> product_actor_step -> actor_request / actor_response
        research vertical slice -> research_vertical_slice -> actor_request / actor_response
        G2 admission -> provider_live_admission -> actor_request
        G3 execution -> three_branch_study -> actor_response
        actor_request -> product_wire (ordered messages)
        actor_response / product_actor_step -> ResearchHost / OpenRuntime
```

`ProductSession` still selects actors, durable slots and authorized audiences.
Product rejection reporting and experience persistence live in
`product_actor_step`; the historical `research_vertical_slice::product_actor_step_tests`
exercise accepted and rejected proposals and post-limit steps. The runbook
retains its public compatibility re-exports and its own experiment entry point.
G2 admission builds the expected request directly through `actor_request`;
G3 execution normalizes decisions directly through `actor_response`. Neither
production caller needs the research runbook for these contracts.
The shared modules do not depend on the runbook or the product executor.

## 3. Open semantics layer

| File | Responsibility |
| --- | --- |
| `src/open/wire.rs` | Wire format for proposals and changes (`OpenProposal`, `OpenChange`, `OpenDisposition`) |
| `src/open/semantics.rs` | Admission validation: `OpenValidator::validate` → `AdmissionDecision` |
| `src/open/reducer.rs` | Deterministic reduction and offline replay (`DeterministicOpenReplay`) |
| `src/open/opportunities.rs` | Reducer 5 product availability, cooldown and receipt interrupts; no provider access |
| `src/open/domain.rs` | Projection and domain types (`OpenProjection`, `OpenEntity`, `OpenFact`, `OpenPrecedent`) |
| `src/open/storage/mod.rs` | `open_v1_*` storage and atomic commit (`OpenCommitter::commit`, `OpenFaultPoint`) |
| `src/open/storage/event_append.rs` | Private deterministic event construction for preview and both writers; transaction-local publication of event, projection, visibility and outbox rows |
| `src/open/storage/action_evaluation.rs` | Private in-memory typed intent evaluation, step materialization, bounded replanning and lock evidence against the transaction-bound projection |
| `src/open/storage/execution.rs` | Private SQLite execution ledger, recovery, completion and replay evidence owned by `OpenStore` |
| `src/open/runtime/mod.rs` | Open-world runtime facade: commit, pause/reopen, epoch, branching, offline replay (`replay_offline`), product bridge (`product_submit_*`, `commit_provider_open_proposal`) |
| `src/open/runtime/execution.rs` | Private mock-execution host facade owned by `OpenRuntime` (`MockExecutionHost`) |
| `src/open/context.rs` / `src/open/context_envelope.rs` | Authorized context and host context envelope |
| `src/open/observation.rs` / `src/open/narration.rs` | Observation barrier and narration gate |
| `src/open/jobs.rs` / `src/open/trusted_dispatch.rs` | Job storage, trusted dispatch sets and dependency certificates |
| `src/open/pack.rs` | World pack (rules, digest, public materials) |
| `src/open/execution.rs` / `src/open/execution_prompt.rs` / `src/open/execution_mock.rs` | Execution clock, mock completion, execution policy, request construction and snapshots |
| `src/study/open_contract.rs` | Study plan and trajectory-pack validation (G4) |
| `src/migration/branch_registry.rs` / `src/migration/legacy_migration.rs` | Branch registration and legacy data migration |

## 4. Research host layer

| File | Responsibility |
| --- | --- |
| `src/research/host.rs` | Host facade: `open`/`create`, `prepare_call_for_actor_*`, pause/resume/close, checkpoints and `fork_at`, `run_until` |
| `src/research/store.rs` | `open_research_v2_*` storage: records, calls, tickets, checkpoints, pause/resume state machine |
| `src/research/domain.rs` | `ResearchRecord`, `ResearchHead`, `ProviderCommitTicket`, roles and output types |
| `src/research/mind.rs` / `src/research/context.rs` | Actor mind and context assembly |
| `src/research/scheduler.rs` | Deterministic research-side scheduling |
| `src/actor/request.rs` | Actor decision contract and shared request preparation, including authorized research decision-task materialization |
| `src/actor/response.rs` | Shared actor decision wire types, normalization, capture error recording, derived-output acceptance and provider-action commit |
| `src/research/vertical_slice.rs` | Multi-actor experiments and runbook entry points; compatibility re-exports for existing actor-step and wire callers |
| `src/research/pilot.rs` | Bounded live batches (compiled with `research-pilot`) |
| [`src/study/runner/mod.rs`](../../src/study/runner/mod.rs) | Mock treatment assignment, execution prerequisites, simulation and rehearsal evidence |
| [`src/study/runner/plan.rs`](../../src/study/runner/plan.rs) | Persisted plan and manifest schemas, mock constructors, strict parsing and structural validation. Public types enter through `study_runner`. |
| [`src/study/materials.rs`](../../src/study/materials.rs) | Probe-kind material bindings, material registry and blind rating provenance |
| `src/study/analysis.rs` / `src/study/gate.rs` | Study analysis and gate reporting |

### Verified analysis input ownership

Before: analysis verified a package, then reopened its manifest, ratings and
approval files independently. After: the verifier returns an in-memory input
bound to the checked manifest identity and ordered rating and approval bytes.
Graph reads are checked against the same manifest file digests. Strict
attestation additionally validates its signature, bindings and independent
SQLite and graph contracts before returning the stricter input type.
Descriptive analysis retains its legacy qualification rules; the planner only
consumes the strict result. Both decode the selected rating bytes without a
filesystem dependency, and the planner reads its budget from the bound approval
bytes. The public success-only verification functions remain compatibility
entry points. This is an engineering ownership change, not new study evidence.

## 5. Authorization layer

| File | Responsibility |
| --- | --- |
| `src/model/permit.rs` | `ProviderProfile`, `LiveApproval`, `ProviderPermit`, `ModelRequest`, `ProviderSendReservation` |
| `src/model/http.rs` | Sole HTTP transport implementation (`live-model`); controlled constructors and diagnostics |
| `src/model/fake.rs` | Fake transport for tests |
| `src/model/admission_ledger.rs` | G2 frozen transport ledger: slot identity, approval, fence, authority witness |
| `src/model/live_admission.rs` | Live admission bridge (extract public source boundary from request bytes) |
| `src/study/controlled_intervention_fixture.rs` / `src/study/three_branch.rs` | G3 controlled-intervention fixture and three-branch study (offline gate and live batch ledger) |
| `src/model/single_send.rs` | Owner authorization and capability payload for single send |

## 6. Migration layer

| File | Responsibility |
| --- | --- |
| `src/migration/authority_registry.rs` | Source sealing/destination activation state machine: `AuthorityState`, `WriterControl`, `TransferGrant`, `TransferPhase` |
| `src/migration/fence.rs` | Write-authority handoff fences (`AuthorityFence`, `AuthorityToken`, `acquire_fences`) |
| `src/migration/export.rs` | Bundle export: directory, digest manifest, managed-source export and sealing finalization |
| `src/migration/import/mod.rs` | Strict precheck, staged import, activation publication, source release |
| `src/migration/import/staged_verification_reads.rs` | Fresh staged verification reads and reads bound to an acquired source/destination reservation |
| `src/foundation/sqlite_file.rs` | Raw SQLite VFS reads for lock-preserving preflight and family hashing; no SQL or recovery |
| `src/migration/import/registry_family/windows_journal.rs` | Windows cold-journal identity and content binding without pinning a journal across pager recovery |
| `src/migration/import/registry_family.rs` | Streaming registry-family digests and recognition of a bound, inactive rollback journal |
| `src/migration/import/unix_reserved_lock_regressions.rs` | Platform-matched reservation-reader and OS-lock regression cases; retains registered Unix test identities |

## 7. Legacy core and compatibility bridges

| File | Responsibility |
| --- | --- |
| `src/legacy/runtime/mod.rs` | Legacy runtime facade (`Runtime`, `ReadOnlyRuntime`), caller-owned snapshots, transactions and write-authority fencing |
| `src/legacy/runtime/history.rs` | Private legacy history reader: reconstruct accepted events from genesis (`replay_store`), check projection, mirrors and control consistency (`load_checked`), and validate state for readers and writers |
| `src/legacy/storage.rs` | Legacy schema (`meta`/`events`/`projection`/`control`/`registry_*`) and write transactions |
| `src/legacy/domain.rs` | Domain types and `WorldState` |
| `src/legacy/action.rs` | Actions, intentions, steps and replanning |
| `src/legacy/scheduler.rs` | Legacy deterministic scheduling and pause fence |
| `src/legacy/mind.rs` / `src/legacy/observation.rs` / `src/legacy/view.rs` / `src/legacy/summary.rs` / `src/legacy/retrieval.rs` | Mind, observation barrier, authorized views, summary, retrieval |
| `src/foundation/wire.rs` / `src/legacy/mock.rs` / `src/legacy/mock_runtime.rs` | Strict JSON and mock runtime |
| `src/legacy/genesis.rs` / `src/foundation/fault.rs` / `src/legacy/autonomy.rs` / `src/legacy/administration.rs` | Genesis record, fault injection points, legacy autonomy requests and world administration types |

`Runtime::replay` authorizes the read and passes its transaction to
`replay_store`. Bundle export and staged import use both legacy readers on
their existing connections. See `runtime::cancellation_replay_tests` for the
direct-cause, extra-root and audit-reason cases, and `bundle_export` and
`bundle_stage_import` for the migration entry points.

## 8. Executables (15)

`Cargo.toml` declares `default-run = "realworld"`; `src/main.rs` is the
main binary and `src/bin/` contains 14 others.

| Executable | Source | Purpose | Compilation gate |
| --- | --- | --- | --- |
| `realworld.exe` | `src/main.rs` | Legacy local research CLI: `demo` / `status` / `events` / `replay` / `sqlite-info`; `demo` runs fixed GOLD-MOVE | None |
| `realworld_demo.exe` | `src/bin/realworld_demo.rs` | Product player CLI: `init` / `play` / `replay` | None |
| `player_cli.exe` | `src/bin/player_cli.rs` | Early player-view CLI (`Runtime` + authorized query) | None |
| `research_cli.exe` | `src/bin/research_cli.rs` | Early read-only researcher CLI | None |
| `crash_probe.exe` | `src/bin/crash_probe.rs` | World history crash/recovery probe | Without `fault-injection`, prints a message and exits 2 |
| `open-execution-crash-probe.exe` | `src/bin/open_execution_crash_probe.rs` | Open semantics fault-point probe | None |
| `mock-experiment.exe` | `src/bin/mock_experiment_cli.rs` | Mock completion experiments and trajectory packs | None |
| `research-experiment.exe` | `src/bin/research_experiment_cli.rs` | Research runbook entry point (including `research_pilot_tests`) | Many functions gated by `research-pilot` / `offline-admission` / `test-authority` |
| `offline-admission-runner.exe` | `src/bin/offline_admission_runner.rs` | Offline admission preflight runner | Without `offline-admission`, prints `G2_ADMISSION_STOP_NO_POST_FEATURE_REQUIRED` and exits 2 |
| `controlled-intervention.exe` | `src/bin/controlled_intervention_cli.rs` | Controlled-intervention fixture generation | None |
| `managed-transfer.exe` | `src/bin/managed_transfer.rs` | Full managed-transfer CLI (seal → authorize → export → precheck → stage → activate → release) | None |
| `bundle-format-guard.exe` | `src/bin/bundle_format_guard.rs` | Bundle format guard (case-by-case judgment against 277 frozen fixtures) | None |
| `source-inventory.exe` | `src/bin/source_inventory.rs` | Source/database inventory and digest | None |
| `bundle-export.exe` | `src/bin/bundle_export.rs` | Export bundle from existing database | None |
| `bundle-stage-import.exe` | `src/bin/bundle_stage_import.rs` | Destination staged import | None |

## 9. Test targets

- 46 `tests/*.rs` integration test files; shared subprocess helpers live under
  `tests/support/`.
- Library `#[cfg(test)]` modules (`src/**`) and `research_pilot_tests` in
  `src/bin/research_experiment_cli.rs`.
- Fixtures: `tests/fixtures/wp5b0/**` (277 files, 53 directories, including
  25 frozen cases in `oracle/EXPECTED_CASES.csv`),
  `fixtures/FROZEN_MATERIALS/**`, and synthetic G2 approvals and proposals in
  `fixtures/`.
- See [build and test](../development/build-and-test.md) for feature gating
  and individual targets.

The explicit target tables in `Cargo.toml` use semantic executable and test
selectors and map one-to-one to semantic source files. There is one source per
target; no compatibility harness runs a second copy. Established G2/G3
module names include `provider_admission_ledger`, `provider_live_admission`,
`controlled_intervention_fixture` and `three_branch_study`. Their physical
paths are listed above. The repository checker excludes frozen fixtures, not
active research source paths. The private autonomy and administration modules
have semantic names; obsolete stage-labelled aliases and wrappers are removed
from the public root surface.

### Compatibility names and registered identities

| Retained names | Reader or binding |
| --- | --- |
| Pinned historical workflow selectors such as `g3_c1_offline::tests::c1r4_loopback_fault_matrix_uses_g3_permit_transport_and_ledger` | The G3 diagnostic and regression jobs overlay a specific historical revision and intentionally address its historical source path. These are not current-module compatibility exports. |
| Registered G2/G3 case identifiers and protocol labels | Evidence consumers, frozen fixtures, approval/registration schemas and historical crosswalks. Existing compatibility names and actual logical owners are distinguished above. |
| `WP*_*_VERSION` and versioned `wp*.protocol/*` values | Persisted protocol/version contracts. The former `create_wp3_*`, `B*Spec` and `create_c_scenario` engineering names are retired; `create_administration_scenario` and semantic request types are canonical. |
| AdmissionIdentity, AdmissionLedger, `authority_commit_witness`, admission preparation/transport entry points, three-branch study entry points and EXP02/EXP03 pilot ledger selectors | Active semantic Rust APIs plus specific approval/registration schemas, release envelopes and one-time ledger locations. Registered EXP/G2/G3 values remain unchanged. |
| Registered study cohorts and evidence matrices, including B03K capture, C1–C5 admission studies, G3 loopback, source inventory and managed transfer | Registered case IDs, fixture paths, approval bindings and evidence crosswalks only. Active Rust test selectors use responsibility-based names; the cohort labels remain only where a consumer reads them as study identity. |
| Recorded S1 route/core and B03E candidate-builder strings, and the managed staging directory marker | Versioned evidence labels and crash-recovery tooling. The source symbols use domain names. |
| Versioned JSON/SQLite identifiers, fixture paths, evidence IDs, CLI flags and output, environment variables and digest domains | Persisted readers, automation and historical evidence. Path-sensitive fingerprints change on source moves; byte-only fingerprints depend on their actual inputs. See [build and test](../development/build-and-test.md#source-names-and-implementation-identity). |

## 10. Self-verification and documentation artifacts

| File | Purpose |
| --- | --- |
| `build.rs` | Compile-time source lineage fingerprint, writes `$OUT_DIR/source_lineage.rs` (domain prefix `realworld-source-lineage/1`) |
| `src/verification/implementation_manifest.rs` | Candidate implementation digest and compile-time source-lineage accessors |
| `src/verification/evidence_verifier.rs` | Evidence-package verifier |
| `SOURCE_LINEAGE.md` | Human-readable fingerprint inventory (not read by code) |
| `scripts/gen_source_lineage.ps1` | Recomputes and rewrites the inventory with the same algorithm |
| `docs/development/operator-runbook.md` | Inventory and reasons for 17 `#[ignore]` cases |
