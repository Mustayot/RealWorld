# ProviderPermit, G2 admission ledger and fail-closed behavior

Every model send crosses one authorization boundary. A `ProviderPermit` binds
a call to an A3/A4 approval, role, material digest, job ID, request digest
and expiry. On the research path, the G2 admission ledger entry is frozen and
reserved before transport, so an interrupted send is recorded as uncertain
rather than silently retried. Failure stops the batch; this layer does not
retry, fall back or downgrade checks.

## 1. Why two layers

The danger of real calls is not simply failure to send, but three ordering
failures:

1. A send occurs without a ledger record, permitting repeated sends for one
   slot and distorting costs and evidence.
2. A send with unknown outcome is treated as never having happened on reopen
   and resent, giving the world two mutually exclusive facts.
3. A model returns HTTP 200 with invalid schema and is treated as successful.

Sending therefore has two disciplines: **permission** (whether it may be
sent) and the **ledger** (how far the send has progressed).

## 2. Permission: `ProviderPermit`

In `src/model/permit.rs`, three types form a chain:

- `ProviderProfile`: endpoint, requested model and limits; `digest()` and
  `validate()` provide stable digest and validity checks.
- `LiveApproval`: approval ID, stage, implementation/study manifest digest,
  provider profile digest, allowed roles, allowed material digests, limits,
  validity period, user authorization evidence reference and review attestation
  references.
- `ProviderPermit`: a single-call credential. All fields are private;
  construction is only through the provider core.

`ProviderPermit::authorize` has strict criteria:

```text
approval.stage must be A3 or A4                         else A3_A4_REQUIRED
approval.valid_until must exceed the trusted clock     else A3_A4_REQUIRED
user_authorization_evidence_ref must be nonempty       else A3_A4_REQUIRED
Each review_attestation_ref must be in review catalog  else A3_A4_REQUIRED
approval.provider_profile_digest must match profile    else A3_A4_REQUIRED
allowed_roles nonempty; limits nonzero                 else A3_A4_REQUIRED / LIMIT_REACHED
```

`authorize_for_call` adds three bindings and rejects out-of-bounds calls:

| Check | Failure code |
| --- | --- |
| Valid material digest, job ID and request digest shapes | `PROVIDER_PERMIT_BINDING` |
| Current role is in `allowed_roles` | `PROVIDER_PERMIT_ROLE_MISMATCH` |
| Current material digest is in `allowed_material_digests` | `PROVIDER_PERMIT_MATERIAL_MISMATCH` |

`validate_for_call` / `validate_for_request` check again before crossing the
trust boundary. The caller provides the concrete request binding; permit
fields are not exposed for assembly. Source comments state the intent:
adapters must not fabricate apparently valid permits by inspecting or
rewriting private fields.

`ProviderInvocationContext::from_trusted_clock` binds the profile and material
digest to a trusted clock, preventing caller-supplied system time from
bypassing expiry.

## 3. Reservation: `ProviderSendReservation`

In `src/model/permit.rs`, a send calls `consume_for_request(request_digest)` before
transport. Mismatched digests reject; matching digests consume the reservation
once, so a second use cannot succeed. Duplicate sending becomes an
impossible state rather than an error avoided by convention.

## 4. Ledger: G2 admission (`src/model/admission_ledger.rs`)

Version constant: `g2.admission.frozen-transport-ledger/2`. **Each slot has
exactly one frozen identity**; there is no reservation API accepting
caller-asserted `expected == actual`.

`AdmissionIdentity` freezes approval ID and digest, expiry, batch, slot,
call ID, world, branch, actor, role, head digest, run epoch, context digest,
material digest, source digest, request digest, provider alias, endpoint,
model alias, nonce, and optional previous slot and previous commit digest.

State transitions (same-named methods are entry points):

