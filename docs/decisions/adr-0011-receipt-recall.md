# ADR-0011: Retrieve old testimony from the actor's own observations

Status: proposed for ordinary NPCs in #132. This addresses the displacement
in [ADR-0005](adr-0005-offline-alternatives.md), not the quality of recall
in play. No migration, new authority, model call or research protocol.

## Selection

Use the same policy before the decision and again at the interpretation's
own head. The post-action view must reflect a transfer, not copy a stale
claim of possession. Join receipts to their observer, event and local or
inherited branch **before** ranking. Derive observations from the same
roster-checked projection. Do not rank by global event distance.

Keep the [mandatory evidence](adr-0004-product-consequences.md) and up to
eight distinct recent statements. In the remaining space prefer the latest
own action and its handoff context, then up to four linked testimony
receipts before ordinary recency. Return selected rows in chronological
order. The unchanged limits are 16 receipts and 128 KiB on the final wire
before reservation. The player, public comparison API and matched and
player-silent controls keep their previous selector.

- An open question can carry a focused set of at most four citations. Use
  the intersection of the actor's own interpretation, its host manifest
  and authorized messages. Question text cannot create evidence.
- When a present speaker returns after at least eight other messages,
  consider their previous two statements by stable identity, not name.
- For up to two recent deliveries still held or just passed on, consider
  messages within two local observations on either side. Adjacency is a
  cue, **not** proof of sender, shared intent, correction or obligation.

None of these cues turns an episode into general knowledge, a feeling,
a changed relationship, a plan or a permanent trait. A correction can
coexist with the original; the interpreter judges relevance. This can
miss distant revisions, lose intervening detail or return unrelated
neighbors. A miss in intact history is not intentional forgetting.

## Offline comparison

Run `cargo test --locked --offline --lib consequence_tests::recall -- --nocapture`.
A reviewed ferry origin has 34 messages for the recipient, including
24 distinct interruptions after the target encounter. Compare cold sibling
forks with the same idle outcome. Each request matches its captured ledger
bytes and each selected message joins to its scoped branch and event.

| Role | Plain hits / misses | Linked hits / misses | Complete bytes, both | Message bytes, plain / linked |
| --- | --- | --- | ---: | ---: |
| Decision | 0 / 4 | 4 / 0 | 44,395 | 4,712 / 4,708 |
| Interpretation | 0 / 4 | 4 / 0 | 42,043 | 4,376 / 4,372 |

Both retain position 4 and custody 13. The linked decision replaces
receipt suffixes 26–29 with 11, 12, 14 and 15 (rumor, promise, revision,
private admission). The interpretation replaces 27–30 and keeps action 40.
All these suffixes end in `-0`. Equal-length speech initially cost the
candidate 76 extra bytes per wire from two older origin references.
The paired input shortens only those two padding runs by 19 bytes each;
neither selector sees different input. Equality is a control, not a
general size guarantee.

A temporary counter at `read_events` from advance to the first wire,
then to the second, counted 2 reads / 0 local rows and 4 reads / 4 local
rows respectively for both idle arms. The 39-event prefix is inherited
via the fork projection. This excludes projection reads, setup and replay;
it is not evidence of constant-time history access.

On a third sibling, the same scripted policy as the plain arm returns the
key instead of idling. The player receives the transfer, not the private
admission. The changed interpretation costs 42,997 bytes and records lost
custody. Removing a statement, swapping its receipt or changing its speaker
fails the positive control. Replay adds no calls. Without a delivery,
a separate cold return retrieves two pairs through a cited question and
a returning speaker; a bystander sees neither the private pair nor the
question. The fixture does not infer a relationship change.

Real behavior, sustained mundane contact, mistaken recollection versus
concealment and personal returns remain open in #137 and #142. This does
not change the player opening or assess the live experience.
