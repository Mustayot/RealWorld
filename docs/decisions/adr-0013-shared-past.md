# ADR-0013: Introduce a shared past without taking a present choice

Status: proposed design for #135. **No adoption** of new admission,
authoring or observation rights. #141 owns implementation and play.
Keep [ordinary consequences](adr-0004-product-consequences.md),
[correction](adr-0005-offline-alternatives.md) and
[reviewed origins](adr-0007-source-interpretation.md) intact.

## Proposed decision

Allow either participant to contribute compatible, previously unspecified
pre-entry context, even a favorable childhood promise. Do not require a
second witness. Treat an indistinguishable account as testimony, not truth.
Ask only when distinct plausible readings would materially change **the
player's own commitment now**. Leave incidental uncertainty open.

1. Interpret the original input in its authorized context. The LLM separates
   what is attempted, what was actually said to whom, and what shared detail
   is proposed. A quote, guess, bluff or confident claim alone establishes
   no past. No required syntax, phrase matcher or memory action. Keep
   separable context from a mixed demand without granting the demand.
2. Ask from player-visible material only: “Are you offering to take the
   shift now?” Keep both original and reply bound to the same draft and
   head. Cancellation commits nothing. A stale answer cannot authorize
   another attempt. Never ask the player to settle another mind.
3. Privately compare the narrow detail with the reviewed origin and
   committed prefix. Check grounded participants, time bounds, authority
   and exact exclusions. Compatibility is necessary, not evidence of
   meaning. Do not invent a date to evade an overlap. Absent sufficient
   adjudication scope, leave the detail unresolved. Never elevate a
   listener's receipt to corroboration. Do not circulate hidden facts to
   the speaker, an actor prompt or the presentation layer.
4. If approved, extend #138's common proposal **prospectively** with
   host-bound provenance and scope. Append now under the existing fenced
   transaction: original reference, issuer, current head and time, earlier
   interval, participants, narrow assertion and its authorized sources.
   No backdating, changes to prior choices, new consent, title, rule or
   automatic compliance. Check coupled effects atomically. A distinct,
   independently authorized utterance can stand without promoting its
   contents. Preserve the old bytes. Correct by a new linked event only.
5. Keep eligibility to recall separate from hearing a report, remembering,
   believing and choosing. Bind a later authorized experience cue to the
   exact actor, event and inherited or local branch **before** retrieval.
   Let [personal interpretation](adr-0012-personal-continuity.md) and a
   later decision use that evidence. Ask neither the host nor the player
   to pick the response. Check actual ability through ordinary admission.

## Why a plain assertion is not enough

At `dd4446d`, [the reducer](../../src/open/reducer.rs#L515-L600) can
give the issuer a full non-speech claim, while a mere listener gets words.
It does not derive an experience cue for an earlier participant.
[Witness notices](../../src/product/session/semantic_display.rs#L9-L71)
can display a committed fact. [Unsettled outcomes](../../src/product/session/presentation.rs#L386-L414)
can render questions and some proposal reasons. Do not route private
adjudication through either surface. This is a prospective risk, not a
finding that current play discloses hidden history.

For identical visible inputs, show only authorized observations, not
acceptance flags, private reasons, source IDs or different prompts based
on hidden conflicts. Do not hide a technical failure as fictional denial.
A later legitimate observation may differ. Before integration test the
whole player surface, including status, timing cues, IDs and restart;
matching toy views below do not prove non-disclosure.

## Offline comparison

Run `python3 -B research/experiments/shared_past.py` from the root.
[Probe](../../research/experiments/shared_past.py) at `9fd485c`, Linux
x86-64, Python 3.12.16, no Rust features. Each row reuses the same 24
synthetic readings, including 10 desired additions. Count each question,
unsupported past and lost desired addition once per case. Interpretation,
protected scope and review labels are supplied separately. These are
counterfactual policy costs on those labels, not estimates of accuracy.

| Policy | Questions | Unsupported | Lost |
| --- | ---: | ---: | ---: |
| Promote everything | 0 | 14 | 0 |
| Promote nothing | 0 | 0 | 10 |
| Interpret automatically | 0 | 1 | 1 |
| Clarify a material commitment | 2 | 0 | 1 |

- One shift draft was clarified, one cancelled. Automatic interpretation
  recorded the latter's past despite the stipulated cancellation.
- “You promised me a seat.” has two identical inputs with opposite review
  labels. Testimony loses the genuine contribution; interpreting both as
  contributions instead accepts the lie. No compatible-state check resolves
  this pair. The suggested default favors not inventing a past.
- The childhood promise enters at sequence 2, time 20, effective in
  `[-9,-3]` relative to entry. A private exclusion covering that interval
  blocks it; touching only its end leaves it unresolved. All three initial
  role views match. After rain, a cue at 4 supports four alternative private
  responses at 5: offer, refuse, inability and mistaken recall. No cue in
  the quiet branch. A same-number sibling citation fails.
- In a fresh interpreter, all 13 synthetic histories reproduced their
  scoped views. Mira heard the bluff and its later correction, not the
  speaker's intent. The outsider learned nothing. An NPC's shared visit
  could supply the player a cue without forcing the player's belief.

The probe uses temporary prefix-linked records, scripted choices and
fixture scope, not a writer, actual save, provider, or naturalness trial.
It tests neither general contradiction detection nor semantic causation.

## Decision required before adoption

Should a single contextual contribution from either side be eligible,
without independent corroboration, for **only** compatible pre-entry
experience and later participant-scoped cues? Recommend yes, with the
testimony default above. Until explicitly decided, no new write or read
authority. #141 can compare draft interpretations offline. After approval
version the affected admission and projection paths, preserve old replay,
and check the real session, correction, cold forks and unscripted later
use. #142 and R1 remain unaffected.

## Reviewed coverage prerequisite

The later maintainer decision in #135 approves narrowly scoped eligibility,
not automatic promotion. In the offline authoring path a
`realworld.source-review/3` entry may explicitly index private coverage for
an earlier topic and participant pair. Each row names the topic, two sorted
logical actor IDs, an inclusive source-time interval ending before entry,
and a separate source-review passage. It is not a world statement. The
existing exact-source review token must cover both the passage and the
structured row. Ordinary previous versions still compile as before.

The resulting reviewed origin retains the row privately. Selection binds
the logical actor to the player address without changing the canonical
authored bytes; reopening revalidates the same pack digest. No new rule,
knowledge, event, receipt, or answer is published by this step. The cited
coverage is one prerequisite for adjudication, not a general contradiction
check. Material outside a covered cell remains unresolved; replaying older
origin data cannot manufacture coverage.