```text
freeze_approval(identity)          Freeze the slot's unique identity
reserve_once(...)                  STABLE_ONCE reservation; blocks duplicate or unresolved reuse
mark_send_attempted(identity)      Record imminent boundary crossing
record_real_http_post(identity)    Record a real POST (count actual outbound calls)
mark_outcome_unknown(identity)     Unknown outcome → fail closed on reopen
commit_success / commit_success_with_witness   World actually committed
commit_no_world_effect(identity)   Valid absence of world effect (e.g. idle)
slot_state / slot_state_optional / real_http_post_count / state   Read-only queries
```

Two key properties:

- **Ledger before send:** `mark_send_attempted` persists before transport,
  eliminating unrecorded calls.
- **Unknown means fenced:** after `mark_outcome_unknown`, reopening cannot
  reuse the slot. Product session open converts remaining `in_flight` slots
  to `unknown` and records `OPEN_BLOCKED: prior provider outcome is unknown`.

`AuthorityCommitWitness` is a witness generated by runtime **readback** of
the persisted event and projection head after commit. Private fields prove
that the response actually entered that history, rather than relying on
caller declarations.

## 5. Live entry-point bridge: `src/model/live_admission.rs`

The live entry point must establish the public source boundary from provider
request bytes (which sources are authorized in the context). This module
does that. It originally parsed a single-envelope wire; after migration to
ordered `model-context/2` it was corrected for the new layout. The later
Phase 1.1 review also fixed the recorded legacy readers and two G2 operator
audits (L-11 in [known limitations](../limitations/known-limitations.md)).
Historical captured materials still depend on their original wire contracts.

## 6. Recorded fail-closed outcomes

These are actual outcomes of two live batches, not hypothetical failures:

| Batch | Outcome | Evidence |
| --- | --- | --- |
| G3-C1R3 / 004 | HTTP 200, empty content, `finish_reason=length` → stopped on failure | E0062, E0129 |
| G3-C1R4 / 005 | HTTP 200 with invalid provider response schema → `INVALID_PROVIDER_RESPONSE`, stopped at first slot | E0063, E0130 |

Neither retried nor automatically proceeded to the next batch. This is
intentional: fail-closed behavior costs the batch but prevents approximately
successful entries in history.

Model identity is also recorded: requested and returned label mismatch yields
`LABEL_VARIANT_UNVERIFIED` (E0219). It does not block the mechanism, but
blocks claims attributing behavior to a specific model.

## 7. Current authorization status

**The public repository provides no valid authorization for new calls.**
`LiveApproval` requires A3 or A4; historical research adjudication marks
A3/A4/A5/A6 as NOT_AUTHORIZED under the gates (E0027), and the latest
historical delivery explicitly states `new_live_authorized=false` (E0114).
Historical approvals do not renew automatically (E0125, E0234). Separate
historical bounded product A4 verification does not authorize new calls
or research batches.

The live path is buildable and can reject, but cannot pass without
authorization: `provider_exchange` without a permit exits via an
`A3_A4_REQUIRED`-side failure path; without `live-model` it fails closed
earlier with `LIVE_MODEL_UNAVAILABLE`.

## 8. Where to make changes

| Change | Location |
| --- | --- |
| Permit criteria | `ProviderPermit::authorize` / `authorize_for_call` / `validate_for_request` in `src/model/permit.rs` |
| Transport implementation (sole exit) | `HttpModelTransport` in `src/model/http.rs` |
| Ledger state machine | `src/model/admission_ledger.rs` (`freeze_approval` → `reserve_once` → `mark_send_attempted` → `commit_*`) |
| Live source boundary | `src/model/live_admission.rs` |
| Single-send owner capability | `src/model/single_send.rs` |
| Product authorization configuration | `ProductRunMode::from_config` in `src/product/session/mod.rs` |

Prohibited changes: a second transport entry point, CLI send bypass,
caller-supplied expiry clock, or treating an `unknown` slot as reusable.

## 9. Configured compatibility contract

