# Module map

A flat inventory of crate modules, binaries and test targets, grouped by
layer and responsibility. Use this when you know what to change but not
where it lives. See [overview.md](overview.md) for the conceptual flow.

The compile-time source lineage fingerprint covers every Rust file under
`src/`. See the [generated inventory](../../SOURCE_LINEAGE.md).

Source file names describe responsibilities. Cargo executable and integration
test selectors with historical labels remain explicit compatibility names in
`Cargo.toml`; they do not identify a second implementation or test harness.
See the [coding style](../development/coding-style.md).

## 1. Layers

```text
Product          src/product_*.rs            Player session, world content, authorized views, ordered wire
Open semantics   src/open_*.rs               Proposal format, admission, reduction, storage, observation, branching
Research host    src/research_*.rs, study_*  Role-based calls, record chain, scheduling, G4 study flow
Authorization    src/provider*.rs, src/trusted_single_send.rs,
                 src/controlled_intervention_fixture.rs, src/three_branch_study.rs
Migration        src/authority_*.rs, bundle*.rs, open_registry.rs, open_migration.rs
Legacy core      src/runtime.rs, storage.rs, domain.rs, action.rs, scheduler.rs, mind.rs,
                 observation.rs, view.rs, summary.rs, retrieval.rs, wire.rs, mock*.rs, autonomy_requests.rs, world_administration.rs
Self-verification build.rs, src/implementation_manifest.rs, src/evidence_verifier.rs
```

The legacy core (WP1–WP3) coexists with open semantics (WP4 onward).
The former uses fixed effect primitives; the latter is the current direction.
The product uses open semantics; CLI and compatibility tests still use the
legacy `Runtime` path, which must not be removed.

## 2. Product layer

| File | Responsibility |
| --- | --- |
| `src/product_demo.rs` | Player session and `realworld_demo` CLI: `init_session_for_world`, `ProductSession` (`open` / `banner` / `dispatch` / `look` / `player_action_or_speech` / `player_speech` / `wait_round` / `status` / `fork`), `replay_session`, `provider_exchange`, `run_cli` |
| `src/product_actor_step.rs` | One actor step: identity, authorized request orchestration, product decision and authority summaries, and receipt-backed experience updates |
| `src/product_demo/session_lifecycle.rs` | Private product lifecycle owner: durable control intents, legal transition states, writer-open recovery and cursor publication |
| `src/product_demo/player_input.rs` | Classifies player input as a typed action, clarification or bounded model plan using the selected world's vocabulary. Compares requested steps with recorded execution. |
| `src/product_world.rs` | Product fixtures own public names, location aliases and supported input shortcuts. The console uses those names for IDs supplied by authorized views and round outcomes. Aliases and shortcuts stay outside the pack and seed. |
| `src/product_view.rs` | Authorized views: `read_product_player`, `read_product_actor`, `product_actor_sources`, `validate_product_communication` |
| `src/product_mind.rs` | NPC mind structure, `product_actor_state` injection, `actor_mind_source` |
| `src/product_wire.rs` | Ordered `model-context/2` message layout (`build_ordered_product_messages`) and cache stable prefix |

### Actor execution dependencies

Before this split both player and NPC execution imported the actor-step
executor and shared response/request machinery from `research_multinpc`.
The research vertical slice was also implemented in that module.

```text
Before: player / NPC round -> research_multinpc -> ResearchHost / OpenRuntime
        research vertical slice -> research_multinpc
After:  player / NPC round -> product_actor_step -> actor_request / actor_response
        research vertical slice -> research_multinpc -> actor_request / actor_response
        actor_request -> product_wire (ordered messages)
        actor_response / product_actor_step -> ResearchHost / OpenRuntime
```

`ProductSession` still selects actors, durable slots and authorized audiences.
Product rejection reporting and experience persistence live in
`product_actor_step`; the historical `research_multinpc::product_actor_step_tests`
exercise accepted and rejected proposals and post-limit steps. The runbook
retains its public compatibility re-exports and its own experiment entry point.
The shared modules do not depend on the runbook or the product executor.

## 3. Open semantics layer

| File | Responsibility |
| --- | --- |
| `src/open_wire.rs` | Wire format for proposals and changes (`OpenProposal`, `OpenChange`, `OpenDisposition`) |
| `src/open_semantics.rs` | Admission validation: `OpenValidator::validate` → `AdmissionDecision` |
| `src/open_reducer.rs` | Deterministic reduction and offline replay (`DeterministicOpenReplay`) |
| `src/open_domain.rs` | Projection and domain types (`OpenProjection`, `OpenEntity`, `OpenFact`, `OpenPrecedent`) |
| `src/open_storage.rs` | `open_v1_*` storage and atomic commit (`OpenCommitter::commit`, `OpenFaultPoint`) |
| `src/open_action_evaluation.rs` | Private in-memory typed intent evaluation, step materialization, bounded replanning and lock evidence against the transaction-bound projection |
| `src/open_runtime.rs` | World runtime facade: commit, pause/reopen, epoch, branching, product bridge (`product_submit_*`, `commit_provider_open_proposal`) |
| `src/open_context.rs` / `open_context_envelope.rs` | Authorized context and host context envelope |
| `src/open_observation.rs` / `open_narration.rs` | Observation barrier and narration gate |
| `src/open_jobs.rs` / `open_trusted.rs` | Job storage, trusted dispatch sets and dependency certificates |
| `src/open_pack.rs` | World pack (rules, digest, public materials) |
| `src/open_execution*.rs` | Execution clock, mock completion, execution policy and snapshots |
| `src/open_study.rs` | Study plan and trajectory-pack validation (G4) |
| `src/open_registry.rs` / `open_migration.rs` | Branch registration and legacy data migration |

