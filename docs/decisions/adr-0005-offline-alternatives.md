# ADR-0005: What the offline comparisons justify

Status: proposed. These engineering probes do not adopt a scheduler,
change a save format, authorize a new study, or add editing rights.
See [the product contract](adr-0004-product-consequences.md). Exercise
the vertical controls with:

```sh
cargo test --locked --offline --lib consequence_tests -- --nocapture
cargo test --locked --offline --lib product_world::
cargo test --locked --offline --test open_semantics_preflight
python3 scripts/probe_product_store.py
```

## Selection and consequences (#111, #118)

On Linux, a disposable instrumentation build counted full event reads
between round start and the first actor wire, then through its mind
wire. Start an archive session, send four or 36 copies of the same
short player message, pause, quit, resume, wait, pause and replay.
The counts include validation reads. The indexed join still pays for
reading rows; it removes repeated linear searches, not all history I/O.

| Copies | Revision | Actor reads / rows / views | Actor bytes | Mind reads / rows / bytes |
| ---: | --- | --- | ---: | --- |
| 4 | e69490f | 7 / 77 / 6 | 29,802 | 5 / 60 / 24,770 |
| 4 | 09dd780 | 2 / 22 / 1 | 29,802 | 5 / 60 / 24,770 |
| 36 | e69490f | 7 / 301 / 6 | 74,284 | INVALID_REFERENCE before mind |
| 36 | 09dd780 | 2 / 86 / 1 | 45,116 | 5 / 220 / 40,702 |

Those costs precede the explicit selection manifest. The separate
`bounded_decision_reopens` control holds the serialized message budget
at 5,821 bytes for either selector, including references. Recency loses
both a planted promise and correction; diversity before recency retains
both plus attributed hearsay. The manifest selects receipt suffixes
3-0 (location), 10-0 through 12-0 and 32-0 through 43-0 on both opens.
The full requests measured 46,453 actor and 42,040 mind bytes. Keep the
bounded selector for this improvement. This is not a general classifier:
eight newer distinct classes can still displace an obligation.

`choice_survives_silence` forks a common archive head. Give the note,
make a neutral statement, or merely say it was given. After ten matched
clock messages and a cold pause/resume, a single decision has no player
input. Only the held-item receipt permits the controlled return. The
player gets a response opportunity there; both alternatives stop quiet.
The prior recipient no longer holds the item. A separate sibling checks
the positive owner and negative bystander for a real fixture-private
source. The checker joins the input occurrence, accepted facts, receipt
address, actual actor/mind bytes in the ledger, player frame and both
cold histories without reserving calls. Removing or swapping the receipt,
leaking private material, changing branch or duplicating the effect
must fail. So must an actual idle-only run despite valid replay.
No live or behavioral conclusion follows.

## Scheduling (#114)

Keep fixed rounds. A test-only queue keys readiness by due time and
stable actor ID, coalescing two receipt notifications with a timer and
a later independent obligation. Reconstruct the unserved suffix from
the immutable offsets, authorized messages and consumed slots after
input interruption and a second unclean session drop. Never infer a
wake from another actor's private state. Reuse the research scheduler's
due-time and stable-frontier concepts, not its study identities.

Predeclared: independent 30-second waits should overlap; causally
dependent waits should add. Suppression, starting before eligibility
or delay over two other decisions (60 seconds) counts as a miss.

| Policy / input order | Misses | Observation to opportunity | Elapsed | Idle decisions / role calls / request bytes |
| --- | ---: | ---: | ---: | --- |
| Roster / forward | 0 | 0 s | 90 s | 3 / 6 / 137,054 |
| Roster / reverse | 1 | 60 s | 90 s | 3 / 6 / 137,054 |
| Due / either | 0 | 0 s | 90 s | 3 / 6 / 137,054 |

Opposed transfers serialize: only the first owner-valid action succeeds.
Both queue orders still charge 60 seconds for two independent waits, not
30. Decide first whether a wait blocks its actor or advances the whole
world. A future actor-local clock needs versioned event times, conflict
precedence and replay of pending deadlines. This three-actor probe does
not prove general starvation freedom or cost improvement. No catch-up.

## Reviewed source (#115)

