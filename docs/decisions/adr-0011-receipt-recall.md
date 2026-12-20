# ADR-0011: Retrieve old testimony from the actor's own observations

Status: proposed for ordinary NPCs in #132 and player place recall in #136. This addresses the displacement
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
before reservation. The public comparison API, matched study and
player-silent controls keep their previous selector.

- An open question can carry a focused set of at most four citations. Use
  the intersection of the actor's own interpretation, its host manifest
  and authorized received messages first. A remaining slot may retain a
  cited statement from that same actor's existing eight-action view,
  matched to its exact event receipt. No older action becomes eligible.
  Neither a question nor a remembered offer creates an obligation.
- When a present speaker returns after at least eight other messages,
  consider their two most recent distinct statements before that return
  by stable identity, not name. Look for the newest such return in the
  actor's last eight received messages. A second greeting or interjection
  need not erase the cue before the actor responds. An eighth subsequent
  message expires it, even if the actor has not yet acted. Only one such
  encounter competes for space; a later return can displace an earlier one.
  Match exact channel and text, retaining the latest
  receipt of each pair. Repeating a revision need not displace the first
  account; a whisper and public speech remain distinct even with identical
  wording. This is a ranking cue only. All occurrences remain in history
  and other cues can still select a repetition.
- For up to two recent deliveries still held or just passed on, consider
  messages within two local observations on either side. Adjacency is a
  cue, **not** proof of sender, shared intent, correction or obligation.

None of these cues turns an episode into general knowledge, a feeling,
a changed relationship, a plan or a permanent trait. A correction can
coexist with the original; the interpreter judges relevance. This can
miss distant revisions, lose intervening detail or return unrelated
neighbors. A miss in intact history is not intentional forgetting.

## Ordinary player place cues

After leaving an admitted place, its creation receipt can age out of the
decision window. The player can still name the place, but a return proposal
then lacks the [required evidence](adr-0004-product-consequences.md).
For ordinary player input only, use a literal, case-sensitive occurrence of
the complete label to rank old observations. Check the full location claim
against its committed entity, observer and event in the current branch.
Inherited observations must pass the existing fork join first.

Keep mandatory evidence, recent distinct statements and the newest receipt
ahead of the extra matches. Promote the matching receipts together if they
fit. Otherwise retain ordinary recency, which can miss some or all namesakes.
The existing byte limit still applies. A substring can retrieve irrelevant
material; a paraphrase, changed spelling or alias can miss. The selector
does not decide which place was meant, assert a visit, create an exit or
authorize movement. A named location in a question or denial can surface
as evidence without changing anything in the world.

Exercise the scripted cold return with
`cargo test --locked --offline --features research-pilot,offline-admission --test product_open_semantics rediscover_only_witnessed_places`.
The control compares same-name locations after 18 intervening waits with
a fork made before either existed. The separate reviewed-world
`a_place_cue_only_changes_the_players_own_receipt_selection` test checks
that another observer's place with that name stays out of the player request.
These are retrieval and admission controls, not a departure playthrough.

An exact artifact label can also rank an eligible original observation when
the player returns to a task, after reserving the place matches above. The
same observer, event, full claim and bounded tie rules apply. No inventory,
ownership, access or use is inferred: a separately admitted proposal still
has to establish the result. This does not make a previously ineligible
inherited artifact receipt eligible on a fork. The offline
`a_cold_player_can_use_a_previously_witnessed_named_artifact` control uses one
of two witnessed gauges to align charts after a cold reopen; a same-name
object only seen by someone else and a branch from before discovery do not
provide evidence.

The ordinary terminal also renders that artifact's witnessed name when a
later observation refers to its exact identity as subject or target.
Searching observations can therefore find the use as well as the original
discovery. This presentation lookup is bounded by the displayed event's
sequence; it does not create a place cue, resolve an ambiguous input, or
change the receipts supplied to the model.

## Outgoing custody at a checkpoint

A child keeps the projection rather than its parent's event stream. The
recipient's delivery and the current holder do not tell the giver's story.
For ordinary decisions, make the giver's own original receipt eligible
for the same bounded historical selection as before the fork. The player's
opening, `/look` and `/evidence` can also show that past transfer.

Require the same observer, checkpoint event and exact canonical assertion.
Use a non-seed ownership fact from that event, not a delivery or a current
owner lookup. Exclude listeners from this join: spoken words could quote
even a matching assertion verbatim. Compare the original assertion with
its issued retirement bit, never expose a later private disposition. Keep
uncertain intra-event order marked and do not clear a response hold.
No historical receipt grants current custody or schedules another action.
The comparison selectors, reducer, save and replay formats are unchanged.

The offline `forked_givers` control compares unaffected custody, a handoff,
a report alone and a false report after a handoff, alongside an independent
transfer. It checks actual scoped requests and a further unwitnessed
disposition. This is a reader check for #131, not model or source fidelity.

## Pending speech at a checkpoint

An ordinary NPC can hear a reply at its next [opportunity](adr-0010-world-opportunities.md)
without being able to see what it just asked. A child has no local event
for that question. The speaker's receipt is not a listener's text claim.

Join the verified speaker receipt to that actor's last scheduled grant
in the immutable checkpoint and to one matching utterance in that event.
Use the grant's original time, not the reply time. Include the result and
receipt in ordinary selection under the existing eight-action and
16-receipt bounds. Do not choose between multiple utterances by hash order
or infer authorship from a quotation. Older events without the matching
grant are not reconstructed as actions. This is not a general reconstruction
of private memory, a new grant, or a rule about what counts as agreement.

In the offline `a_pending_speakers_question` control a scripted speaker
can pass a countersign at the inclusive cutoff on both sides of a fork.
The same policy keeps it after refusal, silence or a quoted question
without the matching grant. Only the recipient sees the delivery in the
garden; no answer or private conversation is broadcast. This tests the
decision input and resulting history, not the quality of an interpretation.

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

The offline `a_return_encounter` control gives Kit the key, then a
promise and revision well outside the handoff neighborhood. After 20
other messages, a scripted policy can act on both statements and a
separate admission after a greeting, a second line or seven interjections.
Without a greeting, or after eight interjections, Kit keeps the key.
Each sibling reopens cold. Neither selection nor possession obliges an
actor to act; that choice belongs to the scripted control alone.

Real behavior, sustained mundane contact, mistaken recollection versus
concealment and personal returns remain open in #137 and #142. This does
not change the player opening or assess the live experience.

A just-received utterance can also cue an existing resident’s own old
observation of a named place. Previously prioritized encounters and named
tools take precedence within the same sixteen receipts. The recalled
observation supplies the witnessed profile, not a route, new witness, or
requirement to speak. The cold-return control uses a scripted decision to
distinguish access to that evidence from natural recall or willingness.

A resident’s latest scoped observation can cue a quiet reunion when it is
their own accepted arrival and there is one current listener whose effective
position at that destination was established before the arrival. A silent
arrival by that listener afterward is not the same cue, even if the move
gave the resident no receipt. The cue can retain up to two distinct earlier
statements the resident heard from that listener. It yields to existing
encounter, interpretation and delivery priorities, expires at the next
scoped observation, and adds no relationship, route, obligation or receipt.
The ordinary actor still decides whether to say or do anything.