## 4. Research host layer

| File | Responsibility |
| --- | --- |
| `src/research_host.rs` | Host facade: `open`/`create`, `prepare_call_for_actor_*`, pause/resume/close, checkpoints and `fork_at`, `run_until` |
| `src/research_store.rs` | `open_research_v2_*` storage: records, calls, tickets, checkpoints, pause/resume state machine |
| `src/research_domain.rs` | `ResearchRecord`, `ResearchHead`, `ProviderCommitTicket`, roles and output types |
| `src/research_mind.rs` / `research_context.rs` | Actor mind and context assembly |
| `src/research_scheduler.rs` | Deterministic research-side scheduling |
| `src/actor_request.rs` | Actor decision contract and shared request preparation, including authorized research decision-task materialization |
| `src/actor_response.rs` | Shared actor decision wire types, normalization, capture error recording, derived-output acceptance and provider-action commit |
| `src/research_multinpc.rs` | Multi-NPC experiments and runbook entry points; compatibility re-exports for existing actor-step and wire callers |
| `src/research_pilot.rs` | Bounded live batches (compiled with `r1-research-pilot`) |
| `src/study_runner.rs` / `study_analysis.rs` / `study_gate.rs` / `study_materials.rs` | G4 study flow: materials, execution, analysis, gates |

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
| `src/provider.rs` | `ProviderProfile`, `LiveApproval`, `ProviderPermit`, `ModelRequest`, `ProviderSendReservation` |
| `src/provider_http.rs` | Sole HTTP transport implementation (`live-model`); controlled constructors and diagnostics |
| `src/provider_fake.rs` | Fake transport for tests |
| `src/provider_admission_ledger.rs` | G2 frozen transport ledger: slot identity, approval, fence, authority witness |
| `src/provider_live_admission.rs` | Live admission bridge (extract public source boundary from request bytes) |
| `src/controlled_intervention_fixture.rs` / `src/three_branch_study.rs` | G3 controlled-intervention fixture and three-branch study (offline gate and live batch ledger) |
| `src/trusted_single_send.rs` | Owner authorization and capability payload for single send |

## 6. Migration layer

| File | Responsibility |
| --- | --- |
| `src/authority_registry.rs` | Source sealing/destination activation state machine: `AuthorityState`, `WriterControl`, `TransferGrant`, `TransferPhase` |
| `src/authority_fence.rs` | Write-authority handoff fences (`AuthorityFence`, `AuthorityToken`, `acquire_fences`) |
| `src/bundle.rs` | Bundle export: directory, digest manifest, managed-source export and sealing finalization |
| `src/bundle_import.rs` | Strict precheck, staged import, activation publication, source release |
| `src/bundle_import/staged_verification_reads.rs` | Fresh staged verification reads and reads bound to an acquired source/destination reservation |
| `src/bundle_import/registry_family.rs` | Registry family digests, including descriptor-free path checks and SQLite file reads under a Unix reservation |

## 7. Legacy core and compatibility bridges

| File | Responsibility |
| --- | --- |
| `src/runtime.rs` | Deterministic world runtime (`Runtime`, `ReadOnlyRuntime`, write-authority mode, transactions) |
| `src/storage.rs` | Legacy schema (`meta`/`events`/`projection`/`control`/`registry_*`) and write transactions |
| `src/domain.rs` | Domain types and `WorldState` |
| `src/action.rs` | Actions, intentions, steps and replanning |
| `src/scheduler.rs` | Legacy deterministic scheduling and pause fence |
| `src/mind.rs` / `observation.rs` / `view.rs` / `summary.rs` / `retrieval.rs` | Mind, observation barrier, authorized views, summary, retrieval |
| `src/wire.rs` / `src/mock.rs` / `mock_runtime.rs` | Strict JSON and mock runtime |
| `src/genesis.rs` / `fault.rs` / `autonomy_requests.rs` / `world_administration.rs` | Genesis record, fault injection points, legacy autonomy requests and world administration types |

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
| `wp4ab_crash_probe.exe` | `src/bin/open_execution_crash_probe.rs` | Open semantics fault-point probe | None |
| `wp4ab_mock.exe` | `src/bin/mock_experiment_cli.rs` | Mock completion experiments and trajectory packs | None |
| `wp4ab_research.exe` | `src/bin/research_experiment_cli.rs` | Research runbook entry point (including `research_pilot_tests`) | Many functions gated by `r1-research-pilot` / `g2-admission-offline` / `test-authority` |
| `wp4ab_g2_admission.exe` | `src/bin/offline_admission_runner.rs` | G2 admission runner | Without `g2-admission-offline`, prints `G2_ADMISSION_STOP_NO_POST_FEATURE_REQUIRED` and exits 2 |
| `g3_c0_offline.exe` | `src/bin/controlled_intervention_cli.rs` | Controlled-intervention fixture generation | None |
| `r1_managed_transfer.exe` | `src/bin/managed_transfer.rs` | Full managed-transfer CLI (seal → authorize → export → precheck → stage → activate → release) | None |
| `wp5b0_bundle_guard.exe` | `src/bin/bundle_format_guard.rs` | Bundle format guard (case-by-case judgment against 277 frozen fixtures) | None |
| `wp5b1a_source_inventory.exe` | `src/bin/source_inventory.rs` | Source/database inventory and digest | None |
| `wp5b2a_export.exe` | `src/bin/bundle_export.rs` | Export bundle from existing database | None |
| `wp5b2b_stage_import.exe` | `src/bin/bundle_stage_import.rs` | Destination staged import | None |

