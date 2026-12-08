# Architecture overview

RealWorld is an LLM-driven open-world role-play prototype. The model
proposes semantics; the program maintains identity, ordering, time, write
ownership and the event chain. A session has one authoritative world and
three separate stores (`open.sqlite`, `research.sqlite` and session files).
Every model call is authorized by a `ProviderPermit` and, on the research
path, a G2 admission ledger entry committed before send. Model output is
never history: a proposal must pass the validator, deterministic reducer
and atomic SQLite commit. Replay recomputes the projection from committed
events without model calls. This document explains purpose, capabilities,
limits and system flow; details are in `docs/mechanisms/`. Use the
[module map](module-map.md) for physical ownership, logical module paths
and compatibility entry points. The source tree uses one Cargo package;
its subsystem directories are not separate crates or authorization boundaries.

---

## 1. Why it exists

Role-play worlds face a recurring dilemma:

- Hardcoded world semantics (fixed action tables or effect primitives)
  restrict the world to what developers anticipate. Free player input
  becomes finite actions, defeating the open-world claim.
- Giving the model unrestricted state-write access makes history
  untrustworthy: events may be rewritten repeatedly, cannot be reviewed
  afterward, and consequences cannot be attributed.

RealWorld **separates these responsibilities** (ADR-0001, OPEN-2026-10-26):

- **The model judges semantics:** what natural language means, what an NPC
  believes, whether an action holds and how conflicts are adjudicated.
- **The program maintains trusted history:** identity, numbering, time,
  ordering, idempotency, write authority, event chain and projection.

It is a **research prototype**, not a product. It tests whether this
division is viable (RQ1–RQ5 and SEM-01…05), rather than first building a
game ready for release.

## 2. What it can and cannot do

### Capabilities

- Run five NPCs and three locations in one authoritative world; players act
  through natural language or commands. Each world's definition in
  `src/product/world/` supplies its actors.
- Model-mediated actions follow authorized views, request construction,
  applicable permission and admission, semantic validation, deterministic
  reduction and SQLite commit boundaries. Deterministic fast paths need
  no model request (section 4).
- Pause, reopen, stop cleanly and derive checkpoint branches (`/fork`),
  maintaining only one valid writer epoch at a time.
- Replay committed history entirely offline without model calls or network.
- WP3C managed stores can migrate without network; the current
  `realworld_demo` product world cannot use this capability (L-15).
  Source sealing → export → destination precheck → staged import →
  activation → source release (`src/migration/authority_registry.rs`, `src/migration/export.rs`,
  `src/migration/import/mod.rs`, `src/bin/managed_transfer.rs`).
- Historical Windows baselines record successful compilation and zero test
  failures for default and formal research configurations
  (see [build and test](../development/build-and-test.md)).

### Limitations

- **Research has not passed.** The verdict is CONDITIONAL / NOT_READY.
  P, G4 and E are BLOCKED; 39 of 60 cases were never run. Engineering
  closeout acceptance is not R1 research GO. See
  [known limitations](../limitations/known-limitations.md).
- **No real model calls without authorization.** `ProviderPermit` requires
  A3 or A4 approval. The public repository provides no valid approval
  for new calls. Historical G3-C1R4-005 stopped on HTTP 200 with invalid
  provider schema.
- **Model identity cannot be verified.** Requested and returned labels
  differ; status is `LABEL_VARIANT_UNVERIFIED`.
- **Not a production system.** No concurrent multi-process writers,
  operational interfaces or backward compatibility guarantee; storage
  versions `open_v1` / `open_research_v2` are research-stage formats.

## 3. System flow

A player or NPC action crosses the following boundaries in order.
Each boundary is independently testable.