The existing product configuration accepts a complete Chat Completions
endpoint, provider alias, explicit model ID, credential environment variable
and limits. An approval is bound to the exact profile digest. For gateways
that cannot preserve system messages, a new profile may explicitly declare
`product_user_messages` in its `capabilities` and select
`"prompt_layout": "user_messages"` in the product configuration. Both must
agree; a changed profile requires a new approval. This layout rewrites system
roles to user roles without changing message order or content. Ordered roles
remain the default. Extensions and alternate labels require the approved
[private profile capabilities](../development/provider-qualification.md#private-profile-configuration).

An opt-in Chat Completions profile can require JSON object mode for
ActorIntent. The permit checks the exact format against the bound capability
and role; an unsolicited format, missing required format or extra format
field is invalid. This is a request constraint, not a response repair.
When a player choice accompanies a proposal, both belong inside the same
decision object. Trailing content cannot be discarded to salvage a prefix.

The loopback and live transports share one response interpretation boundary.
For Chat Completions, the following envelope rules apply.
A complete response is captured before interpretation. A successful envelope
requires a nonempty request ID and reported model, an allowed label, exactly
one assistant message with nonblank string content, and a stop disposition.
Tool calls, function calls, refusals and duplicate JSON object keys (including
escaped aliases of the same key) are rejected. HTTP media type must be JSON.
Cancellation after capture is a rejection, not permission to resend.
The semantic validator remains separate from the provider envelope.
When already captured ordinary decision data violates the bound player
choice or ordinary action contract, record a known rejection before accepting
the role outcome. This does not admit an effect or make an unknown transport
outcome safe to resend.

A newly approved product profile can opt into `product_player_cause_only_v2`.
Only ordinary player decisions then use the `product-player-choice-v2/2`
cause-only contract for operative effects. The exact input and complete
ordered effect keys must still match the bound choice. Every operative
effect must cite the same nonempty provider-supplied cause. Before approval,
the host derives only the audit prefix and recomputes the normalized proposal
and output digests. The raw provider response is unchanged and the derivation
is recorded in the normalization receipt. Existing profiles keep the
verbatim summary check.

Ordinary ActorIntent instructions distinguish the host-bound player from
independent actors. Independent speech, idle, and consequence examples do
not carry player choices. Only when the existing group-speech context
permits it is an NPC aside shown as a public speech shape. The independent
decoder still rejects player-only fields, including null, and no response
is rewritten or resent. The player and research contracts are unchanged.

The separate profile capability `product_player_bound_action_v3` selects
[the single-effect player experiment](../decisions/adr-0004-product-consequences.md#prospective-single-effect-player-binding-133).
Combining it with `product_player_cause_only_v2` is invalid. An ordinary
player proposal uses `player_choice={attempt_ref, consequences}` instead of
a provider-written attempt. Only the host derives the cause qualifier from
the provider summary. The unchanged raw capture and normalized receipt
identify what was sent and what was derived. No decoder fallback or retry.

In this experiment each visible pack rule exposes its exact local key as
`proposal_citation_id` on the provider-facing copy. The source's
`qualified_id` remains identity metadata, not an alternate citation.
The bound context is verified before projection. Source admission still
uses the original manifest and the current actor's authority; it neither
strips prefixes nor translates unrecognized references.

Usage remains provider-reported, with absent counters represented by
`None`, not a measured zero. A matching response label is not independent
proof of the upstream model. Frozen campaigns keep their approved pairs.
Fresh research aliases require a private, digest-approved profile and an
explicit research route policy. A present but blank or mismatched model label retains
identity diagnostics and is rejected as `MODEL_ID_MISMATCH`; a missing
or non-string model field is `INVALID_PROVIDER_RESPONSE`.

### Remaining qualification

The four product protocols have offline coverage. The archive product
path has scoped A3 observations. Research live execution remains NOT_RUN.
Cancellation stops local I/O. A remote provider can still process an
already received request. See the
[qualification procedure and historical reconciliation](../development/provider-qualification.md).

The existing G2 capture-aware path records `record_real_http_post` after
reserving the slot but before entering the transport, so that counter alone
does not prove a request reached a server. The product's durable HTTP response
count is also not a count of all sends, since ambiguous delivery may leave no
response. Do not equate either with valid semantic results or committed world
effects. Reconciliation must join the frozen slot identity, provider request
digest, transport-start witness, raw response capture and authority readback.
The archived counters and schemas retain their original definitions.

A future A3 qualification requires a separately approved endpoint, exact
model and profile digest, role-scoped material digests, request-byte
fingerprints, explicit call and token budgets, expiry, review attestations
and a frozen G2 ledger for research calls. Start with one bounded call per
approved role only if separately authorized. Stop on ambiguous delivery,
non-stop disposition, invalid schema, identity mismatch, budget exhaustion or
stale authority; preserve request, raw response, classification and ledger
readback, with no retry or fallback. Offline conformance cannot prove upstream
identity or real-model reliability.

### Design references

- [SillyTavern Chat Completions backend](https://github.com/SillyTavern/SillyTavern/blob/release/src/endpoints/backends/chat-completions.js):
  custom URLs, separate provider-specific request paths and model discovery.
- [LiteLLM OpenAI transformation](https://github.com/BerriAI/litellm/blob/main/litellm/llms/openai/chat/gpt_transformation.py):
  supported parameter declarations, request/response transformations and model discovery.
- [Vercel OpenAI-compatible package](https://github.com/vercel/ai/tree/main/packages/openai-compatible)
  and [Rig](https://github.com/0xPlaygrounds/rig): additional architectural
  references, not dependencies.

No upstream source code was copied and no dependencies were added. RealWorld
must retain its own single-send authorization and evidence semantics.

### Native OpenAI Responses (product path)

A new profile may select the non-streaming OpenAI Responses wire by declaring
`protocol_openai_responses` in its capabilities and supplying the complete
Responses endpoint URL. The product finalizer serializes the selected wire
before the request is hashed and reserved; the permit validates that same
wire, and the existing transport sends it without transformation. The request
contains only the model, text input, output limit, `stream: false` and
`store: false`. No tool, continuation identifier, or remote conversation
state is admitted. Temperature is deliberately omitted for this protocol.
The response must be completed and contain exactly one completed assistant
message, with text content only. Reasoning items remain in the raw capture;
refusals, tool items, incomplete status, and ambiguous messages fail closed.
Native token fields are mapped separately without estimating missing counters.

This adapter is opt-in, and does not migrate historical G2 request contracts.
The existing Chat Completions default and its profile digests are unchanged.
Local fixture tests cover the native adapter; successful CI and separate
live qualification remain required. No upstream identity claim is made.

### Native Anthropic Messages (product path)

Select `protocol_anthropic_messages` in the approved profile and configure
its complete Messages endpoint, requested model and credential environment
variable. This selects `x-api-key` and the explicit `anthropic-version:
2023-06-01` header rather than Bearer authentication. Protocol declarations
are mutually exclusive; unknown `protocol_*` declarations fail validation.
The unmarked profile continues to use Chat Completions.

The ordered system prefix becomes the native system text-block array; user
messages retain their order and content. Interleaved or unsupported roles
are rejected instead of reordered. The approved user-message layout remains
an explicit alternative. Native requests are finalized before digest and
reservation, and the permit checks their text-only shape and output budget.
Only non-streaming, stateless calls are supported. Tool calls, remote state,
unsupported roles and unsolicited reasoning blocks are not admitted.

Only an assistant message with nonblank text and an `end_turn` disposition
is accepted. The shared capture, exact model-label checks and semantic
boundary remain unchanged. Input totals are computed from the three
provider-reported input, cache-read and cache-creation counts only when all
are available; missing counters remain unknown. See the
[Messages API](https://platform.claude.com/docs/en/api/messages/create),
[LiteLLM transformation](https://github.com/BerriAI/litellm/blob/main/litellm/llms/anthropic/chat/transformation.py)
and [Rig adapter](https://github.com/0xPlaygrounds/rig/blob/main/crates/rig-core/src/providers/anthropic/completion.rs).
No upstream code or dependency was imported. The native path is not a
migration of historical research requests or evidence; real-model behavior
and identity require separate authorization and qualification.

### Native Gemini GenerateContent (product path)

Select `protocol_gemini_generate_content` in an approved profile. The full
non-streaming endpoint must end in `/models/<requested_model>:generateContent`
without a query or fragment; the model is bound by the approved URL rather
than a body field. Credentials use `x-goog-api-key`. The system prefix is
converted to `systemInstruction.parts` and ordered user text to a single
user content's parts; the approved user-message layout is also supported.
The request admits only text, one candidate and an explicit output budget.

The response must contain one model candidate with a `STOP` disposition,
nonblank visible text, a response ID and an exact reported model version.
Thought text is never forwarded to the semantic validator; opaque thought
signatures remain in the raw capture only. Tool parts and blocked or
ambiguous replies are rejected. The provider-reported prompt, cache,
candidate, thought and total token counts are checked for consistency;
unknown counters are not fabricated. See the
[GenerateContent API](https://ai.google.dev/api/generate-content).
This is an offline-testable product adapter, not a research-wire migration
or a qualification of a real Gemini endpoint.

### Authentication and Chat Completions compatibility

An approved profile may select one authentication capability:
`auth_bearer`, `auth_x_api_key`, `auth_x_goog_api_key` or
`auth_none_loopback`. The last requires an empty credential environment
name and an explicit loopback endpoint, allowing local servers without an
API key. Other profiles still require a credential reference. Protocol
specific defaults remain unchanged; incompatible or unknown authentication
capabilities are rejected. Credential-free loopback does not waive the
permit, profile digest, session binding or send reservation.

For modern Chat Completions-compatible models, the opt-in capabilities
`chat_max_completion_tokens` and `chat_omit_temperature` select the newer
output-limit field and omit the legacy temperature setting respectively.
The final request bytes are validated against the exact selected fields and
the approved output budget. These tags are valid only for Chat Completions.
Historical request captures retain their original layout and parameters.
Arbitrary parameter injection and silent fallback are not supported.

Cancellation is checked again in the live worker before entering HTTP send;
the test-only loopback reader also has an absolute transport deadline.
Cancellation of an already-started blocking call is still an ambiguous
outcome, not evidence that the upstream operation was stopped.

### Explicit model catalog discovery and selection

Build with `live-model`, then run the following operator-initiated metadata
query using a candidate provider profile (no world session is opened):

```text
realworld_demo models --profile profile.json
realworld_demo models --profile profile.json --models-url https://gateway.example/v1/models
realworld_demo models --profile profile.json --cursor <returned-next-cursor>
```

The default catalog URL is derived only from a recognized inference path.
An explicit override must use the same origin and a path ending in
`/models`, with no supplied query or fragment. The operation performs a
bounded GET using the selected authentication method, with redirects,
proxies and implicit retries disabled. It accepts no world material, sends
no inference POST, creates no permit, and changes no approval or ledger.
It never runs automatically when opening a world or selecting a model.

The response lists reported model IDs, optional display names and Gemini
reported generation support. A non-null next cursor means another explicit
page request is required. A catalog entry is not identity proof, permission
to run inference, or proof of semantic capability. To choose a model, edit
the candidate profile's requested and allowed model IDs (and the model-bound
Gemini endpoint where applicable), compute its new digest using
`profile-digest`, and obtain fresh applicable authorization before inference.
Manual model selection remains available when a gateway has no catalog.