Keep the registered loader. The test-only strict decoder lowers reviewed
data to the existing pack representation and resolves logical labels
against committed IDs, not the vocabulary. It checks origin identity
and effective time, unique references, ambiguous aliases and literal
private leakage. An unknown tide mark, contradictory reports and a
porter-only rumor are data, not action branches. Archive pack, seed
events and all actor/player views compare equal. The quay resumes an
exact seed prefix and supports independently replayed move/stay children.
Changing the initial placement changes the origin, not the future.

The existing research pack requires five NPCs and three locations;
the product resolver also requires a registered static definition.
The compiler uses process-lifetime test storage. A versioned, owned
format with reviewed source hashes, per-save resolver and scope checks
would be warranted before supporting external content. Do not use this
test decoder as an importer, migrate old saves, or infer semantic privacy
from a literal leak check.

## Transaction domain (#116)

Keep the split format. The disposable SQLite analogue uses independent
world and host files with a coordination row, or co-located tables. Commit
reservation and start separately, perform synthetic work with no open
transaction, then capture. Kill a child process at each boundary and
read twice. This compares states, not production throughput.

| Last boundary | Split | Co-located |
| --- | --- | --- |
| Reservation / start / capture | Reserved / delivery unknown / captured | Same |
| World before private record | World ahead | Captured, uncommitted world rolled back |
| Private record / pause | Settled / stale cursor | Same |
| Checkpoint / fork copy / publish | Checkpoint, child visible only after publish | Same |

Seven versus six distinct parent states. Both use six cold table reads;
two readers versus one. WAL lengths at checkpoint were 37,144 versus
37,112 bytes, not physical write totals. Stale epochs, duplicate attempts,
wrong checkpoint heads and tampered private records fail. Host loss stops
joint verification in both; only split storage still permits an independent
world read. That lost isolation outweighs removing one state. Production
coverage remains the cross-store and lifecycle suites.

Open events and branch anchors own causal history. Host records, tickets,
calls, private cognition, session identity, fences, slots and control
intents are not disposable. Treat projections, cursors and reports as
derivable only from checked authority. Preserve scoped wire evidence and
transcripts for audit, not as authority. Never bundle credentials or
reuse live permissions. A portable checkpoint would require a quiescent
fenced pair, closed SQLite snapshots including all committed WAL data,
matching heads, pack, lineage, resource closure and independent verification
before activation. Stage a new copy, retain the original and discard the
stage on failure; never run both writers. No converter or activation path
is supplied. [L-13 through L-15](../limitations/known-limitations.md#l-13-no-evidence-for-wp5-active-initiation-entry-point)
still preclude treating this as managed product transfer.

## Presentation and editing (#117)

Prefer reconstruction from authorized observations. A cursor keyed by
branch, receipt and event digest can suppress repeats after composition;
the no-ack control crashes before storing it, reconstructs the same notice
and verifies that a sibling cannot consume it. Repeating a notice is safer
than losing one. Neither a cursor nor a rendered frame proves a human saw
or agreed to the content. No new durable cursor is enabled.

| Case | Principal and scope | Confirmation and audit | Audience |
| --- | --- | --- | --- |
| Uncommitted ambiguous input | Player, own draft | Clarify or cancel; no fact until admission | Player only |
| Wording or local display preference | Viewer, own presentation | Local choice; no causal event | Same viewer |
| Committed but unseen | Viewer, same branch | Reconstruct by receipt; no rollback on missing acknowledgement | Original witnesses |
| New correction | Authorized actor, current head | Explicit new proposal, retire by original ID and append; preserve both records | Only newly entitled observers |
| Paused state override | No additional operator or author right | Refuse; a future grant would need explicit scope, confirmation, provenance and audited intervention | None today |
| Alter earlier history | Authorized host, chosen checkpoint | Explicit fork with origin and separate branch; parent unchanged | Child's authorized observers only |

The semantic preflight follows uncertainty to clarification, positive
commit, display, linked correction and reread. The product control adds
a previously informed actor, an unbriefed actor, an invented consent claim,
interruption and alternative history. Stale captured input must fail rather
than rejudge automatically. An author cannot rewrite what another actor
already learned. Any new editing authority needs a separate decision.