```text
Agent input (natural language or command)
   │  src/product/session/mod.rs  ProductSession::dispatch
   ▼
Product entry point
   │  player_action_or_speech / player_speech / wait_round
   ▼
Authorized view (only what this actor may see)
   │  src/product/view.rs  read_product_player / product_actor_sources
   ▼
Mind request (role + job + material digest)
   │  src/research/host.rs  prepare_research_call_for_actor_*
   ▼
ProviderPermit and admission ledger (record before send)
   │  src/model/permit.rs  ProviderPermit::authorize_for_call
   │  src/model/admission_ledger.rs  AdmissionLedger (research path)
   ▼
Model transport (sole exit; fail closed, no retry)
   │  src/model/http.rs  HttpModelTransport::invoke_with_response_capture
   ▼
Open semantic validation (legality and source reachability)
   │  src/open/semantics.rs  OpenValidator::validate -> AdmissionDecision
   ▼
Deterministic reducer (same event sequence yields same projection)
   │  src/open/reducer.rs  DeterministicOpenReplay
   ▼
Atomic SQLite commit (events + projection + receipts + jobs + idempotency + outbox)
   │  src/open/storage/mod.rs  OpenCommitter::commit
   ▼
Views and persistence (read by next /look, /status, replay)
```

Three read surfaces stay separate: **event chain** (append-only history),
**projection** (recomputed from events) and **view** (authorization-filtered
for the actor). Models see views and packaged public material, not other
actors' private cognition.

## 4. Minimal executable scenario, traced end to end

Each step corresponds to existing files and functions.
See [quick start](../getting-started/quickstart.md) for commands.

### 4.1 `realworld_demo init --session <dir>`

1. `main` in `src/bin/realworld_demo.rs` calls
   `realworld::product_demo::run_cli`.
2. The `"init"` branch calls `init_session_for_world`
   (`src/product/session/mod.rs`).
3. `ProductWorldFixture::for_world_id` (`src/product/world/mod.rs`) obtains
   the world pack: five NPCs, three locations, four routes and the keypad
   and door of the sealed archive.
4. `OpenRuntime::create_with_branch` (`src/open/runtime/mod.rs`) creates
   `open.sqlite`; `seed_open_runtime` writes seed events.
5. `ResearchHost::create` (`src/research/host.rs`) creates
   `research.sqlite`.
6. Persist `session.json` (`SessionMeta`), `cursor.json` (`CursorFile`),
   `product_slots.json` and `product_live_ledger.json` (`SlotLedger`),
   `world.json`, `seed.json` and `evidence/`.

Result: a new playable session with aligned epochs.

### 4.2 `play --session <dir>`: open session

1. The `"play"` branch of `run_cli` constructs `ProductSession::open`
   (`src/product/session/mod.rs`).
2. Validate `SessionMeta.schema_version` and `pack_digest`; discrepancy
   returns `INVALID_REFERENCE` without guessing.
3. Under the product writer lock, `ProductRunMode::from_config` chooses
   mode: no config means `OFFLINE_FIXTURE`; `LIVE` requires `--config`
   and `live-model`. The primary slot ledger owns step identities.
4. In-flight slots become `unknown` with `OPEN_BLOCKED` (unresolved
   sends cannot be treated as absent).
5. The private `product_demo/session_lifecycle.rs` owner inspects both
   control states before writer-open recovery. A valid interrupted control
   is recovered before generic epoch alignment; ambiguous legacy divergence
   and invalid intents fail closed without advancing either epoch.
6. `OpenRuntime::open_existing_with_branch` and `ResearchHost::open` (or
   the explicit product-stop recovery path) retain store validation and
   writer fences. The owner publishes the derived cursor only after the
   authoritative control states agree.
7. Print `ProductSession::banner`: mode, model label, world, branch,
   player identity and commands.

### 4.3 `/look`

`dispatch` → `look` → `read_product_player` (`src/product/view.rs`).
Returns the player's authorized view: location, visible NPCs, received
messages and receipts. Neither banner nor `/look` exposes another actor's
private cognition.

### 4.4 Natural-language input

Example composite plan: inspect the note carried by the player, then go
to the archive room.

1. `dispatch` sees no leading slash and calls `player_action_or_speech`.
2. `classify` in `src/product/session/player_input.rs` builds the bounded
   plan and selects a typed action, clarification or model interpretation.
   Multiple steps or a condition select the model with the complete plan.
