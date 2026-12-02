# Persistence and replay

History is an append-only, hash-chained event table; the projection is a cache
that must be reproducible from that chain. Replay recomputes the projection
without model calls or network access. Idempotency keys, send-slot ledgers and
pause cursors live beside history so interrupted processes resume into a
defined state rather than an inferred one.

## 1. Three stores, three responsibilities

| Store | File | Writer | Contents |
| --- | --- | --- | --- |
| Open-world store | `open.sqlite` | `OpenRuntime` / `OpenCommitter` | Event chain, projection, audit, visibility, outbox, candidate competition |
| Research host store | `research.sqlite` | `ResearchHost` / research storage | Record chain, call and response bytes, commit tickets, checkpoints, mind entries |
| Product session files | JSON/JSONL in a directory | `ProductSession` | Session identity, cursor, send-slot ledger, transcript and trace |

Separation is deliberate: world history and research records have different
lifecycles (research records may be invalidated or replayed into another
branch). Combining them would turn world replay into experiment replay.

## 2. Event chain

The columns of `open_v1_events` make the chain verifiable:

```text
seq                   Sequence (stored as text to avoid precision issues)
event_id              Event identity, UNIQUE
event_digest          Current event digest
previous_event_digest Previous event digest
json                  Event payload
```

Integrity requires each `previous_event_digest` to equal the preceding
`event_digest` and `seq` to be contiguous. Any gap is `CORRUPT_STATE`; no
repair by guessing is attempted.

`open_v1_projections` contains one row (`id = 0`) with `json` and
`state_digest`. It is a **cache**, recomputable from the event chain.
Projection corruption and history corruption therefore differ greatly in severity.

## 3. Reduction and replay

- `DeterministicOpenReplay` in `src/open_reducer.rs` implements `OpenReplay`:
  input event chain, output projection. No clock, environment or model.
- `replay_offline()` in `src/open_runtime.rs` recomputes from committed events
  and returns `OpenProjection` (including `seq` and `head_digest`).
- `replay_session` in `src/product_demo.rs` is the product entry point. It
  verifies `branch_id` and `pack_digest` in `session.json` against the world
  pack (mismatch: `INVALID_REFERENCE`), then uses
  `OpenRuntime::open_with_branch` + `replay_offline` and reports
  `mode: REPLAY`, `live_posts: 0`.

Replay excludes model participation, so identical projections from identical
event chains in two processes are mechanically testable rather than narrative.

The legacy world has a corresponding replay capability (`src/runtime.rs`,
`realworld replay --db`) with the same semantics: recompute and compare
without modifying history. Note that `Runtime::open` safely reopens the
world as PAUSED and invalidates the old `run_epoch`. Legacy CLI `status` /
`events` / `replay` / `sqlite-info` **are not side-effect-free observers**,
as documented in the help text in `src/main.rs`.

## 4. Idempotency

`open_v1_jobs` uses `idempotency_key` as its primary key and also stores
`request_digest`, `event_id`, `event_digest` and `seq`. Repeating the same
key and digest returns an existing-result response
(`Ack.idempotent_replay = true`), not a second event. The same key with a
different digest is an error, not an overwrite.

This makes client retry safe and explains why implicit retries are **not**
allowed in the transport layer: retries must be initiated explicitly by the
upper layer with the same idempotency key.

## 5. Checkpoints and unresolved state

- `cursor.json`: `next_step`, `paused`, `clean_stop`. Records where to
  continue and whether the preceding stop was clean or interrupted.
- `product_slots.json` / `product_live_ledger.json`: send-slot ledgers with
  each slot's state, job, call, request/response digests and error code.
- On session open, remaining `in_flight` slots become `unknown` and are marked
  `OPEN_BLOCKED: prior provider outcome is unknown`. **Unresolved does not
  mean it did not happen.**
- `synchronize_runtime_epoch`: advances a lagging world epoch; a world epoch
  ahead of the research host is `STALE_EPOCH`; disagreement on pause state is
  `OPEN_BLOCKED`. The epoch clocks who still has write authority; the two
  sides cannot calculate it independently.

## 6. Crash safety

`OpenFaultPoint` (`src/open_storage.rs`) enumerates transaction injection
points after events, projection, receipts, jobs, idempotency, outbox, and
branch stages (after creation, created, validated), after child-epoch commit,
before/after rename, before/after registry publication and before/after reply.
`FaultPoint` in `src/lib.rs` is the corresponding legacy-world set.

Tests forcibly interrupt processes at these points, reopen and assert that
the world is either pre-commit or post-commit, never events without projection
or vice versa. This is the operational definition of atomic commit here.

Legacy `crash_probe` requires `--features fault-injection`; without it, the
binary only prints a message and exits 2, intentionally preventing the
assumption that injection is always available.

## 7. What replay proves and does not prove

**Proves:** the projection can be deterministically recomputed from the given
event chain; replay has no model, network or external clock dependency;
commit atomicity holds at the tested injection points.

**Does not prove:** whether world contents are correct. Semantic correctness
is a research question (SEM/G3), and those gates are BLOCKED. Replay is an
engineering property, not a research conclusion.

## 8. Where to make changes

| Change | Location |
| --- | --- |
| Event and projection tables | Table definitions in `src/open_storage.rs` |
| Reduction rules | `src/open_reducer.rs` |
| Commit order and fault points | `OpenCommitter::commit`, `OpenFaultPoint` in `src/open_storage.rs` |
| Idempotency semantics | `src/open_storage.rs` (`open_v1_jobs`) and `Ack` in `src/lib.rs` |
| Cursors and slots | `CursorFile` / `SlotLedger` / `persist_cursor_and_slots` in `src/product_demo.rs` |
| Epoch alignment | `synchronize_runtime_epoch` in `src/product_demo.rs` |
| Product replay | `replay_session` in `src/product_demo.rs` |
| Legacy replay | `src/runtime.rs`, `src/main.rs` |