## 9. Test targets

- 43 `tests/*.rs` integration test files.
- Library `#[cfg(test)]` modules (`src/**`) and `research_pilot_tests` in
  `src/bin/research_experiment_cli.rs`.
- Fixtures: `tests/fixtures/wp5b0/**` (277 files, 53 directories, including
  25 frozen cases in `oracle/EXPECTED_CASES.csv`),
  `fixtures/FROZEN_MATERIALS/**`, and synthetic G2 approvals and proposals in
  `fixtures/`.
- See [build and test](../development/build-and-test.md) for feature gating
  and individual targets.

The explicit target tables in `Cargo.toml` map historical executable and test
selectors to their semantic source files. There is one source per target; no
compatibility harness runs a second copy. G2/G3 source paths are semantic too.
Use `provider_admission_ledger`, `provider_live_admission`,
`controlled_intervention_fixture` and `three_branch_study` for active module
imports. Historical public paths remain aliases; the three library modules
with registered unit-test identities retain their original declaration names
and explicit source paths so exact test filters still work. The repository
checker excludes frozen fixtures, not active research source paths. The
private autonomy and administration modules have semantic names; their
existing public root re-exports are unchanged.

### Compatibility names and registered identities

| Retained names | Reader or binding |
| --- | --- |
| Cargo selectors listed in the explicit target tables, including `wp4ab_research`, `r1_managed_transfer` and `wp5b4b_runtime_authority` | Operator commands, Cargo subprocess executable variables, CI and runner selectors. Each selector and target kind identifies one source. |
| `g2_admission`, `g2_live_admission`, `g3_c0_offline` and `g3_c1_offline` | Existing Rust imports. The G3 diagnostic job also selects the exact registered fault-matrix case against its pinned historical overlay. |
| `WP*_*_VERSION`, `create_c_scenario`, `create_wp3_*_scenario`, `B*Spec` and `BAutonomyReport` | Protocol version constants and exported Runtime methods or request types. The semantic constructors and request re-exports use the same implementation and types. |
| G2 B03D through B03J public admission types and entry points, G3 C0/C1 public study entry points and EXP02/EXP03 pilot ledger selectors | Existing Rust callers and specific approval/registration schemas, release envelopes and one-time ledger locations. Internal handlers use names such as commit witness, external approval dry run, stable ledger and three-branch batch. |
| Numbered test cohorts, including B03K capture, C1–C5 admission studies, G3 loopback, source inventory and managed transfer matrices | Stable harness-qualified case identities and fixture or evidence crosswalks. Runner and subprocess selectors still resolve to the original cases. |
| Recorded S1 route/core and B03E candidate-builder strings, and the managed staging directory marker | Versioned evidence labels and crash-recovery tooling. The source symbols use domain names. |
| Versioned JSON/SQLite identifiers, fixture paths, evidence IDs, CLI flags and output, environment variables and digest domains | Persisted readers, automation and historical evidence. Source moves change implementation identity. See [build and test](../development/build-and-test.md#source-names-and-implementation-identity). |

## 10. Self-verification and documentation artifacts

| File | Purpose |
| --- | --- |
| `build.rs` | Compile-time source lineage fingerprint, writes `$OUT_DIR/source_lineage.rs` (domain prefix `realworld-source-lineage/1`) |
| `src/implementation_manifest.rs` | Candidate implementation digest and compile-time source-lineage accessors |
| `src/evidence_verifier.rs` | Evidence-package verifier |
| `SOURCE_LINEAGE.md` | Human-readable fingerprint inventory (not read by code) |
| `scripts/gen_source_lineage.ps1` | Recomputes and rewrites the inventory with the same algorithm |
| `docs/development/operator-runbook.md` | Inventory and reasons for 17 `#[ignore]` cases |