3. The session executes a direct action through `player_typed_action`,
   displays a clarification, or passes the selected plan to
   `player_model_action` for both context and execution reporting.
4. The model path uses
   `prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources`
   (`src/research/host.rs`) to prepare a role/job/material-digest-bound call.
5. `provider_exchange` (`src/product/session/mod.rs`): live mode authorizes via
   `ProviderPermit::authorize_for_call` (`src/model/permit.rs`) before
   `HttpModelTransport`; offline mode uses fixture decisions and persists
   `evidence/step-*.request.json` / `.response.json`.
6. Model output is wrapped in an open proposal; `open_runtime`
   `accept_candidate` → `OpenValidator::validate`
   (`src/open/semantics.rs`) yields `AdmissionDecision`.
7. On acceptance, `OpenCommitter::commit` (`src/open/storage/mod.rs`) writes
   events, projection, receipts, jobs, idempotency and outbox in one
   SQLite transaction. Fault points roll back without partial history.

### 4.5 `/wait`

`wait_round` (`src/product/session/mod.rs`) prepares one call per NPC in
`fixture.npc_ids()` order: get its authorized view and reachable
locations, collect colocated recipients and validate communication
reachability, then send the mind request. A measured round produced five
events, one per NPC. Actor failure uses `record_actor_failure` to record
failure class, advance cursor and not resend the failed call.

### 4.6 `/pause`, `/resume` and `/quit`

The product lifecycle owner atomically publishes a bounded
`product_control.json` intent before the first durable effect. The record
binds the operation to the session, world, branch, pack, starting history
heads and writer epochs. It is not an authorization or a provider receipt.
The research host owns its writer controls and ticket invalidation; the
world runtime owns its writer controls, dispatch invalidation and audit.
The world pause bit, epoch and control audit commit in one transaction.
Quit also closes the research host. Cursor and primary slot publication
follow the store effects; only then is the intent removed.

A failed lifecycle command fences further gameplay and background rounds
in that session and returns a nonzero status from the batch CLI. On reopen
the owner completes missing stop effects, or rolls an interrupted resume
back to a paused, explicitly resumable session. It does not resume an
unknown send or overwrite pending reconciliation. An older stop without
an intent is recovered only when the durable reason and epoch relationship
identify the missing effect. This is a process-interruption recovery
protocol, not a cross-database transaction or a power-loss guarantee.

### 4.7 Reopen and `replay`

Reopen follows section 4.2. Replay bypasses the CLI loop: the `"replay"`
branch calls `replay_session`, which revalidates the session binding and
uses `OpenStore::read_replay_snapshot` on a read-only SQLite connection.
It validates the committed event chain and projection without writer
recovery, then reports `mode: REPLAY`, `live_posts: 0`.

> Historical defect: UTF-8 BOM-prefixed `/resume` entered the
> natural-language path and returned `WRITER_NOT_ACTIVE` from the pause
> guard. See [L-07](../limitations/known-limitations.md) for the lexical
> fix and regression tests. This does not validate every writer epoch
> or reopening scenario.

## 5. Key data structures

