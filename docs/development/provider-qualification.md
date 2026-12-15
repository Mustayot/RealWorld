# Provider qualification: offline review and A3 handoff

Current disposition: Issue #3 is closed for its engineering scope; the
bounded A3 product results below do not establish general live reliability,
upstream model identity, comparable multi-round cache rates or research
qualification. L-12 is partial: engineering accounting is reconciled, but
historical prompt-causality attribution remains unresolved. Historical C1
request reconstruction is a distinct compatibility stop. Track these and
future authorization-dependent work in the [debt inventory](../limitations/debt-inventory.md#provider-operations-and-quality).

Refs [Issue #3](https://github.com/Mustayot/RealWorld/issues/3). This is an
engineering procedure, not an approval, release verdict, or completed live
qualification. R1 remains CONDITIONAL / NOT_READY. Issues #4–#6 are excluded.

## Baseline and evidence

Reviewed integrated main `e3cdbe0f5e23e6fae52500fde7242565718eedfe` (including PR #65).
[PR #9](https://github.com/Mustayot/RealWorld/pull/9) integrated four product
protocols and passed its full quality matrix at its integrated head in
[run 47265448627](https://github.com/Mustayot/RealWorld/actions/runs/47265448627).
The selected main has a successful
[quality run 48211618795](https://github.com/Mustayot/RealWorld/actions/runs/48211618795).
The follow-up starts at PR #66 head
`1ace67884b72e12119a29699884163a23b7fceba`, with the above main as its
ancestor. Record checks against the follow-up source separately. Earlier
quality runs remain evidence for their own commits.

## Contract and ownership

- `src/product/wire.rs`: ordered model-context/2 contract, stable role rules,
  history header and immutable authorized history, then dynamic state and
  current task. Default uses system messages for contract/history, followed
  by two user messages. Profile-approved user-only compatibility retains
  order and content. Native adapters convert the ordered product surface
  before hashing; do not serialize after a permit is issued.
- `src/model/permit.rs`: exact bytes, profile digest, endpoint, selected
  model, role, material, job, request digest and trusted expiry. The profile
  selects one protocol and authentication method. Request and response byte
  limits, calls and completion budget must be set by the maintainer. No
  credentials in profile JSON. New qualification must include an explicit
  completion cap in the actual serialized request. Historical Chat
  Completions request constructors can omit max_tokens; that compatibility
  is not evidence of a bounded live call and must not be used for new A3
  qualification. Explicit Chat Completions caps are validated against the
  lower of the approval and profile limits, alongside the protocol ceiling.
- `src/model/http.rs`: inference goes through the same permit-bound
  transport with redirects, proxies and retries disabled. The live exchange
  uses bounded connection (10 seconds) and request (90 seconds) timeouts.
  Cancellation before start suppresses the POST. In flight it drops the
  request or body read and shuts down local I/O before returning. It cannot
  revoke a request the endpoint already received, and remote processing,
  delivery or charges may remain unknown. The slot stays consumed. A
  complete HTTP capture is persisted before interpretation. Cancellation
  after capture cannot turn it into accepted output. Incomplete or oversized
  bodies never become complete captures.
- `src/product/session/mod.rs`: product approval/session binding and durable
  call slots. Product success requires semantic validation and authority
  commit in addition to a valid HTTP response. Product automatic ticks are
  real operations in live mode; do not leave an authorized session idle.
- `src/model/live_admission.rs` and `src/model/admission_ledger.rs`: research
  admission freezes exact slot identity and checks the pending host envelope,
  source scope, current world/head and epoch before reservation. Keep existing
  research Chat Completions contracts; native product adapters do not migrate
  historical research wire. Uncertain sends and failed admissions are terminal
  for that slot. A world commit is evidenced by authority readback, not HTTP.

See the [provider mechanism](../mechanisms/provider-admission.md) for native
protocol details. Required dispositions are one completed assistant text
output (Chat Completions stop, Responses completed, Anthropic end_turn,
Gemini STOP); reject non-completion, missing/blank content, malformed or
duplicate keys, ambiguous candidates, tool calls and refusals. HTTP status
200 does not imply a valid response or role output. Non-200 retryable
classification does not authorize a retry. Unknown or malformed accounting
must not be interpreted as zero; usage is provider-reported. Report the actual
requested and returned labels and raw diagnostics. EXACT is a label match,
not verified upstream identity; LABEL_VARIANT_UNVERIFIED stays unverified.
A historical explicit alias exception is not a new approval.

## Historical discrepancy disposition

L-11 retains its ordered-reader regressions. L-05 remains a documented
historical stop and L-06 remains open.

The archived C1R3 and C1R4 packages contain SQLite members whose SHA-256
matches E0062 and E0063. Both pass SQLite integrity checks. Their HELP01
request and response hashes match the exact frozen requests and raw captures.
E0129, E0130 and E0222 also match the indexed hashes.

| Batch | Reserved / transport started / captured | Result |
| --- | --- | --- |
| 004 | 1 / 1 / 1 | HELP01 HTTP 200, `length`, empty assistant text. Reported completion and reasoning both 512. |
| 005 | 1 / 1 / 1 | HELP01 HTTP 200, `length`, 21 bytes of incomplete assistant text. Reported completion 8192 and reasoning 8185. |

Both batches stopped with HELP01 `HTTP_RESPONSE_REJECTED`,
`INVALID_PROVIDER_RESPONSE`, no accepted role result and no model-derived
world commit. BLOCK01 and CONTROL01 remained frozen and unstarted. Read
`actual_post_count` as the host's transport-start count rather than
independently verified server delivery. Keep transport start, completed
capture, valid role result and authority commit as separate observations.

The C1R3 `response_digest` / `response_bytes` pair mixed byte domains on
its success path (E0129). For this rejected 004 row, both identify the raw
3161-byte capture. C1R4 and the current three-branch ledger separate raw and
assistant-content hashes and lengths. In the rejected 005 row the raw length
is 38287 and the accepted content fields are NULL. The raw envelope still
contains the incomplete text, which explains the forensic 21-byte
observation. A receipt or exploratory record does not establish semantic
acceptance. The legacy lock-study summary now follows the persisted
research-call disposition when role validation rejects otherwise readable
transport content. It no longer reports that outcome as valid role output.
The transport ledger still records the observed receipt. The frozen
capture files and their recorded schemas remain intact.

The G3 requests contain `legal_alternatives` as input and no
`actor_intent_action` field. Neither G3 failed output reaches role JSON
validation, so these captures do not attribute the stop to input-field
copying. The four hash-verified C5S requests (E0075, E0081, E0084, E0087)
and their matching assistant outputs lack that key as well. The older G1
canary rejected a legacy top-level action object with INVALID_SCHEMA. Its
request-shape audit and current conformance regression distinguish the
input-only actor affordance from the output schema. Keep strict role
parsing and authorized context. A causal claim about older action-template
effects still requires a matched, separately approved comparison. Both G3
labels remain unverified upstream.

The historical C1 reconstruction mismatch described in the
[operator runbook](operator-runbook.md) remains a compatibility stop.

## Issue #3 engineering closure assessment

| Acceptance criterion | Disposition |
| --- | --- |
| Inspect current wire and send paths | Product ordering and the L-11 reader fixes have regression coverage. Product calls use the session and permit boundary. Research calls also require a frozen admission and authority binding. |
| Specify the provider contract | The contract above defines wire order, dispositions, exact label policy, unknown usage, limits and cancellation. A stopped local exchange can leave upstream delivery unknown. |
| Reconcile ledger and protocol evidence | L-12 is reconciled for accounting. The preserved 004 and 005 captures show one started exchange and one complete capture each, with zero accepted role results and zero model-derived commits. The original C1R3 byte-domain ambiguity is recorded. The exact capture pairs leave historical prompt causality unresolved. Validate the current output schema and keep the input-only affordance separate. |
| Verify offline and bound A3 | The product and research offline gates below capture the allowed roles, stopped cases and reservation state. The bounded A3 procedure requires a private profile, explicit approval and a new slot. A research send additionally requires its applicable campaign registration. |
| Record live evidence and limits | A3-P1 rejected prose. A3-P2 and A3-P3 each executed one archive event and replayed with zero sends. The matching warm prefix qualifies that cache case. General reliability, upstream identity and a comparable multi-round cache rate remain unverified. Research live execution remains NOT_RUN. |

Frozen capture files, approval material and their recorded schemas stay
with the original research evidence. R1 remains CONDITIONAL / NOT_READY.

## Offline preflight

From a clean checkout at the candidate commit, with no provider credential
required and no real endpoints contacted:

```sh
git rev-parse HEAD
git status --short
cargo fmt --check
cargo test --locked --lib default_chat_parameters_enforce_explicit_approved_budget
cargo test --locked --features live-model --test product_configured_provider
cargo test --locked --features live-model --test research_live_provider
cargo test --locked --features research-pilot,offline-admission --test admission_live_entry_preflight
cargo test --locked --features research-pilot,offline-admission --test admission_transport_faults
cargo test --locked --features research-pilot,offline-admission --test admission_reopen_recovery
cargo run --locked --bin research-experiment -- provider-conformance --output ./qualification-offline
cargo check --locked --all-targets --features research-pilot,offline-admission
cargo test --locked
cargo test --locked --features research-pilot,offline-admission
pwsh -File scripts/gen_source_lineage.ps1 -Check
```

Use a fresh output directory outside tracked files (replace the example path
as needed). Do not run ignored cases as a group or enable all features.
The conformance command creates only its own fake loopback server and synthetic
test material. It is not a real-model authorization.

| Case | Existing verification surface | Candidate requirement |
| --- | --- | --- |
| Valid native and Chat responses | product_configured_provider | Preserve exact profile and wire binding |
| Empty, truncated, malformed, duplicate keys | HTTP decoder unit tests, research_live_provider | Reject without semantic result |
| Model mismatch and unverified alias | HTTP label tests, research pilot tests | Reject unknown labels; preserve quarantine diagnostics |
| Missing, expired, changed approval or request | permit tests, admission_live_entry_preflight | No unauthorized send |
| Ambiguous delivery and crash/reopen | research_live_provider, admission_transport_faults, admission_reopen_recovery | No duplicate send or false world commit |
| Explicit legacy completion cap | new default_chat_parameters test | Equal bound accepted, excess rejected |
| L-12 originals and current ledger | archived SQLite, capture and classification hashes, scoped three-branch tests | Preserve raw/content and attempt/result/commit distinctions |

Record command, commit, toolchain, exit status, test counts, output hashes
and skipped/ignored reasons. Existing evidence is reused for provenance;
candidate tests remain required.

## Private profile configuration

Keep the actual endpoint, requested model, response labels, and credential
environment binding in an operator-owned profile outside the repository.
Chat Completions profiles can explicitly enable `product_chat_extensions`
to retain the prompt cache key and send the disabled-thinking option. The
`product_user_messages` capability with the `user_messages` layout
preserves message content and ordering, and scopes the cache key to that
layout.

For a Chat Completions gateway accepting JSON object mode, an operator can
opt in to `product_actor_json_object` on a fresh product profile. This adds
exactly `"response_format":{"type":"json_object"}` to ActorIntent requests,
before hashing and admission. It does not affect MindInterpreter requests.
The generic `json` capability alone does not enable this mode. An accepted
parameter does not prove that the gateway enforces it. Keep the complete
response checks and never retry a malformed decision automatically.

A different response label requires explicit approval. For a loopback Chat
Completions product profile, set `product_response_label_alias` and include
exactly the requested label and the approved returned label in
`allowed_model_ids`. Set the same returned label in the private session
configuration. The profile digest binds the allowlist to approval.
An alternate label remains unverified upstream.

Existing histories remain replayable. A change to a live profile requires
fresh admission and a new session. Keep older approvals, profiles and the
historical byte-exact research packages in the private archive. Rewritten
product unit fixtures use synthetic labels. Archived research records retain their original inputs and digests. Research
sends still require campaign-specific admission.

Before publication, review both sides and the context of the proposed diff,
commit and tag messages, paths, PR metadata, and generated evidence. Use
the repository's secret scanning tools and any configured operator-private
checks. Publish scope, dispositions and measurements in place of
raw captures, approval packets, endpoint or model identifiers.

## Research response-label configuration

For a fresh research profile, the optional `research_response_label_alias`
capability selects one exact alternate returned label for loopback Chat
Completions. Include the requested and returned labels in the private
profile's allowlist and bind the profile digest in the approval. The
research route must also select that policy. An explicit alias provided by
a caller must match the approved profile. Product and research alias
capabilities are separate. An alternate label remains unverified upstream.

The frozen capture campaigns keep their earlier approved pairs in their
archive-specific gate. Their request material, profiles and ledger digests
stay intact. The ordinary research constructor uses exact matching unless
its private approved profile explicitly enables the research label policy.
Fresh research admission and current private configuration are required to
qualify a different model or profile. The retired research-pilot CLI still
contains campaign-specific catalog selection and endpoint pins. Those pins
describe the archived admission path. Any future use requires fresh
admission and an operator-supplied private profile. Offline pilot tests
bind synthetic labels to their own approved profiles.

## Publication check

Prepare the proposed PR title and body in a local text file. Always run the
public scan against the publication base, proposed metadata and each file
selected for publication.

```sh
python scripts/check_publication.py --base <main-sha> --publication <pr-text>
```

If an operator-private denylist is configured, add `--private-denylist
<private-file>`; keep the file outside the checkout, with one literal per
line for operational identifiers and raw evidence references. Check any
configured private inputs and report their actual results. If none are
configured, report `NOT_CONFIGURED`; no waiver is required. A configured
but unavailable input or a detected match is not `NOT_CONFIGURED` and
must not be reported as a pass. This policy supersedes earlier blanket
private-denylist requirements for new publication; historical results
remain unchanged.

The checker reads affected paths and complete postimages for outgoing
commits, staged changes and the working tree. It checks commit messages,
untracked publication candidates and each supplied file. For a tracked
repository inventory, run `python scripts/check_publication.py --audit-tree
HEAD` and append any configured private inputs. Use `--private-env <name>`
to check a local credential in memory. Keep the denylist and configuration
outside the checkout.

Review full-postimage and full-tree findings privately. Compare historical
findings with the pinned base and preserve verified frozen records. Resolve
new exposure or credential matches before submitting. Extract archive
members or review them privately before publication. Keep raw findings out
of PR descriptions and CI artifacts.

## Local A3 qualification procedure

1. Select exactly one endpoint, protocol, model and authentication policy.
   Use a dedicated fresh profile JSON matching ProviderProfile, with
   allowed_model_ids, requested_model, capabilities, sampling, limits,
   credential_env_name and pricing_snapshot_ref as applicable. Use no
   test_permit_nonce or synthetic approvals. Confirm context capacity and
   bounded explicit output cap with the gateway. The maintainer must select
   numeric input/request/response, completion, call, elapsed-time and cost
   limits; the proposal is at most one call per approved role, not a granted
   quota. If usage or pricing is unavailable, require a separately agreed
   conservative external spending cap; max_cost_micros alone is not proof
   of enforced cost accounting.
2. Build and inspect without a live send:
   `cargo build --locked --features live-model --bin realworld_demo`;
   `cargo run --locked --bin realworld_demo -- profile-digest --profile <profile.json>`.
   Choose a fresh session path and exact world:
   `cargo run --locked --bin realworld_demo -- init --session <session> --world <world-id>`.
   Record session ID and pack_digest from world.json; pin source/binary,
   exact role materials and command sequence. Freeze the exact profile
   digest and intended request/material/role scopes before approval.
3. Obtain real, fresh A3 approval with unique approval ID, expiry, allowed
   roles/material digests, implementation and study manifest digests, profile
   digest, explicit call/output limits, actual user authorization and review
   attestation references. Product config contains profile, approval,
   review_catalog, bound_session_id, prompt_layout and only an expressly
   approved response_model_alias if applicable. Product configuration
   requires ActorIntent and MindInterpreter in allowed_roles; its actual
   reserved-call cap must be selected for the exact sequence. Keep credentials
   in the configured process environment only after approval; no secret
   files in Git. Do not treat a profile digest or successful offline preflight
   as permission.
4. For product qualification only, after approval, run
   `cargo run --locked --features live-model --bin realworld_demo -- play --session <session> --config <live.json>`.
   Use the pre-approved bounded command sequence, immediately stop on the
   first unexpected output, and quit rather than leave automatic ticks
   active. Do not run a research batch through this product command.
   Inspect `cargo run --locked --bin realworld_demo -- replay --session <session>`
   after stopping; replay must not contact the provider.
5. For research, retain the distinct G2 admission path. Run the existing
   no-network route preflight on a fresh output:
   `cargo run --locked --features research-pilot,offline-admission --bin research-experiment -- run-live-entry-preflight --mode dry-run --dry-run true --output <fresh-output>`.
   This is a diagnostic, not a live route grant. Prepare the specific
   approved material with the existing admission workflow; frozen source,
   exact pending request, role, world/branch/head/epoch and previous commit
   binding must match. See the operator runbook for archived G1 materials
   and exact campaign-specific prerequisites. No generic authorized research
   command can be specified until the maintainer selects a new campaign and
   supplies its real approval, trusted registration, exact materials and
   applicable entry point. Do not execute old G3 releases or ignored
   historical live tests as substitutes.
6. Stop on timeout, cancellation, invalid schema or disposition, label
   mismatch, unknown delivery, budget exhaustion, stale authority, lost
   capture, unexpected role/material, any unexpected extra send, or divergence
   between slot and authority readback. No retry, fallback, second path,
   permit renewal or batch continuation. Fence uncertainty and preserve
   the actual terminal state.
7. Collect the approved material and binary hashes, exact request bytes,
   raw response and content digests, HTTP status/media type, timestamps,
   latency, usage and identity diagnostics, slot transitions, host semantic
   result, event/commit readback and zero-send replay witness. Protect
   private cognition and credentials; publish only sanitized indexes and
   hashes with the appropriate evidence classification.

Acceptance is a scoped successful capability only when all approved slots
are accounted for, the actual request and response conform, the role output
passes independent semantic/authority validation, replay is consistent, no
unintended commits or duplicate sends occur, and evidence is reviewable.
Unknown upstream identity stays unknown. A failed or interrupted run is
evidence of a scoped failure, not a pass. No R1 GO, A4 confirmation, G3 H3
adjudication or Issue #3 closure follows automatically.

## Remaining qualification limits

Further live qualification needs a selected endpoint, model, material and
limits, plus fresh authorization and the applicable admission. A research batch
additionally needs a new campaign and trusted registration. Qualify only
explicitly bounded request shapes. Upstream delivery, identity, accounting
and model behavior cannot be established by loopback tests.

## Scoped product A3 results (2026-12-09)

Three fresh one-call admissions used the same operator-selected model and
Chat Completions route. The private profile held the endpoint, requested
model ID, and the expressly approved exact alternate response label.
Transport observations establish label matching only. Upstream identity
remains unverified.

The test used the archive fixture with one player ActorIntent command per
fresh session. Each admission bounded the request at 32,768 bytes, the
response at 262,144 bytes, the completion at 4,096 tokens and the whole
process at 115 seconds. Every frozen request matched its own capture.
Recorded captures, command text, session-specific digests, and approval
materials remain private.

| Slot | Observed result | Provider-reported input / cached / completion |
| --- | --- | ---: |
| A3-P1, ordered roles | HTTP 200 and `stop`. Prose rejected with `INVALID_SCHEMA`. Replay stayed at sequence 7. | 853 / 0 / 145 |
| A3-P2, user-message compatibility layout | HTTP 200 and `stop`. Valid ActorIntent. Authority executed one event at sequence 8. | 5,961 / 0 / 33 |
| A3-P3, matching cache prefix | HTTP 200 and `stop`. Same assistant bytes as A3-P2. Authority executed one event at sequence 8 in a fresh session. | 5,963 / 5,120 / 33 |

The terminal A3-P1 slot had one durable HTTP capture and zero accepted
role outcomes. The legacy `real_post_count` field tracks accepted live
outcomes. Use the capture audit to count complete HTTP responses and the
reservation ledger to enforce the call budget. All three replays issued
zero new requests.

A3-P3 retained A3-P2's model, cache key, wire options, first four messages
and final task. Only the dynamic session witness differed. The warm
request reported 85.86% cached input. The earlier 75.41% accepted baseline
and 71.25% later 125-request benchmark describe multi-round workloads.
Their aggregate rates cannot be compared with this single warmed prefix.
The large reported input-token difference between the two layouts does
not establish what the gateway forwarded upstream.

The two successful observations qualify the scoped archive ActorIntent
configuration. L-06 remains open. Research live execution is NOT_RUN,
and R1 remains CONDITIONAL / NOT_READY.
