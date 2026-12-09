# Provider qualification: offline review and A3 handoff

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
Neither result is a measurement of the candidate commit. Candidate execution
is NOT_RUN at submission; require the ordinary quality gate and record its
actual result before integration. The review environment has no Cargo or
PowerShell and cannot clone GitHub directly. Source was read at the pinned
commit through the repository API; the lineage inventory was updated by
matching the original and candidate UTF-8 byte counts.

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
  qualification. Default Chat Completions with an explicit cap previously
  checked the protocol ceiling but not the lower approval/profile ceiling;
  the candidate adds that check and a targeted regression.
- `src/model/http.rs`: one transport, no proxy, redirects or automatic
  retries for inference; bounded connection (10 seconds) and request
  (90 seconds) in the reqwest path. Cancellation prevents acceptance and
  stops waiting, not necessarily an already-started remote operation. A
  blocking worker may finish after cancellation; delivery and charges may
  remain unknown. Do not reuse the slot. A complete HTTP capture is
  interpreted only after persistence through the capture sink. A response
  exceeding the configured byte limit or interrupted mid-body is not a
  complete capture.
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

L-11 is fixed; retain its ordered-reader tests. L-05 (E0062/E0129,
E0063/E0130) is a historical stop, not a current success. L-06 remains open.
L-12 P0-1 and P0-2 (E0063, E0130, E0222) remain unresolved as historical
root-cause findings: public indexes do not include original slot captures.
Do not rewrite them, replay failed batches, or infer causality from the
current serializer. The historical C1 reconstruction mismatch described in the
[operator runbook](operator-runbook.md) also remains a compatibility stop.

Reconcile on isolated read-only copies of originals, recording hashes before
and after. For each batch and slot join approval digest, slot/call/job ID,
request digest and exact bytes, source and context digest, transport-start
witness, HTTP capture digest/status/media type, classification, host semantic
outcome, slot terminal state and authority commit/readback digest. Record
missing evidence as UNKNOWN, not zero. Count reserved slots, send-attempt
markers, captured responses, validated role outcomes and authority commits
separately. The G2 real_http_post_count is recorded before entering transport;
it is an attempt counter, not a server delivery witness. Product response
counts omit ambiguous deliveries. Do not change a historical counter to make
the ledgers agree. Identify input field names in the exact request, compare
the declared output-only schema to the raw assistant content, and distinguish
provider-envelope failure from semantic output contamination. Record the
specific unexpected key, its source section and validator disposition if the
original bytes support it. Keep model-visible input distinct from output
schema; do not remove required authorized context or relax validation.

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
| Historical L-12 originals | indexed evidence only | NOT_RUN until originals are accessible |

Record command, commit, toolchain, exit status, test counts, output hashes
and skipped/ignored reasons. Existing evidence is reused for provenance;
candidate tests remain required.

## Local A3 qualification (blocked until separately approved)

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

## Outstanding work

Candidate CI, the original L-12 captures (maintainer-local), a fresh
operator-selected and approved endpoint/model/material/limits, and execution
and review of the bounded qualification remain outstanding. Stronger
cancellation of in-flight remote delivery is not established and requires a
separately justified transport change if the selected provider contract
requires it. Historical compatibility requests without explicit completion
caps are not qualified for a new live batch. No live model call was made
during this review.