| Structure | Location | Purpose |
| --- | --- | --- |
| `WorldState` | `src/legacy/domain.rs` | Legacy world aggregate (WP1/WP2 actors, positions, facts, jobs); product uses the following layers |
| `OpenProjection` | `src/open/domain.rs` | Open-world projection: `seq`, `head_digest`, entities, facts, precedents, utterances, visibility receipts; recomputable from event chain; source of world views |
| `OpenChange` / `OpenProposal` / `OpenDisposition` | `src/open/wire.rs` | Draft semantic changes and disposition (`propose` / `clarify` / `reject`); schema defined by `OPEN_SCHEMA_VERSION` |
| `AdmissionDecision` / `ValidatedOpenChanges` | `src/open/semantics.rs` | Admission decision (ready / clarification / rejudge / rejection / pause) and validated change set; stable rejection codes |
| `ResearchRecord` / `ResearchHead` / `ProviderCommitTicket` | `src/research/domain.rs` | Append-only host records, head digest and ticket binding provider output to one world commit |
| `AdmissionIdentity` / `AuthorityCommitWitness` | `src/model/admission_ledger.rs` | Frozen send-slot identity (approval, batch, slot, head, epoch, context/material/source/request digests, etc.) and authoritative post-commit readback witness; private fields prevent caller fabrication |
| `ProviderPermit` / `LiveApproval` | `src/model/permit.rs` | Single-call authorization bound to role, material digest, job, request digest and expiry |
| `TransferGrant` / `WriterControl` / `DestinationOffer` / `TransferPhase` | `src/migration/authority_registry.rs` | Managed-transfer authorization, writer control, destination offer and phase state machine |
| `TrustedDispatchSetSeal` / `DependencyCertificate` | `src/open/trusted_dispatch.rs` | Trusted dispatch-set seal and dependency certificate establishing ordered processing of the same candidates |

## 6. SQLite schema families

The three families evolve independently and use table prefixes. Mixing
them is a bug.

### `open_v1_*` (open-world store, `open.sqlite`)

Created by `src/open/storage/mod.rs`:

- Metadata and chain: `open_v1_meta`, `open_v1_events` (`seq`,
  `event_id`, `event_digest`, `previous_event_digest`),
  `open_v1_projections`.
- Idempotency and in-flight work: `open_v1_jobs`, `open_v1_pending_jobs`.
- Derived surfaces: `open_v1_audit`, `open_v1_narration`,
  `open_v1_visibility`, `open_v1_outbox`.
- Research: `open_v1_research_records`, `open_v1_mind_updates`,
  `open_v1_mind_state`, `open_v1_experience_memories`,
  `open_v1_pending_mind_intents`, `open_v1_action_intents`.
- Candidate competition: `open_v1_candidate_groups`,
  `open_v1_settlement_journal`, and `open_v2_dispatch_sets`,
  `open_v2_candidates`, `open_v2_settlement_journal`,
  `open_v2_actor_fairness`.

### `open_research_v2_*` (research-host store, `research.sqlite`)

Created by `src/research/store.rs`: `meta`, `records`, `jobs`, `calls`
(including request/response bytes and digests), `commit_tickets`,
`checkpoints`, `mind_items`, `receipts`, `workflows`, `tasks`,
`observations`, `outbox`, `projection`, `branch_origins`, `audit`,
`trusted_single_sends`.

### Managed transfer and authority registry

- `src/migration/authority_registry.rs` (version `r1.authority-registry/0.1`):
  `registry_meta`, `writer_control`, `transfer_operations`.
- `src/migration/export.rs` / `src/migration/import/mod.rs`: a bundle is an export
  (directory + digest manifest), not a new database; strict precheck
  precedes staged import.
- `src/migration/branch_registry.rs`: `open_registry_meta`,
  `open_registry_operations`, `open_registry_writer_leases` (branch
  registration and write leases).
- Coexisting migration-period schemas: legacy `meta` / `events` /
  `projection` / `control` in `src/legacy/storage.rs`, and `g2_admission_*`
  (`meta` / `approvals` / `slots` / `fences`) in
  `src/model/admission_ledger.rs`.

## 7. Safety and causal invariants

1. **Fail closed.** Unknown, unbound, expired or ambiguous conditions stop
   with stable error codes. No implicit retry or best-effort fallback.
2. **No implicit retry.** Unknown send slots are marked on reopen, never
   treated as unsent; the G2 ledger's `STABLE_ONCE` semantics block
   duplicate and unresolved reuse.
3. **One provider authorization path.** Every outbound call needs a
   `ProviderPermit`; private fields and core-generated bindings prevent
   adapter fabrication.
4. **Ledger before send.** Research paths persist intent before transport
   in G2. Credential and transport failures are recorded; no unrecorded
   send gap.
