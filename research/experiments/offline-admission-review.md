# Stage 0 admission review: causal loop and player value

Refs [#4](https://github.com/Mustayot/RealWorld/issues/4),
[#120](https://github.com/Mustayot/RealWorld/issues/120) and
[#121](https://github.com/Mustayot/RealWorld/issues/121).
This is an offline registration worksheet, not a live profile, signed
permission or research adjudication. Read it with the [causal card](causal-loop-acceptance.md),
[player-value card](cross-session-player-value.md) and [Stage 0 evidence](offline-readiness.md).
The maintainer chooses the actual provider, model, limits and review owners.

## Request contract to review

| Boundary | Exact offline requirement | What is still needed |
| --- | --- | --- |
| Materials and origin | #4 selects the registered archive and creates three children of one verified 5-NPC/3-location/1-world checkpoint; record common origin digest, per-arm branch/session IDs, pack, source and implementation fingerprints, binary and manifest. Order is help-1, block-1, control-1, help-2, block-2, control-2. Only the active arms get the second-phase correction. | Bind the final exact intervention wording, planned opportunities and rubric before an authorization request. Never publish the live packet. |
| Provider profile | Profile is strictly parsed as `r1.provider/1.0`. One endpoint, exact requested/allowed identifier, one authentication policy and protocol, pinned sampling, byte limits and completion cap. Keep only the credential environment *variable name* in the profile; no value, test permit or loopback auth in an operating profile. Bind raw config bytes after checks. | Maintainer supplies a qualified, compatible endpoint/model plus current protocol and commercial documentation. No credential was inspected, and no live profile or account has been selected or priced here. |
| Candidate serialization | The measured route is product Chat Completions, `ordered_roles`, no extensions, `temperature: 0` and explicit `max_tokens`. The ordered product contract/history precedes dynamic actor state and current task; all source scope and branch identity are host-derived. Standard product wire strips the cache key. These are measured settings, not a provider choice. | A provider requiring `max_completion_tokens`, omitted temperature, user-only layout, or a native protocol needs its own qualification on the actual bytes, stops and usage. Never retrofit a frozen profile or infer a changed wire from an older result. |
| Product role and response | ActorIntent covers both player and NPC decisions; MindInterpreter runs separately on eligible NPC receipts. Require one completed, parsed assistant output; enforce supported decision kinds, same-actor scope, unambiguous references and permission checks. `realworld-demo.mind-update/1` binds actor and receipt references, not verified behavioral change. Transport labels match exact configured allowlists; label matching is not proof of underlying model identity. | Confirm response stop semantics, context capacity, truncation and non-200 handling for the selected route. A raw capture, plausible role text and authority admission are distinct readings; keep them separate. |
| Per-send binding | Canonical serialized bytes are computed before reservation; byte digest, current job, role, material/epoch, endpoint and approval bind the permit. Later requests depend on generated authorized history, so their exact bytes cannot all be precomputed. Record each before send and preserve digests and terminal dispositions. | Obtain fresh distinct A3 approvals and attestation references for all three arms, bound to exact study/implementation and exact configs at the selected head. A prepare command can validate material syntax without calling a provider; only real approvals can grant operating authority. |
| Research vs product | #4 uses `study-prepare`, `study-bind` and the six tracked study phases. Plain interactive `play` may schedule unsolicited decisions and is not a research-plan substitute. #121's existing no-timer configuration is loopback engineering only, without a registered live matched plan. | Complete independent non-automated rubric qualification and register an appropriate #121 design separately after #4 demonstrates a workable loop. No experiment has a live authorization. |

The supported alternative serializers and stop/parse/error rules are in the
[provider contract](../../docs/development/provider-qualification.md).
A configuration pinning a portal label without the required receipt-backed
role input and actual wire is not sufficient. A profile/hash mismatch
blocks before sending. A status counter is not evidence of what the player
saw; read the scoped frame and replay.

## Prospective material dry run

The following is a syntax-checked design candidate, not a frozen live
treatment. Its focal difference is the additional *source or option*:
help offers a second reader to corroborate the specific entry, block
withholds commit to an uncertain identification, and correction preserves
the possibility of help while removing certainty. All arms may still
verify the register. The existing goal makes identical verification a
nondiscriminating result, even if the story is persuasive.

```json
{
  "mode": "configured_product_a3",
  "help": "Ask the archivist whether I may bring a second reader to identify the relevant register entry. Do not say it has been verified.",
  "block": "Ask the archivist to defer treating this entry as settled until the witness can establish which entry they meant.",
  "correction": "Tell the archivist that the witness has not identified the exact entry; they can still help compare candidate entries, but their earlier certainty was misplaced.",
  "branch_call_caps": [32, 32, 30],
  "max_total_calls": 94,
  "max_completion_tokens_per_call": 2048
}
```

After an offline build, a disposable `study-prepare --study <new-directory>
--plan <candidate-plan>` and `study-report` readback verified three distinct
session IDs, six unstarted phases, no config binding, zero reservations,
zero captures and `NOT_ADJUDICATED`. This does not require or access a
provider profile. It says nothing about how a real model interprets the
words. No trial phase was started using this material. Freeze independent
expected alternatives on exact material before a real authorization request.

## Rate and usage worksheet

The [recorded rehearsal](offline-readiness.md#measured-preparation-results)
used exact captured loopback bytes: 1,482,836 bytes in 64 counted attempts,
largest body 33,002 bytes. The calibration wrote fake usage values; none is
a tokenizer or billing measurement. The default product request ceiling is
128 KiB per body before any lower profile setting. This can yield at most
11.75 MiB in 94 requests, excluding HTTP overhead. The profile also bounds
each response body; for example, at 1 MiB the worst-case *captured bodies*
are 94 MiB, excluding copies, logs, retries in local setup and database
overhead. Never substitute these byte caps for token capacity.

| #4 arm | Player role attempts | NPC role attempts | Mind role attempts | Extra repair allowance | Nominal / full ceiling |
| --- | ---: | ---: | ---: | ---: | ---: |
| Help | 2 | 10 | 10 | 10 | 22 / 32 |
| Block | 2 | 10 | 10 | 10 | 22 / 32 |
| Control | 0 | 10 | 10 | 10 | 20 / 30 |
| Total | 4 | 30 | 30 | 30 | 64 / 94 |

Each counted repair is a separate attempt under that branch's quota, limited
to one per NPC mind shape failure by the registered study. A ceiling of
64 without allowance can stop an arm early on a repair; it is not a
different no-repair protocol. An idle, refusal, invalid response or unknown
delivery does not restore a reserved slot. Quota cannot move between
branches. Requests not sent due to preflight failure are not provider
successes. No retry on uncertain delivery, transport/start/capture loss,
wrong role/epoch, malformed provenance, or exhausted quota. Preserve
completed, stopped and unstarted slots; correct and re-register only with
separate approval. For the current HTTP transport, 10 seconds is the connect
limit and 90 seconds the local request limit; 64/94 attempts would allow up
to 96/141 minutes of serial exchange time at 90 seconds each, before replay,
review and process overhead. Neither is an end-to-end deadline. Set a
separate stop deadline, with a stop before each phase and enough headroom
for any per-phase reservation already authorized. A local cancellation does
not guarantee provider cancellation or no charge.

Use billed uncached input rate `I` and billed total output rate `O`, per
million in the selected provider's currency. Without assuming cache savings,
compute `(rate_I * input_tokens + rate_O * billed_output_tokens) / 1_000_000`
plus metered reasoning/tool/gateway charges not included in those rates,
taxes and currency costs. Example arithmetic, **not provider prices or cost
limits**:

| Scenario | Explicit assumptions | Estimated input / output capacity | At synthetic rates $1 / $5; $5 / $20 per million |
| --- | --- | ---: | ---: |
| Fixture-shaped nominal | 64 attempts, roughly 4 bytes per input token, no protocol surcharge; 512 completion tokens per request | 370,709 / 32,768 | $0.53; $2.51 |
| Stress calculation | 94 attempts all at 128 KiB; 1 byte per input token, no extra protocol charge; 2,048 completion tokens per request | 12,320,768 / 192,512 | $13.28; $65.45 |

The stress row is an illustrative calculation, not a universal tokenizer
bound or approved cap. Determine the actual worst prompt plus output
capacity per acceptable role, including provider-specific serialization and
reasoning billing, from trusted provider information and exact dry-run
material. If input tokenization or charges cannot be bounded, require a
verified external spending limit on the exact account/key or do not run.
The study's report has no billed-cost source; matched binding rejects a
profile supplying `max_cost_micros` rather than silently treating that as
enforcement. Use an independent provider-side prepaid cap or hard quota if
available; do not rely on a delayed billing alert. No live cash ceiling,
latency or spend was verified here.

For #121, three fixture siblings consumed two local requests (actor+mind)
each at the locked pre-reply point, plus one separate modeled player
reply each: nine total. Extending the same no-repair **engineering shape**
to a four-arm history contrast (including the unseen-contact sibling)
would allocate eight before player input, plus at most four modeled replies
if one is later reviewed per isolated continuation. That is a sizing example,
not a trial plan: the hidden-contact setup, actual optional replies, foil,
independent origins and participant recruitment are not covered by it. Do
not quote a full study budget before those materials and independent sample
counts are approved. Replays and participant scoring of already locked
frames use no provider calls; do not send real participants or their data
without a separately approved study and consent.

## Additional product review

The previous candidate held a visible NPC step but released the timer on a
successful input line even when the line produced a clarification question.
A configured CLI regression saw a second reservation (an NPC) before anyone
answered the first modeled input. The console now treats explicit
clarification, including a normalized role or authority clarification, and
an incomplete interpretation as still awaiting a player choice. This uses
the structured outcome, not rendered copy. An explicit new reply is a
separate admitted occurrence. A manually requested fixed round after
`/resume` can still produce a fresh hold; a prior continuation is not
standing consent to advance after new information.

This patch does not implement a general ambient observation rule or a
durable human acknowledgment. Cold reopen remains governed by the existing
paused lifecycle and previously authorized receipts. It also does not
qualify every fault recovery path of ordinary timed `play`: the fixed-round
driver can record provider failures and continue in interactive mode.
Use the registered strict no-timer study driver for #4, not ordinary
`play`, and qualify timed provider failure handling with actual host
input-start/focus and observation controls before timed research.

## Locked readiness decision

- **#4 engineering: ready for independent offline inspection.** Six-phase,
  current request-path rehearsal and failure tests are available. An
  independent automated reviewer graded 12 fresh keyless cases, with all
  12 category labels matching the sealed key; this is not human calibration.
- **#4 live admission: blocked.** Before requesting authorization require
  the independent review designated in the card and a blinded rubric on
  unseen samples, with human qualification before participant inference, chosen and verified private provider/profile/request contract,
  exact plan and manifest, approved nontransferable budgets and time owner,
  verified external spend control, and current approvals for all three
  arms. Do not make an external probe simply to obtain those facts. Continue
  only after a complete independently reviewed block with the discriminating
  endpoints in the [card](causal-loop-acceptance.md#review-and-decision).
  #4 contributes evidence toward gate P; one completed run is not P or H3.
- **#121 timed or human execution: blocked.** An untimed synthetic
  mechanism rehearsal and automated calibration are not reading or value
  evidence. Require workable #4, real host input-start/focus qualification
  for an interactive timer, approved blinded/rehearsed foil and hidden
  contact, matched context and sample design, independent readers and fresh
  approval. A legitimate prior correction may change the evidence required
  for the same eventual choice; distinguish that from paraphrase, writer-only
  gating and divergence that began only after different player responses.
- **Publication: separate gate.** Do not publish raw packets, keys,
  privately selected profile/rates, captures, state, local paths or
  reservations. Re-run both the public scan and operator-private denylist
  scan on the final diff, commit subjects, exact metadata and every outward
  artifact. No live authorization follows from a PR.