5. **Write-authority fencing.** One valid writer epoch per world.
   Managed stores reject legacy immediate writes (`AUTHORITY_REQUIRED`);
   transfer allows destination activation only after source sealing.
6. **Deterministic replay.** Same event chain yields same projection digest;
   no model or network calls. Reducer reads events, not environment.
7. **Model does not write history.** Model output is a proposal requiring
   validator, reducer and atomic commit. Caller SQL is prohibited.
8. **Private cognition stays scoped.** Actor-filtered views; leak tests
   exist and must not be weakened.

## 8. Known limitations and open issues

See [known limitations](../limitations/known-limitations.md) for the full
list, statuses and resolution conditions:

- Research verdict CONDITIONAL / NOT_READY; no real SEM-01…05 or G4 evidence.
- Live verification requires authorization; the public repository provides
  no valid A3/A4 approval for new calls. Historical product A4 approval
  does not grant new research calls.
- Model identity `LABEL_VARIANT_UNVERIFIED`.
- L-07 BOM command parsing is fixed. Illegal paused writes still return
  `WRITER_NOT_ACTIVE`; the fix does not establish other reopen/write
  authority scenarios.
- 17 `#[ignore]` cases depend on operator material or authorization;
  `tests/bundle_export.rs` requires `.git`.
- Legacy provider message readers have regression fixes (L-11). Exact
  restoration of historical captured material remains constrained by
  original wire contracts and external evidence; see the operator runbook.
- Managed transfer and product layer entered one tree only during closeout;
  historical verification confirms product worlds cannot use the existing
  WP3C managed-transfer chain (L-15).

## 9. Code navigation by question

| Question or change | Location |
| --- | --- |
| How NPCs decide actions | `wait_round` in `src/product/session/mod.rs` → `prepare_research_call_for_actor_*` in `src/research/host.rs` → `src/research/mind.rs`; mind state in `open_v1_mind_state` |
| How player language becomes an event | `classify` in `src/product/session/player_input.rs` → `player_typed_action` / `player_model_action` in `src/product/session/mod.rs` → authoritative submission in `src/open/runtime/mod.rs` |
| Pause / resume / reopen | `pause` / `resume` / `quit` in `src/product/session/mod.rs`; world `pause` / `reopen` in `src/open/runtime/mod.rs`; research `pause` / `resume` / `close` in `src/research/host.rs` |
| Derive a child world | `ProductSession::fork` (`src/product/session/mod.rs`) → `ResearchHost::fork_at` + `OpenRuntime::create_fork_from_projection` |
| Configure and authorize models | `src/model/permit.rs` (`ProviderProfile`, `LiveApproval`, `ProviderPermit`); `ProductRunMode::from_config` (`src/product/session/mod.rs`) |
| Send admission ledger | `src/model/admission_ledger.rs`, `src/model/live_admission.rs`; `g2_admission_slots` |
| Semantic validation criteria | `src/open/semantics.rs` (`OpenValidator::validate`, `AdmissionDecision`) |
| Reduce events to projection | `src/open/reducer.rs` (`DeterministicOpenReplay`) |
| Atomic world commit | `src/open/storage/mod.rs` (`OpenCommitter::commit`, `OpenFaultPoint`) |
| World and NPC content | `src/product/world/archive.rs`, `src/product/world/snowbound_inn.rs` |
| Managed transfer | `src/migration/authority_registry.rs`, `src/migration/fence.rs`, `src/migration/export.rs`, `src/migration/import/mod.rs`, `src/bin/managed_transfer.rs`; [mechanism](../mechanisms/managed-transfer.md) |
| Run tests and configure features | [Build and test](../development/build-and-test.md) |
| Evidence and gates | `research/`; [known limitations](../limitations/known-limitations.md) for offline artifacts and operator directories |
| Implementation identity fingerprint | `build.rs` + `src/verification/implementation_manifest.rs`; human-readable `SOURCE_LINEAGE.md` |
| Error codes | `Error` in `src/lib.rs` (stable `&'static str` code only); module calls to `Error::new("CODE")` |
