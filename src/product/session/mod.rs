//! The user-facing RealWorld product prototype.
//!
//! This module is intentionally small at the boundary: the player can speak
//! to actors in the same location, `/wait` advances one serialized NPC round,
//! and all world changes still cross the existing OpenRuntime validator,
//! reducer, and SQLite stores.  Offline mode is a truthful fixture mode; a
//! live provider is reachable only when a caller supplies a complete,
//! current A3/A4 authorization record.

#[cfg(test)]
pub(crate) mod consequence_tests;
mod create;
mod directed_speech;
#[cfg(test)]
mod input_regressions;
mod matched_study;
mod offline;
#[cfg(test)]
mod offline_regressions;
mod pacing;
mod player_input;
mod presentation;
#[cfg(test)]
mod received_handoff_tests;
#[cfg(test)]
mod role_tests;
mod semantic_display;
mod session_lifecycle;
#[cfg(test)]
mod source_tests;
mod stepping;
mod visit;
pub use stepping::{PauseSignal, PlayEvent, PlayerFrame, StepStop};

use self::player_input::{PlayerInput, PlayerIntentEnvelope};
use crate::actor_response::MultiActorProviderExchange;
use crate::open_storage::OpenStore;
use crate::product_actor_step::{
    PRODUCT_ACTOR_MODEL_ID, PRODUCT_WIRE_TOKEN_CEILING, ProductActorCallContext,
    ProductActorCallIdentity, run_product_actor_step_with_layout,
};
use crate::product_mind::{
    ProductMindMaterial, ProductMindOrigin, ProductMindReceiptRef, actor_mind_source,
    mind_interpreter_request_with_contract, normalize_mind_update_content,
};
use crate::product_view::{
    ProductAuthorizedView, product_actor_sources, product_player_sources, read_product_actor,
    read_product_player, read_replayed_player, validate_product_communication,
};
use crate::product_wire::{
    ProductPromptLayout, ProductProviderWire, finalize_product_provider_request,
};
use crate::product_world::{
    PRODUCT_NPC_IDS, PRODUCT_SEED_MODE, PRODUCT_WORLD_ID, PlayerVocabulary, ProductWorldFixture,
    SNOWBOUND_INN_WORLD_ID, seed_open_runtime,
};
use crate::provider_http::HttpModelTransport;
use crate::research_domain::ResearchRole;
use crate::wire::parse_json_persisted;
use crate::{
    Action, ActionIntent, ActionStep, AuthContext, CancellationToken, Error, LiveApproval,
    ModelRequest, OpenRuntime, ProviderInvocationContext, ProviderPermit, ProviderProfile,
    ProviderResult, ProviderSendReservation, ProviderUsage, ResearchHost, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

mod player_silent;

pub const PRODUCT_BRANCH_ID: &str = "product-demo-main";
pub const PRODUCT_SESSION_SCHEMA: &str = "realworld-demo.session/1";
pub const PRODUCT_MAX_LIVE_SLOTS: u64 = u64::MAX;
pub const PRODUCT_LIVE_MAX_POSTS: u64 = PRODUCT_MAX_LIVE_SLOTS;
pub const PRODUCT_DEFAULT_MAX_TOKENS: u32 = PRODUCT_WIRE_TOKEN_CEILING;

const PRODUCT_PLAYER_RUNTIME_PRINCIPAL: &str = "player";
const PRODUCT_PLAYER_ID_PREFIX: &str = "player-";
const META_FILE: &str = "session.json";
const CURSOR_FILE: &str = "cursor.json";
const SLOT_FILE: &str = "product_slots.json";
const LIVE_LEDGER_FILE: &str = "product_live_ledger.json";
const WRITER_LOCK_FILE: &str = "product_writer.lock";
const TRANSCRIPT_FILE: &str = "transcript.jsonl";
const TRACE_FILE: &str = "trace.jsonl";
const OPEN_DB: &str = "open.sqlite";
const RESEARCH_DB: &str = "research.sqlite";
const EVIDENCE_DIR: &str = "evidence";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionMeta {
    schema_version: String,
    session_id: String,
    branch_id: String,
    world_id: String,
    pack_digest: String,
    seed_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    matched_study: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CursorFile {
    schema_version: String,
    next_step: usize,
    paused: bool,
    clean_stop: bool,
    // A clarification has no world event. This flag can only stop the
    // console timer, never authorize a send or supply a player answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pending_interpretation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SlotRecord {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    scheduled: bool,
    state: String,
    actor_id: String,
    job_id: String,
    step_index: usize,
    call_id: Option<String>,
    provider_mode: Option<String>,
    summary_digest: Option<String>,
    external_request: bool,
    error: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    request_digest: Option<String>,
    #[serde(default)]
    response_digest: Option<String>,
    #[serde(default)]
    provider_request_id: Option<String>,
    #[serde(default)]
    reported_model: Option<String>,
    #[serde(default)]
    authority_event_id: Option<String>,
    #[serde(default)]
    authority_status: Option<String>,
    #[serde(default)]
    execution_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SlotLedger {
    schema_version: String,
    max_slots: u64,
    real_post_count: u64,
    slots: BTreeMap<String, SlotRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live_profile_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inherited_live_approvals: Vec<String>,
    #[serde(default)]
    live_reservation_base: u64,
}

impl SlotLedger {
    fn fresh() -> Self {
        Self {
            schema_version: "realworld-demo.slots/1".into(),
            max_slots: PRODUCT_MAX_LIVE_SLOTS,
            real_post_count: 0,
            slots: BTreeMap::new(),
            live_binding: None,
            live_profile_digest: None,
            inherited_live_approvals: Vec::new(),
            live_reservation_base: 0,
        }
    }

    // Only v3 origins have selectable roles. Never let an old NPC slot
    // masquerade as a player occurrence or steer the restored scheduler.
    fn check_cast_slots(&self, fixture: &ProductWorldFixture, session_id: &str) -> Result<()> {
        if fixture.player_role().is_none() {
            return Ok(());
        }
        let mut seen = std::collections::BTreeSet::new();
        for (key, slot) in &self.slots {
            let actor = &slot.actor_id;
            let step = slot.step_index;
            let prefix = format!("product-demo-{session_id}-");
            let expected = if actor == PRODUCT_PLAYER_RUNTIME_PRINCIPAL {
                let round = step / fixture.research_pack().npc_ids.len();
                key == &format!("product-player-slot-r{round}-s{step}")
                    && slot.job_id == format!("{prefix}player-r{round}-s{step}")
            } else {
                // A coarse round may span a slot-count boundary.
                fixture.is_actor(actor)
                    && key
                        .strip_prefix("product-slot-r")
                        .and_then(|s| s.strip_suffix(&format!("-s{step}-{actor}")))
                        .and_then(|s| s.parse::<usize>().ok())
                        .is_some_and(|round| {
                            slot.job_id == format!("{prefix}r{round}-s{step}-{actor}")
                        })
            };
            if !expected || !seen.insert(step) {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        Ok(())
    }

    fn has_legacy_live_slots(&self) -> bool {
        self.slots
            .values()
            .any(|slot| slot.provider_mode.as_deref() == Some("LIVE"))
    }

    fn check_live_binding(&self, approval_id: Option<&str>) -> Result<()> {
        if self
            .live_binding
            .as_deref()
            .is_some_and(|bound| Some(bound) != approval_id)
            || (approval_id.is_none()
                && (self.has_legacy_live_slots() || !self.inherited_live_approvals.is_empty()))
            || approval_id.is_some_and(|id| {
                self.inherited_live_approvals
                    .iter()
                    .any(|inherited| inherited == id)
            })
        {
            return Err(Error::new("LIVE_AUTH_BLOCKED"));
        }
        Ok(())
    }

    fn fork_child(&self) -> Self {
        let mut child = Self::fresh();
        child
            .inherited_live_approvals
            .clone_from(&self.inherited_live_approvals);
        if let Some(id) = &self.live_binding {
            child.inherited_live_approvals.push(id.clone());
        }
        child
    }

    fn attempted_count(&self) -> u64 {
        self.slots
            .values()
            .filter(|slot| {
                matches!(
                    slot.state.as_str(),
                    "in_flight" | "consumed" | "unknown" | "failed"
                )
            })
            .count() as u64
    }

    fn consumed_count(&self) -> u64 {
        self.slots
            .values()
            .filter(|slot| slot.state == "consumed")
            .count() as u64
    }

    fn unknown_slots(&self) -> Vec<String> {
        self.slots
            .iter()
            .filter(|(_, slot)| slot.state == "unknown")
            .map(|(id, _)| id.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Copy)]
enum ProductActorFailureClass {
    Known,
    OutcomeUnknown,
}

impl ProductActorFailureClass {
    fn label(self) -> &'static str {
        match self {
            Self::Known => "known_failure",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }

    fn slot_state(self) -> &'static str {
        match self {
            Self::Known => "failed",
            Self::OutcomeUnknown => "unknown",
        }
    }
}

fn classify_product_actor_error(code: &str) -> ProductActorFailureClass {
    let upper = code.to_ascii_uppercase();
    if upper.contains("TRANSPORT")
        || upper.contains("HTTP")
        || upper.contains("TIMEOUT")
        || upper.contains("CANCEL")
        || upper.contains("SEND")
        || upper.contains("CONNECTION")
    {
        ProductActorFailureClass::OutcomeUnknown
    } else {
        ProductActorFailureClass::Known
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveConfigFile {
    profile: ProviderProfile,
    approval: LiveApproval,
    review_catalog: Vec<String>,
    #[serde(default)]
    response_model_alias: Option<String>,
    #[serde(default)]
    prompt_layout: ProductPromptLayout,
    #[serde(default)]
    bound_session_id: Option<String>,
}

#[derive(Clone)]
struct LiveConfig {
    profile: ProviderProfile,
    approval: LiveApproval,
    review_catalog: Vec<String>,
    prompt_layout: ProductPromptLayout,
    credential: String,
    record_study_usage: bool,
}

#[derive(Clone)]
enum ProductRunMode {
    OfflineFixture,
    Live(LiveConfig),
}

impl ProductRunMode {
    fn label(&self) -> &'static str {
        match self {
            Self::OfflineFixture => "OFFLINE_FIXTURE",
            Self::Live(_) => "LIVE",
        }
    }

    fn model_label(&self) -> &str {
        match self {
            Self::OfflineFixture => "EXACT_OFFLINE_PIN",
            Self::Live(config) => &config.profile.requested_model,
        }
    }

    fn max_slots(&self) -> u64 {
        match self {
            Self::OfflineFixture => PRODUCT_MAX_LIVE_SLOTS,
            Self::Live(config) => config
                .approval
                .limits
                .max_calls
                .min(config.profile.limits.max_calls)
                .min(PRODUCT_LIVE_MAX_POSTS),
        }
    }

    fn prompt_layout(&self) -> ProductPromptLayout {
        match self {
            Self::OfflineFixture => ProductPromptLayout::OrderedRoles,
            Self::Live(config) => config.prompt_layout,
        }
    }

    fn provider_wire(&self) -> ProductProviderWire<'_> {
        let (model, chat_extensions) = match self {
            Self::OfflineFixture => (PRODUCT_ACTOR_MODEL_ID, true),
            Self::Live(config) => (
                config.profile.requested_model.as_str(),
                config.profile.product_chat_extensions(),
            ),
        };
        ProductProviderWire {
            model,
            layout: self.prompt_layout(),
            actor_json_object: matches!(self, Self::Live(config) if config.profile.product_actor_json_object()),
            player_cause_only_v2: matches!(self, Self::Live(config) if config.profile.product_player_cause_only_v2()),
            player_bound_action_v3: matches!(self, Self::Live(config) if config.profile.product_player_bound_action_v3()),
            chat_extensions,
            protocol: match self {
                Self::OfflineFixture => crate::provider::ProviderProtocol::ChatCompletions,
                Self::Live(config) => config.profile.protocol(),
            },
            chat_parameters: match self {
                Self::OfflineFixture => crate::provider::ChatParameterPolicy::default(),
                Self::Live(config) => config.profile.chat_parameters(),
            },
        }
    }

    fn max_tokens(&self) -> u32 {
        match self {
            Self::OfflineFixture => PRODUCT_DEFAULT_MAX_TOKENS,
            Self::Live(config) => config
                .approval
                .limits
                .max_completion_tokens
                .min(config.profile.limits.max_completion_tokens)
                .min(u64::from(PRODUCT_WIRE_TOKEN_CEILING))
                as u32,
        }
    }

    // The product-level cap is deliberately the type maximum (`u64::MAX`) as a
    // "no product cap" sentinel: the refusal that matters is the approval's own
    // limit, checked just below. The upper-bound comparisons are kept so that
    // lowering the sentinel stays correct, which makes them trivially false
    // today. `absurd_extreme_comparisons` is therefore silenced here on purpose.
    fn from_config(
        path: Option<&Path>,
        material_digest: &str,
        session_id: &str,
        requires_session_binding: bool,
    ) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::OfflineFixture);
        };
        if !cfg!(feature = "live-model") {
            return Err(Error::new("LIVE_MODEL_UNAVAILABLE"));
        }
        let bytes = fs::read(path).map_err(|_| Error::from_code("LIVE_AUTH_BLOCKED"))?;
        let input: LiveConfigFile =
            serde_json::from_slice(&bytes).map_err(|_| Error::from_code("LIVE_AUTH_BLOCKED"))?;
        Self::from_file_contents(input, material_digest, session_id, requires_session_binding)
    }

    #[allow(clippy::absurd_extreme_comparisons)]
    fn from_file_contents(
        input: LiveConfigFile,
        material_digest: &str,
        session_id: &str,
        requires_session_binding: bool,
    ) -> Result<Self> {
        if !cfg!(feature = "live-model") {
            return Err(Error::new("LIVE_MODEL_UNAVAILABLE"));
        }
        input
            .profile
            .validate()
            .map_err(|_| Error::from_code("LIVE_AUTH_BLOCKED"))?;
        #[cfg(feature = "live-model")]
        crate::provider_http::validate_http_endpoint(&input.profile.endpoint_url)
            .map_err(|_| Error::new("LIVE_AUTH_BLOCKED"))?;
        let profile_digest = input
            .profile
            .digest()
            .map_err(|_| Error::from_code("LIVE_AUTH_BLOCKED"))?;
        if input
            .bound_session_id
            .as_deref()
            .is_some_and(|bound| bound != session_id)
            || (requires_session_binding && input.bound_session_id.is_none())
            || input.approval.approval_id.trim().is_empty()
            || input.profile.test_permit_nonce.is_some()
            || input.profile.limits.max_calls == 0
            || input.profile.limits.max_completion_tokens == 0
            || (matches!(input.prompt_layout, ProductPromptLayout::UserMessages)
                != input
                    .profile
                    .capabilities
                    .iter()
                    .any(|capability| capability == "product_user_messages"))
            || input.response_model_alias.as_deref() != input.profile.product_response_model_alias()
            || input.approval.provider_profile_digest != profile_digest
            || input.approval.allowed_roles.len() != 2
            || !input
                .approval
                .allowed_roles
                .contains(&ResearchRole::ActorIntent)
            || !input
                .approval
                .allowed_roles
                .contains(&ResearchRole::MindInterpreter)
            || !matches!(input.approval.stage.as_str(), "A3" | "A4")
            || !input
                .approval
                .allowed_material_digests
                .iter()
                .any(|digest| digest == material_digest)
            || input.approval.limits.max_calls == 0
            || input.approval.limits.max_calls > PRODUCT_LIVE_MAX_POSTS
            || input.approval.limits.max_completion_tokens == 0
            || input.approval.valid_until <= now_seconds()?
            || input.approval.user_authorization_evidence_ref.is_empty()
            || input
                .approval
                .user_authorization_evidence_ref
                .starts_with("PENDING_")
            || input.review_catalog.iter().any(String::is_empty)
            || input
                .approval
                .review_attestation_refs
                .iter()
                .any(|reference| !input.review_catalog.iter().any(|item| item == reference))
            || input
                .approval
                .review_attestation_refs
                .iter()
                .any(|reference| reference.starts_with("PENDING_"))
        {
            return Err(Error::from_code("LIVE_AUTH_BLOCKED"));
        }
        let credential = if input.profile.authentication()
            == crate::provider::ProviderAuthentication::NoneLoopback
        {
            String::new()
        } else {
            let credential = std::env::var(&input.profile.credential_env_name)
                .map_err(|_| Error::from_code("LIVE_AUTH_BLOCKED"))?;
            if credential.trim().is_empty() {
                return Err(Error::from_code("LIVE_AUTH_BLOCKED"));
            }
            credential
        };
        Ok(Self::Live(LiveConfig {
            profile: input.profile,
            approval: input.approval,
            review_catalog: input.review_catalog,
            prompt_layout: input.prompt_layout,
            credential,
            record_study_usage: false,
        }))
    }
}

pub struct ProductSession {
    root: PathBuf,
    meta: SessionMeta,
    fixture: ProductWorldFixture,
    runtime: OpenRuntime,
    host: ResearchHost,
    cursor: CursorFile,
    slots: SlotLedger,
    mode: ProductRunMode,
    control_fenced: bool,
    command_stream: bool, // opt-in process policy, never inherited by an interactive session
    interactive_terminal: bool, // attached by the console, never persisted or inherited
    _writer_lock: File,
    player_silent_control: bool,
    repair_once: bool,
    pause_signal: PauseSignal,
    // Only a running console has transient attention judgments. On cold
    // return treat all retained speech as potentially requiring a reply.
    aside_receipts: Option<std::collections::BTreeSet<String>>,
}

pub fn init_session(root: impl AsRef<Path>) -> Result<Value> {
    init_session_for_world(root, PRODUCT_WORLD_ID)
}

pub fn init_session_for_world(root: impl AsRef<Path>, world_id: &str) -> Result<Value> {
    init_fixture(root.as_ref(), ProductWorldFixture::for_world_id(world_id)?)
}

fn init_fixture(root: &Path, fixture: ProductWorldFixture) -> Result<Value> {
    init_fixture_with_config(root, fixture, None)
}

fn init_fixture_with_config(
    root: &Path,
    fixture: ProductWorldFixture,
    config: Option<&Path>,
) -> Result<Value> {
    let session_id = make_session_id(root)?;
    if config.is_some() {
        // Check the selected material and new session ID before creating a
        // save. Opening still runs the ordinary checks against stored state.
        ProductRunMode::from_config(config, &fixture.open_pack().digest, &session_id, false)?;
    }
    ensure_empty_directory(root)?;
    fs::create_dir_all(root.join(EVIDENCE_DIR)).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let meta = SessionMeta {
        schema_version: PRODUCT_SESSION_SCHEMA.into(),
        session_id: session_id.clone(),
        branch_id: PRODUCT_BRANCH_ID.into(),
        world_id: fixture.world_id().into(),
        pack_digest: fixture.open_pack().digest.clone(),
        seed_mode: PRODUCT_SEED_MODE.into(),
        matched_study: None,
    };
    fixture.save_origin(root)?;
    let mut runtime = OpenRuntime::create_with_branch(
        root.join(OPEN_DB),
        fixture.open_pack().clone(),
        PRODUCT_BRANCH_ID,
    )?;
    let seed = seed_open_runtime(&mut runtime, &fixture)?;
    let _host = ResearchHost::create_ledger(
        root.join(RESEARCH_DB),
        fixture.research_pack().clone(),
        PRODUCT_BRANCH_ID,
        &session_id,
    )?;
    write_json(
        &root.join(CURSOR_FILE),
        &CursorFile {
            schema_version: "realworld-demo.cursor/1".into(),
            next_step: 0,
            paused: false,
            clean_stop: false,
            pending_interpretation: false,
        },
    )?;
    let slots = SlotLedger::fresh();
    write_json(&root.join(SLOT_FILE), &slots)?;
    write_json(&root.join(LIVE_LEDGER_FILE), &slots)?;
    write_json(
        &root.join("world.json"),
        &json!({
            "schema_version": "realworld-demo.world/1",
            "mode": PRODUCT_SEED_MODE,
            "world_id": fixture.world_id(),
            "branch_id": PRODUCT_BRANCH_ID,
            "pack_digest": fixture.open_pack().digest,
            "public_material": fixture.public_material(),
            "unsupported": fixture.unsupported(),
        }),
    )?;
    write_json(&root.join("seed.json"), &seed)?;
    write_json_atomically(&root.join(META_FILE), &meta)?;
    Ok(json!({
        "status": "initialized",
        "mode": PRODUCT_SEED_MODE,
        "world_id": fixture.world_id(),
        "branch_id": PRODUCT_BRANCH_ID,
        "session_id": session_id,
        "open_db": OPEN_DB,
        "research_db": RESEARCH_DB,
    }))
}

/// Normalize one product CLI input line.
///
/// Windows text pipelines and editors routinely prefix the first line of a
/// script with a UTF-8 byte-order mark (`U+FEFF`). That code point is *not*
/// Unicode whitespace, so `str::trim` keeps it, `strip_prefix('/')` then fails,
/// and the whole line silently falls through to the natural-language path: a
/// piped `/resume` became "the player said /resume", which the paused world
/// correctly refused with `WRITER_NOT_ACTIVE`. Stripping the mark here keeps
/// command parsing identical to what a human typed, without touching any
/// pause/resume authority check.
fn normalize_input_line(line: &str) -> &str {
    line.trim_start_matches(|value: char| value == '\u{feff}' || value.is_whitespace())
        .trim_end()
}

impl ProductSession {
    // Same reasoning as `ProductRunMode::from_config`: `PRODUCT_MAX_LIVE_SLOTS`
    // is the `u64::MAX` "no product cap" sentinel, so the upper-bound check is
    // false by construction but correct if the sentinel is ever lowered.
    pub fn open(root: impl AsRef<Path>, config: Option<&Path>) -> Result<Self> {
        Self::open_inner(root.as_ref(), config, None)
    }

    #[allow(clippy::absurd_extreme_comparisons)]
    fn open_inner(
        root: &Path,
        config: Option<&Path>,
        study: Option<(&str, ProductRunMode, u64)>,
    ) -> Result<Self> {
        let root = root.to_path_buf();
        let meta: SessionMeta = read_json(&root.join(META_FILE))?;
        if meta.schema_version != PRODUCT_SESSION_SCHEMA || meta.branch_id.is_empty() {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        if meta.matched_study.as_deref() != study.as_ref().map(|(id, _, _)| *id) {
            return Err(Error::new("OPEN_BLOCKED"));
        }
        let writer_lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(WRITER_LOCK_FILE))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        writer_lock
            .try_lock()
            .map_err(|_| Error::new("WRITER_NOT_ACTIVE"))?;
        let fixture = ProductWorldFixture::resolve(&root, &meta.world_id, &meta.pack_digest)?;
        let mut cursor: CursorFile = read_json(&root.join(CURSOR_FILE))?;
        let mut slots: SlotLedger = read_json(&root.join(SLOT_FILE))?;
        slots.check_cast_slots(&fixture, &meta.session_id)?;
        let mode = match study {
            Some((_, mode, limit)) => {
                slots.max_slots = slots.max_slots.min(limit);
                mode
            }
            None => ProductRunMode::from_config(
                config,
                &meta.pack_digest,
                &meta.session_id,
                !slots.inherited_live_approvals.is_empty(),
            )?,
        };
        let approval_id = match &mode {
            ProductRunMode::OfflineFixture => None,
            ProductRunMode::Live(config) => Some(config.approval.approval_id.as_str()),
        };
        slots.check_live_binding(approval_id)?;
        if let ProductRunMode::Live(config) = &mode {
            // Historical live sessions still require a trustworthy profile binding.
            let profile_matches = match &slots.live_profile_digest {
                Some(digest) => digest == &config.approval.provider_profile_digest,
                None => slots.live_binding.is_none() && !slots.has_legacy_live_slots(),
            };
            if !profile_matches {
                return Err(Error::new("LIVE_AUTH_BLOCKED"));
            }
        }
        if slots.max_slots == 0 || slots.max_slots > PRODUCT_MAX_LIVE_SLOTS {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if mode.max_slots() == 0 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        // The slot ledger owns allocated step identities. A cursor left behind
        // by an interrupted publication must never permit an old slot to be
        // overwritten or its provider outcome to be retried.
        for slot in slots.slots.values_mut() {
            let next_step = slot
                .step_index
                .checked_add(1)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            cursor.next_step = cursor.next_step.max(next_step);
            if slot.state == "in_flight" {
                slot.state = "unknown".into();
                slot.error = Some("OPEN_BLOCKED: prior provider outcome is unknown".into());
            }
        }
        let (runtime, host, recovery) = session_lifecycle::open_writers(&root, &meta, &fixture)?;
        if let ProductRunMode::Live(config) = &mode {
            if slots.live_binding.is_none() && !slots.has_legacy_live_slots() {
                slots.live_reservation_base = host.reserved_provider_call_count()?;
            }
            slots.live_binding = Some(config.approval.approval_id.clone());
            slots.live_profile_digest = Some(config.approval.provider_profile_digest.clone());
            slots.max_slots = slots.max_slots.min(mode.max_slots());
        }
        let mut session = Self {
            root,
            meta,
            fixture,
            runtime,
            host,
            cursor,
            slots,
            mode,
            control_fenced: false,
            command_stream: false,
            interactive_terminal: false,
            _writer_lock: writer_lock,
            player_silent_control: false,
            repair_once: false,
            pause_signal: PauseSignal::default(),
            aside_receipts: None,
        };
        session.finish_lifecycle_open(recovery)?;
        Ok(session)
    }

    pub fn banner(&self) -> Value {
        let mut banner = json!({
            "mode": self.mode.label(),
            "model": self.mode.model_label(),
            "world_id": self.meta.world_id,
            "branch_id": self.meta.branch_id,
            "player_identity": product_player_identity(&self.meta.session_id),
            "prompt_layout": self.mode.prompt_layout(),
            "player_input": "直接描述你想做的事。/say 只说话，wait 5s 只等待。离线模拟不推断陌生行为。",
            "commands": ["/look", "/step", "/wait", "/say <text>", "/pause", "/resume", "/status", "/quit", "/fork <dir>"],
            "notice": if self.mode.label() == "LIVE" { "LIVE 仅因显式有效 A3/A4 配置启用" } else { "OFFLINE_FIXTURE；没有真实 POST" },
        });
        if let Some(role) = self.fixture.player_role() {
            banner["entry"] = json!(format!(
                "你是{}（{}）。输入 /recall 可回想过往，接下来怎么做由你决定。",
                role["name"].as_str().unwrap_or_default(),
                role["role"].as_str().unwrap_or_default()
            ));
            banner["player_role"] = role;
        }
        banner
    }

    fn player_identity(&self) -> String {
        product_player_identity(&self.meta.session_id)
    }

    pub fn handle_line(&mut self, line: &str) -> String {
        self.handle_line_with_error(line).0
    }

    fn handle_line_with_error(&mut self, line: &str) -> (String, Option<Error>) {
        let (output, error, _) = self.handle_console_line(line);
        (output, error)
    }

    // The interactive host needs the structured outcome, not the rendered line
    // or a guess based only on the input verb. Other drivers ignore the effect.
    fn handle_console_line(&mut self, line: &str) -> (String, Option<Error>, ResponseWindow) {
        let input = normalize_input_line(line);
        if let Err(error) = append_transcript(&self.root.join(TRANSCRIPT_FILE), "input", input) {
            return (
                format!("ERROR {}", error.code()),
                Some(error),
                ResponseWindow::Unchanged,
            );
        }
        let (output, error) = match self.dispatch(input) {
            Ok(value) => (value, None),
            Err(error) => (json!({"error": error.code()}), Some(error)),
        };
        let rendered = serde_json::to_string_pretty(&output)
            .unwrap_or_else(|_| "{\"error\":\"SERIALIZE_ERROR\"}".into());
        if let Err(error) = append_transcript(&self.root.join(TRANSCRIPT_FILE), "output", &rendered)
            && self.command_stream
        {
            return (
                format!("ERROR {}", error.code()),
                Some(error),
                ResponseWindow::Unchanged,
            );
        }
        let response_window =
            if matches!(input.split_whitespace().next(), Some("/step" | "/silent"))
                && output["receipts"]
                    .as_array()
                    .is_some_and(|rows| self.asides_only(rows.iter().filter_map(Value::as_str)))
            {
                ResponseWindow::Unchanged
            } else if error.is_none() {
                response_window_after_line(input, &output)
            } else {
                ResponseWindow::Unchanged
            };
        if let Some(hint) = output["command_usage"]
            .as_str()
            .or_else(|| output["wait_duration_usage"].as_str())
        {
            return (hint.into(), None, response_window);
        }
        if !self.command_stream && error.is_none() {
            return match self.ordinary_line(input, &output) {
                Ok(text) => (text, None, response_window),
                Err(e) => (
                    format!("无法确认可见结果：{}", e.code()),
                    Some(e),
                    ResponseWindow::Await,
                ),
            };
        }
        (
            render_console_output(self.fixture.player_vocabulary(), input, &output),
            error,
            response_window,
        )
    }

    fn dispatch(&mut self, input: &str) -> Result<Value> {
        let input = normalize_input_line(input);
        let output = self.dispatch_line(input)?;
        if output.get("player_action").is_some() {
            let pending = matches!(
                response_window_after_line(input, &output),
                ResponseWindow::Await
            );
            if pending != self.cursor.pending_interpretation {
                self.cursor.pending_interpretation = pending;
                // Do not turn an already committed reply into an apparent
                // failure. A stale hold after a crash is conservative; lifecycle
                // publication also flushes the cleared flag.
                if pending {
                    write_json_atomically(&self.root.join(CURSOR_FILE), &self.cursor)?;
                }
            }
        }
        Ok(output)
    }

    fn dispatch_line(&mut self, input: &str) -> Result<Value> {
        if input.is_empty() {
            return Ok(json!({"status": "ignored_empty_input"}));
        }
        if self.control_fenced && !matches!(input, "/status" | "/help") {
            return Err(Error::new("OPEN_BLOCKED"));
        }
        if let Some(command) = input.strip_prefix('/') {
            let mut parts = command.splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or_default();
            let argument = parts.next().unwrap_or_default().trim();
            if !self.command_stream
                && matches!(name, "pause" | "resume" | "quit")
                && !argument.is_empty()
            {
                return Err(Error::new("UNSUPPORTED"));
            }
            let result = match name {
                "look" => self.look(),
                "evidence" if argument.is_empty() => self.scene_evidence(),
                "recall" if argument.is_empty() => self.fixture.recall(),
                "wait"
                    if self.ordinary_offline_terminal()
                        && player_input::is_exact_duration(argument) =>
                {
                    let duration = argument.split_whitespace().collect::<Vec<_>>().join(" ");
                    Ok(json!({
                        "status": "no_advance",
                        "wait_duration_usage": format!(
                            "未推进。/wait 让角色行动一轮；精确等待请输入 wait {duration}（不加斜杠）。"
                        )
                    }))
                }
                "wait" if self.ordinary_offline_terminal() && !argument.is_empty() => Ok(json!({
                    "status": "no_advance",
                    "command_usage": "未推进。/wait 不接受参数；要让角色行动一轮，请只输入 /wait。",
                })),
                "wait" => self.wait_round(),
                "step" if self.ordinary_offline_terminal() && !argument.is_empty() => Ok(json!({
                    "status": "no_advance",
                    "command_usage": "未推进。/step 不接受参数；请输入 /step。",
                })),
                "step" | "silent"
                    if name == "step" || (!self.command_stream && argument.is_empty()) =>
                {
                    if name == "silent" {
                        self.ensure_running()?;
                    }
                    self.advance(1).and_then(|frame| {
                        serde_json::to_value(frame).map_err(|_| Error::new("SERIALIZE_ERROR"))
                    })
                }
                "say" => self.player_speech(argument),
                "whisper" if self.allows_directed_speech() => self.player_whisper(input, argument),
                "reply" if self.allows_directed_speech() => self.player_reply(input, argument),
                "aside" if self.allows_directed_speech() => self.player_aside(input, argument),
                "pause" => self.pause(),
                "resume" => {
                    let result = self.resume();
                    if result.is_ok() {
                        self.pause_signal = PauseSignal::default();
                    }
                    result
                }
                "status" => self.status(),
                "quit" => self.quit(),
                "fork" => self.fork(argument),
                "help" => Ok(self.banner()),
                _ => Err(Error::new("UNSUPPORTED")),
            };
            if matches!(name, "pause" | "resume" | "quit") && result.is_err() {
                self.control_fenced = true;
            }
            return result;
        }
        self.player_action_or_speech(input)
    }

    /// Create a sibling product session from one verified common-history
    /// checkpoint.  ResearchHost owns the research lineage fork and
    /// OpenRuntime owns the semantic projection fork; the child receives both
    /// authorities before it is exposed as a playable session.
    fn fork(&mut self, argument: &str) -> Result<Value> {
        self.ensure_running()?;
        let target = PathBuf::from(argument.trim());
        if argument.trim().is_empty() {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        ProductWorldFixture::resolve(&self.root, &self.meta.world_id, &self.meta.pack_digest)?;
        ensure_empty_directory(&target)?;
        fs::create_dir_all(target.join(EVIDENCE_DIR)).map_err(|_| Error::new("STORAGE_ERROR"))?;

        let checkpoint = self.host.checkpoint()?;
        let parent_projection = self.runtime.projection()?;
        let branch_digest = format!(
            "{:x}",
            base16ct::HexDisplay(&Sha256::digest(
                format!(
                    "product-fork:{}:{}:{}",
                    self.meta.session_id,
                    self.meta.branch_id,
                    target.display()
                )
                .as_bytes(),
            ))
        );
        let branch_id = format!("{}-fork-{}", self.meta.branch_id, &branch_digest[..16]);
        let branch_ref = self.host.fork_at(
            &checkpoint,
            &branch_id,
            "RealWorld product /fork common history",
        )?;
        let _child_runtime = OpenRuntime::create_fork_from_projection(
            target.join(OPEN_DB),
            self.fixture.open_pack().clone(),
            &parent_projection,
            &branch_id,
            &checkpoint.checkpoint_id,
        )?;
        fs::copy(&branch_ref.target_path, target.join(RESEARCH_DB))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;

        let child_session_id = make_session_id(&target)?;
        let child_meta = SessionMeta {
            schema_version: PRODUCT_SESSION_SCHEMA.into(),
            session_id: child_session_id.clone(),
            branch_id: branch_id.clone(),
            world_id: self.meta.world_id.clone(),
            pack_digest: self.meta.pack_digest.clone(),
            seed_mode: self.meta.seed_mode.clone(),
            matched_study: None,
        };
        self.fixture.save_origin(&target)?;
        write_json(
            &target.join(CURSOR_FILE),
            &CursorFile {
                schema_version: "realworld-demo.cursor/1".into(),
                next_step: self.cursor.next_step,
                paused: false,
                clean_stop: false,
                pending_interpretation: self.cursor.pending_interpretation,
            },
        )?;
        let child_slots = self.slots.fork_child();
        write_json(&target.join(SLOT_FILE), &child_slots)?;
        write_json(&target.join(LIVE_LEDGER_FILE), &child_slots)?;
        write_json(
            &target.join("world.json"),
            &json!({
                "schema_version": "realworld-demo.world/1",
                "mode": PRODUCT_SEED_MODE,
                "world_id": self.fixture.world_id(),
                "branch_id": branch_id,
                "pack_digest": self.fixture.open_pack().digest,
                "public_material": self.fixture.public_material(),
                "fork_origin": {
                    "source_session_id": self.meta.session_id,
                    "source_branch_id": self.meta.branch_id,
                    "source_checkpoint_id": checkpoint.checkpoint_id,
                    "source_open_seq": parent_projection.seq,
                    "source_open_head_digest": parent_projection.head_digest,
                },
                "unsupported": self.fixture.unsupported(),
            }),
        )?;
        write_json(
            &target.join("seed.json"),
            &json!({
                "status": "forked",
                "world_id": self.fixture.world_id(),
                "branch_id": child_meta.branch_id,
                "source_checkpoint_id": checkpoint.checkpoint_id,
                "source_research_origin_digest": branch_ref.origin_digest,
                "source_open_seq": parent_projection.seq,
            }),
        )?;
        write_json_atomically(&target.join(META_FILE), &child_meta)?;
        Ok(json!({
            "status": "forked",
            "target": target,
            "session_id": child_session_id,
            "requires_new_live_approval": !child_slots.inherited_live_approvals.is_empty(),
            "world_id": self.fixture.world_id(),
            "branch_id": child_meta.branch_id,
            "source_branch_id": self.meta.branch_id,
            "source_checkpoint_id": checkpoint.checkpoint_id,
            "common_history_open_seq": parent_projection.seq,
            "common_history_open_head_digest": parent_projection.head_digest,
            "source_research_origin_digest": branch_ref.origin_digest,
        }))
    }

    fn enact_rule(&mut self, scope: &str, source: &str, text: &str) -> Result<Value> {
        self.ensure_running()?;
        if !matches!(self.mode, ProductRunMode::OfflineFixture)
            || self.slots.live_binding.is_some()
            || !self.slots.inherited_live_approvals.is_empty()
            || self.slots.has_legacy_live_slots()
            || self.slots.attempted_count() != 0
        {
            return Err(Error::new("LIVE_AUTH_BLOCKED"));
        }
        if !self.fixture.location_ids().contains(&scope) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let result = self.runtime.enact_local_rule(scope, source, text)?;
        let event = result.event.ok_or_else(|| Error::new("OPEN_BLOCKED"))?;
        Ok(
            json!({"status":"enacted","mode":"HOST_AUTHORED/NOT_LIVE","scope_ref":scope,
                  "event_id":event.event_id,"event_digest":event.event_digest,"idempotent":event.idempotent_replay}),
        )
    }

    fn look(&self) -> Result<Value> {
        let view = read_product_player(&self.runtime, &self.fixture)?;
        Ok(json!({
            "mode": self.mode.label(),
            "view": view,
            "private_npc_material": "not exposed",
        }))
    }

    fn ordinary_quoted_exit(
        &self,
        text: &str,
        vocabulary: PlayerVocabulary<'_>,
    ) -> Result<Option<PlayerIntentEnvelope>> {
        if !matches!(self.mode, ProductRunMode::OfflineFixture)
            || self.command_stream
            || self.meta.matched_study.is_some()
            || self.player_silent_control
            || !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
        {
            return Ok(None);
        }
        let Some(label) = player_input::quoted_exit_label(text) else {
            return Ok(None);
        };
        let view = read_product_player(&self.runtime, &self.fixture)?;
        let exits = view
            .reachable_location_ids
            .iter()
            .filter_map(|id| vocabulary.location_name(id).map(|name| (id.as_str(), name)));
        player_input::unique_quoted_exit(label, exits)
            .map(|id| player_input::verified_literal_exit(text, id))
            .transpose()
    }

    fn player_action_or_speech(&mut self, text: &str) -> Result<Value> {
        self.ensure_running()?;
        let mut vocabulary = self.fixture.player_vocabulary();
        if let Some(literal) = self.ordinary_quoted_exit(text, vocabulary)? {
            return self.player_model_action(literal);
        }
        let scene;
        if matches!(&self.mode, ProductRunMode::OfflineFixture)
            && !self.command_stream
            && self.meta.matched_study.is_none()
            && !self.player_silent_control
            && let Some(label) = vocabulary.reviewed_transfer_label(text)
        {
            scene = self.scene()?;
            // Scene inventory is joined to this actor's current custody and
            // its own receipts. An originally held unit keeps its scoped
            // authored name; a delivered item without that name already
            // appears as its exact identifier. Do not resolve unknown IDs.
            let mut received = scene.held.iter().filter_map(|(id, _)| {
                (id == label && vocabulary.item_name(id).is_none()).then_some(id.as_str())
            });
            let first = received.next();
            if received.next().is_none() {
                let scoped = vocabulary.with_offline_reviewed_transfer(first);
                if let Some((item, recipient)) = scoped.reviewed_transfer_match(text)
                    && scene.held.iter().any(|(id, _)| id == item)
                {
                    // Only suggest a direct offline handoff to a current
                    // listener, whether the player started with the item or
                    // received it later. This is not a world-distance rule.
                    if self
                        .player_local_listeners()?
                        .iter()
                        .any(|id| id == recipient)
                    {
                        vocabulary = scoped;
                    }
                }
            }
        }
        // The full inventory label is useful only while this exact prop is
        // still in the player's existing receipt-backed current inventory.
        let paper = crate::product_world::ARCHIVE_PAPER_ID;
        if self.ordinary_archive_paper()
            && let Some(label) = player_input::inspection_label(text)
            && vocabulary.item_name(paper) == Some(label)
            && self.scene()?.held.iter().any(|(id, _)| id == paper)
        {
            vocabulary = vocabulary.with_offline_held_archive_paper();
        }
        match player_input::classify(vocabulary, text)? {
            PlayerInput::Action { label, intent } => {
                // Allocate only for a new intentional submission. An internal retry
                // must retain this occurrence, never silently allocate a new one.
                let occurrence = self.runtime.allocate_product_input_occurrence()?;
                let intent = player_input::bind_typed_occurrence(
                    &self.meta.session_id,
                    &occurrence,
                    intent,
                )?;
                self.player_typed_action(text, label, intent)
            }
            PlayerInput::Clarify { prompt } => Ok(json!({
                "mode": self.mode.label(),
                "player_action": "CLARIFY",
                "prompt": prompt,
                "player_view": read_product_player(&self.runtime, &self.fixture)?,
            })),
            PlayerInput::Model(plan) => self.player_model_action(plan),
        }
    }

    fn player_typed_action(
        &mut self,
        command_text: &str,
        label: &str,
        intent: ActionIntent,
    ) -> Result<Value> {
        let submission = self
            .runtime
            .submit_new_player_input(command_text, intent.clone())?;
        let execution = self
            .runtime
            .research_action_intent_execution(&intent.intent_id)?;
        let projection = self.runtime.projection()?;
        let execution_summary = player_input::typed_execution_summary(&intent, execution.as_ref());
        self.publish_reporting_ledger();
        Ok(json!({
            "mode": self.mode.label(),
            "player_identity": self.player_identity(),
            "player_action": label,
            "status": format!("{:?}", submission.status),
            "event_id": submission.event.map(|event| event.event_id),
            "intent_id": intent.intent_id,
            "intent": {
                "original_text": command_text,
                "goal": command_text,
                "conditions": [],
                "steps": intent.steps,
            },
            "execution": execution,
            "execution_summary": execution_summary,
            "sim_time_ms": projection.sim_time_ms,
            "player_view": read_product_player(&self.runtime, &self.fixture)?,
        }))
    }

    fn player_speech(&mut self, text: &str) -> Result<Value> {
        self.ensure_running()?;
        if text.is_empty() || text.len() > 1024 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let recipients = self.player_local_listeners()?;
        self.submit_player_speech(text, text, "speech", recipients)
    }

    fn player_local_listeners(&self) -> Result<Vec<String>> {
        let player_view = read_product_player(&self.runtime, &self.fixture)?;
        crate::product_view::listeners(&self.runtime.projection()?, &self.fixture, &player_view)
    }

    fn submit_player_speech(
        &mut self,
        command: &str,
        text: &str,
        channel: &str,
        recipients: Vec<String>,
    ) -> Result<Value> {
        validate_product_communication(
            &self.runtime,
            &self.fixture,
            "player",
            channel,
            &recipients,
        )?;
        let digest = format!(
            "{:x}",
            base16ct::HexDisplay(&Sha256::digest(command.as_bytes()))
        );
        let intent = ActionIntent::with_id(
            format!("product-player-intent-{digest}"),
            vec![ActionStep {
                step_id: format!("product-player-step-{digest}"),
                depends_on: Vec::new(),
                action: Action::Communicate {
                    recipient_ids: recipients.clone(),
                    channel: channel.into(),
                    speech_text: text.into(),
                },
            }],
        )?;
        let submission = self.runtime.product_submit_player_action(command, intent)?;
        self.publish_reporting_ledger();
        let view = read_product_player(&self.runtime, &self.fixture)?;
        Ok(json!({
            "mode": self.mode.label(),
            "player_identity": self.player_identity(),
            "player_action": "COMMUNICATE",
            "recipients": recipients,
            "status": format!("{:?}", submission.status),
            "event_id": submission.event.map(|event| event.event_id),
            "player_view": view,
        }))
    }

    /// Let the model interpret a non-command player utterance.  The model is
    /// given only the player's public topology and receipt-backed observations;
    /// the resulting typed intent still crosses the same OpenProposal and
    /// authoritative reducer path as an explicit command.
    fn player_model_action(&mut self, bounded_intent: PlayerIntentEnvelope) -> Result<Value> {
        self.ensure_running()?;
        if self.remaining_slots()? == 0 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let text = bounded_intent.original_text();
        let sources = if self.meta.matched_study.is_none() && !self.player_silent_control {
            crate::product_view::player_sources(&self.runtime, &self.fixture, Some(text))
        } else {
            product_player_sources(&self.runtime, &self.fixture)
        }
        .map_err(|error| {
            if error.code() == "STORAGE_ERROR" {
                Error::new("PLAYER_SOURCES_STORAGE_ERROR")
            } else {
                error
            }
        })?;
        let player_view = sources.view.clone();
        let recipients = sources.listeners.clone();
        if !recipients.is_empty() {
            validate_product_communication(
                &self.runtime,
                &self.fixture,
                "player",
                "speech",
                &recipients,
            )
            .map_err(|error| {
                if error.code() == "STORAGE_ERROR" {
                    Error::new("PLAYER_RECIPIENT_VALIDATION_STORAGE_ERROR")
                } else {
                    error
                }
            })?;
        }

        let step_index = self.allocate_step()?;
        let round = (step_index / self.fixture.research_pack().npc_ids.len()) as u64;
        let player_identity = self.player_identity();
        let job_id = format!(
            "product-demo-{}-player-r{}-s{}",
            self.meta.session_id, round, step_index
        );
        let slot_id = format!("product-player-slot-r{}-s{}", round, step_index);
        let identity = ProductActorCallIdentity {
            session_id: self.meta.session_id.clone(),
            branch_id: self.meta.branch_id.clone(),
            round,
            actor_id: "player".into(),
            step_index,
            job_id: job_id.clone(),
            slot_id: slot_id.clone(),
        };
        self.slots.slots.insert(
            slot_id.clone(),
            SlotRecord {
                scheduled: false,
                state: "in_flight".into(),
                // The runtime principal is deliberately the literal player
                // actor.  `player_identity` is a separate stable product
                // identity and must never masquerade as an NPC actor id.
                actor_id: PRODUCT_PLAYER_RUNTIME_PRINCIPAL.into(),
                job_id,
                step_index,
                call_id: None,
                provider_mode: Some(self.mode.label().into()),
                summary_digest: None,
                external_request: false,
                error: None,
                nonce: Some(format!("product-live-{}-{}", self.meta.session_id, slot_id)),
                request_digest: None,
                response_digest: None,
                provider_request_id: None,
                reported_model: None,
                authority_event_id: None,
                authority_status: None,
                execution_status: None,
            },
        );
        self.persist_cursor_and_slots().map_err(|error| {
            if error.code() == "STORAGE_ERROR" {
                Error::new("PLAYER_SLOT_PERSIST_STORAGE_ERROR")
            } else {
                error
            }
        })?;
        let product_actor_state = build_product_actor_state(
            &self.runtime,
            &self.fixture,
            PRODUCT_PLAYER_RUNTIME_PRINCIPAL,
            &player_view,
            Some(text),
        )
        .map_err(|error| {
            if error.code() == "STORAGE_ERROR" {
                Error::new("PLAYER_STATE_BUILD_STORAGE_ERROR")
            } else {
                error
            }
        })?;
        let mut product_actor_state = product_actor_state;
        if self.meta.matched_study.is_none() {
            product_actor_state["ordinary_play"] =
                crate::product_view::witnessed_state(&self.runtime, &player_view, &recipients)?;
        }
        product_actor_state["player_identity"] = json!(player_identity);
        product_actor_state["player_intent"] =
            serde_json::to_value(&bounded_intent).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let mode = self.mode.clone();
        let evidence_dir = self.root.join(EVIDENCE_DIR);
        let material_digest = self.meta.pack_digest.clone();
        let mut model_decision = Value::Null;
        let live_call_limit = self.live_reservation_limit();
        let result = run_product_actor_step_with_layout(
            &mut self.runtime,
            &mut self.host,
            &identity,
            ProductActorCallContext {
                material_digest: &material_digest,
                authoritative_public_sources: &sources.authoritative_public_sources,
                scoped_sources: &sources.scoped_sources,
                product_actor_state: &product_actor_state,
                communication_recipient_ids: &recipients,
                mind_receipt_refs: &[],
                max_tokens: mode.max_tokens(),
            },
            mode.provider_wire(),
            live_call_limit,
            Some(&self.pause_signal.0),
            |step, actor_id, pending, request, reservation, host| {
                let exchange = provider_exchange(
                    &mode,
                    &evidence_dir,
                    &player_view,
                    step,
                    actor_id,
                    pending,
                    request,
                    reservation,
                    host,
                )?;
                model_decision =
                    parse_json_persisted(&exchange.result.content_bytes).unwrap_or(Value::Null);
                Ok(exchange)
            },
        );
        match result {
            Ok(summary) => {
                let summary_digest = digest_json(&summary)?;
                if let Some(slot) = self.slots.slots.get_mut(&slot_id) {
                    slot.state = "consumed".into();
                    slot.call_id = Some(summary.call_id.clone());
                    slot.provider_mode = Some(summary.provider_mode.clone());
                    slot.summary_digest = Some(summary_digest);
                    slot.external_request = summary.external_request;
                    slot.request_digest = Some(summary.provider_request_digest.clone());
                    slot.response_digest = Some(summary.raw_body_digest.clone());
                    slot.provider_request_id = Some(summary.provider_request_id.clone());
                    slot.reported_model = Some(summary.reported_model.clone());
                }
                if summary.external_request {
                    self.slots.real_post_count = self.slots.real_post_count.saturating_add(1);
                }

                // The normalized model result is the sole authority input for
                // this path.  The bounded player intent remains request
                // context and is returned for audit/UI purposes; it is not
                // submitted a second time by the host.
                let authority = summary.authority.clone();
                let execution = authority
                    .as_ref()
                    .filter(|item| !item.intent_id.is_empty())
                    .map(|item| {
                        self.runtime
                            .research_action_intent_execution(&item.intent_id)
                    })
                    .transpose()?
                    .flatten();
                if let Some(slot) = self.slots.slots.get_mut(&slot_id) {
                    slot.authority_event_id =
                        authority.as_ref().and_then(|item| item.event_id.clone());
                    slot.authority_status = authority
                        .as_ref()
                        .map(|item| item.submission_status.clone());
                    slot.execution_status = authority
                        .as_ref()
                        .and_then(|item| item.execution_status.clone());
                }
                self.persist_cursor_and_slots()?;
                append_jsonl(
                    &self.root.join(TRACE_FILE),
                    &json!({
                        "kind": "product_player_model_step",
                        "input": text,
                        "player_identity": player_identity.clone(),
                        "intent": bounded_intent.clone(),
                        "model_decision": model_decision.clone(),
                        "summary": summary.clone(),
                        "authority": authority.clone(),
                        "execution": execution.clone(),
                    }),
                )?;
                let notices = if summary.decision["kind"] == "open_proposal"
                    && let Some(item) = &authority
                    && item.authority_status == "accepted"
                    && let Some(id) = &item.event_id
                {
                    semantic_display::witnessed_fact_notices(&self.runtime, id)?
                } else {
                    Vec::new()
                };
                let execution_summary = bounded_intent.execution_summary(execution.as_ref());
                Ok(json!({
                    "mode": self.mode.label(),
                    "player_identity": self.player_identity(),
                    "player_action": "MODEL_PROPOSED",
                    "input": text,
                    "decision": summary.decision.clone(),
                    "player_fact_notices": notices,
                    "model_decision": model_decision,
                    "intent": bounded_intent,
                    "authority": authority,
                    "execution": execution,
                    "execution_summary": execution_summary,
                    "real_model_call": summary.real_model_call,
                    "event_id": authority.as_ref().and_then(|item| item.event_id.clone()),
                    "player_view": read_product_player(&self.runtime, &self.fixture)?,
                    "real_post_count": self.slots.real_post_count,
                    "http_response_count": self.host.http_response_count()?,
                }))
            }
            Err(error) => {
                let failure = self.record_actor_failure(&slot_id, &player_identity, &error)?;
                if self.command_stream {
                    return Err(error);
                }
                Ok(json!({
                    "mode": self.mode.label(),
                    "player_identity": player_identity,
                    "player_action": "MODEL_PROPOSED",
                    "input": text,
                    "intent": bounded_intent,
                    "model_failure": failure,
                    "http_response_count": self.host.http_response_count()?,
                    "player_view": read_product_player(&self.runtime, &self.fixture)?,
                }))
            }
        }
    }

    fn wait_round(&mut self) -> Result<Value> {
        self.run_decisions(None)
    }

    fn npc_material(
        &self,
        actor: &str,
    ) -> Result<(crate::product_view::ProductActorSources, Value)> {
        let mind = self.runtime.mind_state(actor)?;
        let ordinary = self.meta.matched_study.is_none() && !self.player_silent_control;
        #[cfg(test)]
        let linked = ordinary && !consequence_tests::recall::BASELINE.get();
        #[cfg(not(test))]
        let linked = ordinary;
        let sources = if linked {
            crate::product_view::actor_sources(
                &self.runtime,
                &self.fixture,
                actor,
                Some(mind.as_ref().unwrap_or(&Value::Null)),
            )?
        } else {
            product_actor_sources(&self.runtime, &self.fixture, actor)?
        };
        let mut state = actor_state_with_mind(
            &self.runtime,
            &self.fixture,
            actor,
            &sources.view,
            None,
            mind,
        )?;
        if ordinary {
            crate::product_mind::continuity::add_context(&mut state)?;
        }
        Ok((sources, state))
    }

    fn run_decisions(&mut self, one: Option<&str>) -> Result<Value> {
        self.run_selected(one, false)
    }

    fn run_selected(&mut self, one: Option<&str>, scheduled: bool) -> Result<Value> {
        self.ensure_running()?;
        if self.remaining_slots()? == 0 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let round = (self.cursor.next_step / self.fixture.research_pack().npc_ids.len()) as u64;
        let before_seq = self.runtime.projection()?.seq;
        let mut actors = 0usize;
        let mut actor_outcomes = Vec::new();
        let actor_ids = self.fixture.research_pack().npc_ids.clone();
        for actor in actor_ids
            .iter()
            .map(String::as_str)
            .filter(|a| one.is_none_or(|id| id == *a))
        {
            if self.pause_signal.requested() {
                break;
            }
            if self.remaining_slots()? == 0 {
                if self.command_stream {
                    return Err(Error::new("LIMIT_REACHED"));
                }
                break;
            }
            let step_index = self.allocate_step()?;
            let job_id = format!(
                "product-demo-{}-r{}-s{}-{}",
                self.meta.session_id, round, step_index, actor
            );
            let slot_id = format!("product-slot-r{}-s{}-{}", round, step_index, actor);
            let identity = ProductActorCallIdentity {
                session_id: self.meta.session_id.clone(),
                branch_id: self.meta.branch_id.clone(),
                round,
                actor_id: actor.into(),
                step_index,
                job_id: job_id.clone(),
                slot_id: slot_id.clone(),
            };
            self.slots.slots.insert(
                slot_id.clone(),
                SlotRecord {
                    scheduled,
                    state: "in_flight".into(),
                    actor_id: actor.into(),
                    job_id,
                    step_index,
                    call_id: None,
                    provider_mode: Some(self.mode.label().into()),
                    summary_digest: None,
                    external_request: false,
                    error: None,
                    nonce: Some(format!("product-live-{}-{}", self.meta.session_id, slot_id)),
                    request_digest: None,
                    response_digest: None,
                    provider_request_id: None,
                    reported_model: None,
                    authority_event_id: None,
                    authority_status: None,
                    execution_status: None,
                },
            );
            self.persist_cursor_and_slots()?;
            let prepared = (|| {
                let (sources, mut product_actor_state) = self.npc_material(actor)?;
                let actor_view = sources.view.clone();
                let communication_recipient_ids = sources.listeners.clone();
                let mut mind_receipt_refs = Vec::new();
                if let Some(receipt) = actor_view.location_receipt.as_ref() {
                    mind_receipt_refs.push(receipt.receipt_id.clone());
                }
                for delivery in &actor_view.deliveries {
                    mind_receipt_refs.push(delivery.receipt.receipt_id.clone());
                }
                for message in &actor_view.received_messages {
                    if !mind_receipt_refs.contains(&message.receipt.receipt_id) {
                        mind_receipt_refs.push(message.receipt.receipt_id.clone());
                    }
                }
                for receipt in &actor_view.recent_action_receipts {
                    if !mind_receipt_refs.contains(&receipt.receipt_id) {
                        mind_receipt_refs.push(receipt.receipt_id.clone());
                    }
                }
                if self.meta.matched_study.is_none() && !self.player_silent_control {
                    product_actor_state["ordinary_play"] = crate::product_view::witnessed_state(
                        &self.runtime,
                        &actor_view,
                        &communication_recipient_ids,
                    )?;
                    if scheduled {
                        let state = self.runtime.projection()?;
                        let previous = state.availability.get(actor);
                        product_actor_state["ordinary_play"]["opportunity"] = json!({
                            "previous_due_ms": previous.and_then(|r|r.due_ms),
                            "new_receipt":previous.is_some_and(|r|r.notice_ms.is_some())
                        });
                    }
                    if self.aside_receipts.is_some()
                        && one.is_some()
                        && communication_recipient_ids.len() > 1
                        && communication_recipient_ids.iter().any(|id| id == "player")
                    {
                        product_actor_state["ordinary_play"]["group_speech"] = json!(true);
                    }
                }
                let mut scoped_sources = sources.scoped_sources.clone();
                if let Some(mind_source) =
                    actor_mind_source(&self.runtime, &AuthContext::Npc(actor.into()))?
                {
                    scoped_sources.push(mind_source);
                }
                Ok((
                    sources,
                    actor_view,
                    communication_recipient_ids,
                    mind_receipt_refs,
                    product_actor_state,
                    scoped_sources,
                ))
            })();
            let (
                sources,
                actor_view,
                communication_recipient_ids,
                mind_receipt_refs,
                product_actor_state,
                scoped_sources,
            ) = match prepared {
                Ok(value) => value,
                Err(error) => {
                    let actor_outcome = self.record_actor_failure(&slot_id, actor, &error)?;
                    if self.command_stream {
                        return Err(error);
                    }
                    actor_outcomes.push(actor_outcome);
                    actors += 1;
                    continue;
                }
            };
            let mode = self.mode.clone();
            let evidence_dir = self.root.join(EVIDENCE_DIR);
            let material_digest = self.meta.pack_digest.clone();
            let live_call_limit = self.live_reservation_limit();
            let player_silent_control = self.player_silent_control;
            let result =
                self.runtime
                    .with_scheduled_slot(scheduled.then(|| slot_id.clone()), |runtime| {
                        run_product_actor_step_with_layout(
                            runtime,
                            &mut self.host,
                            &identity,
                            ProductActorCallContext {
                                material_digest: &material_digest,
                                authoritative_public_sources: &sources.authoritative_public_sources,
                                scoped_sources: &scoped_sources,
                                product_actor_state: &product_actor_state,
                                communication_recipient_ids: &communication_recipient_ids,
                                mind_receipt_refs: &mind_receipt_refs,
                                max_tokens: mode.max_tokens(),
                            },
                            mode.provider_wire(),
                            live_call_limit,
                            Some(&self.pause_signal.0),
                            |step, actor_id, pending, request, reservation, host| {
                                provider_exchange_with_control(
                                    &mode,
                                    &evidence_dir,
                                    &actor_view,
                                    step,
                                    actor_id,
                                    pending,
                                    request,
                                    reservation,
                                    host,
                                    player_silent_control,
                                )
                            },
                        )
                    });
            match result {
                Ok(summary) => {
                    #[cfg(test)]
                    consequence_tests::cut("grant-before-slot");
                    let summary_digest = digest_json(&summary)?;
                    let authority = summary.authority.as_ref();
                    let effect_committed = authority
                        .is_some_and(|a| a.event_id.is_some() && a.authority_status == "accepted");
                    if let Some(slot) = self.slots.slots.get_mut(&slot_id) {
                        slot.state = "consumed".into();
                        slot.call_id = Some(summary.call_id.clone());
                        slot.provider_mode = Some(summary.provider_mode.clone());
                        slot.summary_digest = Some(summary_digest);
                        slot.external_request = summary.external_request;
                        slot.request_digest = Some(summary.provider_request_digest.clone());
                        slot.response_digest = Some(summary.raw_body_digest.clone());
                        slot.provider_request_id = Some(summary.provider_request_id.clone());
                        slot.reported_model = Some(summary.reported_model.clone());
                        slot.authority_event_id = authority.and_then(|item| item.event_id.clone());
                        slot.authority_status =
                            authority.map(|item| item.submission_status.clone());
                        slot.execution_status =
                            authority.and_then(|item| item.execution_status.clone());
                    }
                    if summary.external_request {
                        self.slots.real_post_count = self.slots.real_post_count.saturating_add(1);
                    }
                    self.persist_cursor_and_slots()?;
                    #[cfg(test)]
                    consequence_tests::cut("after-world");
                    if self.pause_signal.requested() {
                        break;
                    }
                    let mut mind_failure = None;
                    let mind_result =
                        match self.run_mind_interpretation(actor, step_index, effect_committed) {
                            Ok(result) => {
                                if result["reason"] == "call_budget_exhausted" {
                                    mind_failure = Some(Error::new("LIMIT_REACHED"));
                                }
                                result
                            }
                            Err(error) => {
                                append_jsonl(
                                    &self.root.join(TRACE_FILE),
                                    &json!({
                                        "kind": "product_mind_step_error",
                                        "actor_id": actor,
                                        "step_index": step_index,
                                        "error": error.code(),
                                        "world_action_already_committed": effect_committed,
                                        "recoverable_without_resend": true,
                                    }),
                                )?;
                                mind_failure = Some(error.clone());
                                json!({
                                    "status": "failed",
                                    "error": error.code(),
                                    "world_action_already_committed": effect_committed,
                                })
                            }
                        };
                    // Only this committed public utterance can be ambient.
                    // Never waive a previous receipt or an uncertain result.
                    if effect_committed
                        && mind_failure.is_none()
                        && summary.decision["kind"] == "speak"
                        && summary.decision["aside_to"].is_string()
                        && let Some(aside_receipts) = &mut self.aside_receipts
                        && let Some(event) = authority.and_then(|a| a.event_id.as_ref())
                    {
                        let projection = self.runtime.projection()?;
                        for receipt in projection.knowledge_receipts.values() {
                            if receipt.observer_id == "player" && &receipt.source_event_ref == event
                            {
                                aside_receipts.insert(receipt.receipt_id.clone());
                            }
                        }
                    }
                    let mut actor_outcome = json!({
                        "actor_id": summary.identity.actor_id.clone(),
                        "decision": summary.decision.clone(),
                        "provider_mode": summary.provider_mode.clone(),
                        "reported_model": summary.reported_model.clone(),
                        "authority": authority,
                        "mind_update": mind_result,
                        "mind_state_version": self
                            .runtime
                            .mind_state(actor)?
                            .and_then(|state| state["after_version"].as_str().map(str::to_owned)),
                    });
                    if scheduled && authority.is_some_and(|a| a.declined(&summary.decision)) {
                        actor_outcome["scheduled_yield"] = json!(true);
                    }
                    append_jsonl(
                        &self.root.join(TRACE_FILE),
                        &json!({"kind": "product_actor_step", "summary": summary}),
                    )?;
                    if self.player_silent_control
                        && mind_result["status"] != "committed"
                        && mind_result["reason"] != "no_receipt_backed_experience"
                    {
                        return Err(Error::new("OPEN_BLOCKED"));
                    }
                    actor_outcomes.push(actor_outcome);
                    actors += 1;
                    if self.command_stream
                        && let Some(error) = mind_failure
                    {
                        return Err(error);
                    }
                }
                Err(error) => {
                    actor_outcomes.push(self.record_actor_failure(&slot_id, actor, &error)?);
                    if self.command_stream {
                        return Err(error);
                    }
                    actors += 1;
                }
            }
        }
        let view = read_product_player(&self.runtime, &self.fixture)?;
        Ok(json!({
            "mode": self.mode.label(),
            "round": round,
            "actors_stepped": actors,
            "before_seq": before_seq,
            "player_view": view,
            "actor_outcomes": actor_outcomes,
            "researcher_trace": TRACE_FILE,
            "real_post_count": self.slots.real_post_count,
            "http_response_count": self.host.http_response_count()?,
        }))
    }

    /// Interpret the just-observed actor experience with the existing
    /// receipt-bound MindInterpreter seam.  This is deliberately after the
    /// world action: a rejection, transfer, message, or movement is itself
    /// durable experience that can change the next decision.
    fn run_mind_interpretation(
        &mut self,
        actor: &str,
        step_index: usize,
        effect_committed: bool,
    ) -> Result<Value> {
        match self.run_mind_interpretation_once(actor, step_index, 0, None) {
            Ok(value) => Ok(value),
            Err(error)
                if error.code() == "INVALID_SCHEMA"
                    || (!self.command_stream
                        && matches!(error.code(), "INVALID_REFERENCE" | "UNAUTHORIZED_SOURCE")) =>
            {
                let retry_reason = error.code().to_owned();
                if self.player_silent_control || !self.repair_once || self.pause_signal.requested()
                {
                    return Err(error);
                }
                append_jsonl(
                    &self.root.join(TRACE_FILE),
                    &json!({
                        "kind": "product_mind_schema_retry",
                        "actor_id": actor,
                        "step_index": step_index,
                        "first_error": retry_reason,
                        "attempt": 2,
                        "world_action_already_committed": effect_committed,
                        "recoverable_without_resend": true,
                    }),
                )?;
                let retry_instruction = format!(
                    "上一份心智输出未通过 {retry_reason} 校验。只根据本次上下文重新生成完整 JSON；必须逐字使用 context.product_mind_task.source_receipt_refs 中的 receipt ID，补齐 schema、actor_id、interpretation、beliefs、relationships、current_goal、completed_items、unresolved_questions、strategy、personality、source_receipt_refs，不能添加新事实。"
                );
                let mut value = self.run_mind_interpretation_once(
                    actor,
                    step_index,
                    1,
                    Some(&retry_instruction),
                )?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("recovery".into(), json!("controlled_schema_retry"));
                }
                Ok(value)
            }
            Err(error) => Err(error),
        }
    }

    fn run_mind_interpretation_once(
        &mut self,
        actor: &str,
        step_index: usize,
        attempt: usize,
        retry_instruction: Option<&str>,
    ) -> Result<Value> {
        if self.remaining_slots()? == 0 {
            return Ok(
                json!({"status": "skipped", "reason": "call_budget_exhausted", "actor_id": actor}),
            );
        }
        let (sources, mut actor_state) = self.npc_material(actor)?;
        let actor_view = sources.view.clone();
        let mut receipt_refs = Vec::new();
        let mut refs = Vec::new();
        let mut add_ref = |receipt_id: &str, event_id: &str| {
            if !receipt_id.is_empty()
                && !event_id.is_empty()
                && !receipt_refs.iter().any(|id: &String| id == receipt_id)
            {
                receipt_refs.push(receipt_id.to_owned());
                refs.push(ProductMindReceiptRef {
                    receipt_id: receipt_id.to_owned(),
                    event_id: event_id.to_owned(),
                });
            }
        };
        if let Some(receipt) = actor_view.location_receipt.as_ref() {
            add_ref(&receipt.receipt_id, &receipt.event_id);
        }
        for delivery in &actor_view.deliveries {
            add_ref(&delivery.receipt.receipt_id, &delivery.receipt.event_id);
        }
        for receipt in &actor_view.recent_action_receipts {
            add_ref(&receipt.receipt_id, &receipt.event_id);
        }
        for message in &actor_view.received_messages {
            add_ref(&message.receipt.receipt_id, &message.receipt.event_id);
        }
        if refs.is_empty() {
            return Ok(json!({
                "status": "skipped",
                "reason": "no_receipt_backed_experience",
                "actor_id": actor,
            }));
        }
        if let Some(instruction) = retry_instruction {
            actor_state["mind_retry_instruction"] = json!(instruction);
        }
        let job_id = format!(
            "product-mind-{}-s{}-{}{}",
            self.meta.session_id,
            step_index,
            actor,
            if attempt == 0 {
                String::new()
            } else {
                format!("-schema-retry-{attempt}")
            }
        );
        let material = ProductMindMaterial::from_receipts(
            &self.runtime,
            &AuthContext::Npc(actor.into()),
            ProductMindOrigin::ProviderOutcome,
            &refs,
        )?;
        let prepared = material.prepare(&self.runtime, &mut self.host, &job_id)?;
        let mode = self.mode.clone();
        let wire = mode.provider_wire();
        let request = mind_interpreter_request_with_contract(
            prepared.pending(),
            wire.model,
            &actor_state,
            &receipt_refs,
        )?;
        let request = finalize_product_provider_request(request, mode.max_tokens(), wire)?;
        let live_call_limit = self.live_reservation_limit();
        let exchange = crate::product_actor_step::capture_once(
            &mut self.host,
            prepared.pending(),
            &request,
            live_call_limit,
            Some(&self.pause_signal.0),
            |reservation, host| {
                provider_exchange_with_control(
                    &mode,
                    &self.root.join(EVIDENCE_DIR),
                    &actor_view,
                    step_index.saturating_add(attempt.saturating_mul(100_000)),
                    actor,
                    prepared.pending(),
                    &request,
                    reservation,
                    host,
                    self.player_silent_control,
                )
            },
        )?;
        let result = exchange.result;
        let output = match normalize_mind_update_content(
            &result.content_bytes,
            &prepared.pending().job_id,
            actor,
            &receipt_refs,
        )
        .and_then(|output| crate::product_mind::continuity::check_update(output, &actor_state))
        {
            Ok(output) => output,
            Err(error) => {
                // The provider response was received and captured, but its
                // typed mind payload is invalid.  Reconcile it as a known
                // protocol failure so this actor's mind call cannot poison
                // the shared scheduler with `outcome_unknown`.  The world
                // action was already committed before this interpretation
                // step, and must never be resent.
                self.host.record_protocol_invalid_response(
                    &prepared.pending().call_id,
                    &prepared.pending().request_digest,
                    &result,
                    error.code(),
                )?;
                return Err(error);
            }
        };
        let outcome = self.host.accept_derived_role_output(
            &prepared.pending().call_id,
            &prepared.pending().request_digest,
            result.clone(),
            output,
            "realworld-product-mind-normalizer/1",
            // Keep the existing ResearchHost derived-output receipt contract.
            // The product-specific schema is carried inside RoleOutput.text;
            // this label is the already-authorized MindInterpreter wire seam
            // used by the R1 belief/mind path.
            crate::research_domain::G2_BELIEF_PROPOSAL_WIRE,
            json!({
                "host_generated_fields": [],
                "receipt_refs_checked": true,
                "personality_layers_persisted": true,
            }),
        )?;
        #[cfg(test)]
        consequence_tests::cut("before-mind");
        let ticket = self.host.prepare_provider_commit(&outcome)?;
        let commit = prepared.commit(&mut self.runtime, &mut self.host, &ticket, &outcome)?;
        if exchange.external_request {
            self.slots.real_post_count = self.slots.real_post_count.saturating_add(1);
            self.persist_cursor_and_slots()?;
        }
        let after = self.runtime.mind_state(actor)?;
        let result_value = json!({
            "status": "committed",
            "actor_id": actor,
            "origin": commit.origin.label(),
            "authority": format!("{:?}", commit.authority),
            "call_id": prepared.pending().call_id,
            "job_id": prepared.pending().job_id,
            "provider_mode": exchange.provider_mode,
            "real_model_call": exchange.real_model_call,
            "source_receipt_refs": receipt_refs,
            "mind_state": after,
        });
        append_jsonl(
            &self.root.join(TRACE_FILE),
            &json!({"kind": "product_mind_step", "actor_id": actor, "result": result_value}),
        )?;
        Ok(result_value)
    }

    fn record_actor_failure(&mut self, slot_id: &str, actor: &str, error: &Error) -> Result<Value> {
        let failure_class = classify_product_actor_error(error.code());
        if let Some(slot) = self.slots.slots.get_mut(slot_id) {
            slot.state = failure_class.slot_state().into();
            slot.error = Some(error.code().into());
        }
        append_jsonl(
            &self.root.join(TRACE_FILE),
            &json!({
                "kind": "product_actor_step_error",
                "slot_id": slot_id,
                "actor_id": actor,
                "error": error.code(),
                "failure_class": failure_class.label(),
                "recoverable_without_resend": true,
            }),
        )?;
        self.persist_cursor_and_slots()?;
        // Strict calibration refuses any failed actor after publishing the slot
        // classification. Ordinary play retains the original recoverable result.
        if self.player_silent_control {
            return Err(error.clone());
        }
        Ok(json!({
            "actor_id": actor,
            "decision": {"kind": "error"},
            "error": error.code(),
            "failure_class": failure_class.label(),
            "provider_mode": self.mode.label(),
        }))
    }

    fn live_reservation_limit(&self) -> Option<u64> {
        match &self.mode {
            ProductRunMode::OfflineFixture if self.meta.matched_study.is_none() => None,
            _ => Some(
                self.slots
                    .max_slots
                    .saturating_add(self.slots.live_reservation_base),
            ),
        }
    }

    fn remaining_slots(&self) -> Result<u64> {
        match self.live_reservation_limit() {
            None => Ok(PRODUCT_MAX_LIVE_SLOTS.saturating_sub(self.slots.attempted_count())),
            Some(limit) => Ok(limit.saturating_sub(self.host.reserved_provider_call_count()?)),
        }
    }

    fn status(&self) -> Result<Value> {
        let projection = self.runtime.projection()?;
        let head = self.host.head();
        let calls =
            crate::research_store::ResearchStore::product_call_index(&self.root.join(RESEARCH_DB))?;
        Ok(json!({
            "call_settlement":{
                "reservations":calls.iter().filter(|c| c.provider_request_digest.is_some()).count(),
                "captured":calls.iter().filter(|c| c.response_digest.is_some()).count(),
                "protocol_rejected":calls.iter().filter(|c|c.state=="response_received_protocol_invalid").count(),
                "outcome_unknown":calls.iter().filter(|c|c.state=="outcome_unknown").count(),
                "unsettled":self.host.has_unsettled_provider_send()?,
                "reconciliation_required":self.host.has_pending_reconciliation()? || self.unresolved_grant()?,
            },
            "mode": self.mode.label(),
            "model": self.mode.model_label(),
            "world_id": self.meta.world_id,
            "branch_id": self.meta.branch_id,
            "next_step": self.cursor.next_step,
            "attempted_slots": self.slots.attempted_count(),
            "consumed_slots": self.slots.consumed_count(),
            "remaining_slots": self.remaining_slots()?,
            "live_reserved_calls": self.live_reservation_limit()
                .map(|_| self.host.reserved_provider_call_count()
                    .map(|count| count.saturating_sub(self.slots.live_reservation_base)))
                .transpose()?,
            "real_post_count": self.slots.real_post_count,
            "http_response_count": self.host.http_response_count()?,
            "open_seq": projection.seq,
            "open_head_digest": projection.head_digest,
            "open_run_epoch": self.runtime.run_epoch(),
            "research_record_seq": head.record_seq,
            "research_record_digest": head.record_digest,
            "research_run_epoch": head.run_epoch,
            "paused": self.runtime.is_paused()?,
            "research_state": self.host.run_outcome().state,
            "control_fenced": self.control_fenced,
            "unknown_slots": self.slots.unknown_slots(),
        }))
    }

    // After recovery, the research host may have consumed a response before
    // Open could record the grant. Never turn that cut into a fresh send, or
    // lose the uncertainty by forking into a fresh slot ledger.
    fn unresolved_grant(&self) -> Result<bool> {
        for (id, slot) in &self.slots.slots {
            if !slot.scheduled
                || !matches!(slot.state.as_str(), "in_flight" | "unknown")
                || self.runtime.has_product_grant(id, &slot.actor_id)?
            {
                continue;
            }
            // Issuance alone is not a reservation. Check the exact job, not
            // total calls (which include other actors and mind work).
            let calls = crate::research_store::ResearchStore::product_call_index(
                &self.root.join(RESEARCH_DB),
            )?;
            if calls
                .iter()
                .any(|c| c.job_id == slot.job_id && c.provider_request_digest.is_some())
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn ensure_running(&self) -> Result<()> {
        if self.control_fenced || self.unresolved_grant()? {
            return Err(Error::new("OPEN_BLOCKED"));
        }
        if self.runtime.is_paused()? || self.host.is_paused() {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        Ok(())
    }

    fn allocate_step(&mut self) -> Result<usize> {
        let step_index = self.cursor.next_step;
        self.cursor.next_step = step_index
            .checked_add(1)
            .ok_or_else(|| Error::new("LIMIT_REACHED"))?;
        Ok(step_index)
    }

    fn persist_cursor_and_slots(&self) -> Result<()> {
        // Publish the slot identity before advancing the cursor on disk. If
        // interrupted between replacements, open can recover the cursor from
        // the authoritative ledger without inventing a provider outcome.
        write_json_atomically(&self.root.join(SLOT_FILE), &self.slots)?;
        write_json_atomically(&self.root.join(CURSOR_FILE), &self.cursor)?;
        self.publish_reporting_ledger();
        Ok(())
    }

    fn publish_reporting_ledger(&self) {
        // This file is a derived reporting copy, never an input to recovery or
        // authorization. A failed refresh must not turn committed work into an
        // apparent failure. Keep the diagnostic off the JSON result channel.
        if let Err(error) = write_json_atomically(&self.root.join(LIVE_LEDGER_FILE), &self.slots) {
            let _ = writeln!(
                io::stderr().lock(),
                "WARNING: product_live_ledger.json refresh failed ({}); reporting copy may be stale",
                error.code()
            );
        }
    }
}

fn build_product_actor_state(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    actor_id: &str,
    view: &ProductAuthorizedView,
    natural_language_input: Option<&str>,
) -> Result<Value> {
    actor_state_with_mind(
        runtime,
        fixture,
        actor_id,
        view,
        natural_language_input,
        runtime.mind_state(actor_id)?,
    )
}

fn actor_state_with_mind(
    runtime: &OpenRuntime,
    fixture: &ProductWorldFixture,
    actor_id: &str,
    view: &ProductAuthorizedView,
    natural_language_input: Option<&str>,
    mind_state: Option<Value>,
) -> Result<Value> {
    let mind_payload = mind_state
        .as_ref()
        .and_then(|state| state["content"].as_str())
        .and_then(|content| parse_json_persisted(content.as_bytes()).ok())
        .unwrap_or(Value::Null);
    let profile = fixture.npc_profile(actor_id).unwrap_or(Value::Null);
    let recent_experiences = runtime.product_experience_memories(actor_id, 8)?;
    let current_goal = mind_payload["current_goal"]
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .or_else(|| profile["initial_goal"].as_str().map(str::to_owned));
    let completed_items = mind_payload["completed_items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let unresolved_questions = mind_payload["unresolved_questions"]
        .as_array()
        .cloned()
        .or_else(|| {
            profile["initial_knowledge"]
                .as_str()
                .map(|text| vec![Value::String(text.into())])
        })
        .unwrap_or_default();
    let after_version = mind_state
        .as_ref()
        .and_then(|state| state["after_version"].as_str())
        .unwrap_or("0");
    Ok(json!({
        "schema": "realworld-demo.product-actor-state/2",
        "bounded_observations":true,
        "historical_receipt_ids":view.historical_receipt_ids,
        "actor_id": actor_id,
        "current_location": view.location_id,
        "reachable_location_ids": view.reachable_location_ids,
        "recent_action_results": view.recent_actions,
        "received_messages": view.received_messages,
        "deliveries": (!view.deliveries.is_empty()).then_some(&view.deliveries),
        "effective_local_rules": view.effective_local_rules,
        "scoped_precedents": view.scoped_precedents,
        "current_goal": current_goal,
        "completed_items": completed_items,
        "unresolved_questions": unresolved_questions,
        "known_beliefs": mind_payload.get("beliefs").cloned().unwrap_or_else(|| json!([])),
        "known_relationships": mind_payload.get("relationships").cloned().unwrap_or_else(|| json!([])),
        "strategy": mind_payload.get("strategy").cloned().unwrap_or(Value::Null),
        "personality": mind_payload.get("personality").cloned().unwrap_or(Value::Null),
        "mind_state_version": after_version,
        "last_valid_mind": mind_state.clone().unwrap_or(Value::Null),
        "recent_experiences": recent_experiences,
        "actor_private_profile": if actor_id == "player" { Value::Null } else { profile },
        "natural_language_input": natural_language_input,
        "decision_rules": [
            "Use only this actor's state and authorized sources.",
            "Do not repeat a completed question or investigation without new evidence.",
            "A legal action may still be rejected by authority; continue from the actual result."
        ],
    }))
}

fn product_player_identity(session_id: &str) -> String {
    format!(
        "{}{:x}",
        PRODUCT_PLAYER_ID_PREFIX,
        base16ct::HexDisplay(&Sha256::digest(session_id.as_bytes()))
    )
}

enum ResponseWindow {
    Unchanged,
    Await,
    Continue,
}

impl ResponseWindow {
    fn for_step(stop: &Value) -> Self {
        match stop.as_str() {
            Some("Visible") => Self::Await,
            _ => Self::Unchanged,
        }
    }

    fn after_step(frame: &PlayerFrame) -> Self {
        if frame.stop == StepStop::Visible {
            Self::Await
        } else {
            Self::Unchanged
        }
    }

    fn apply(self, awaiting_player: &mut bool) {
        match self {
            Self::Unchanged => {}
            Self::Await => *awaiting_player = true,
            Self::Continue => *awaiting_player = false,
        }
    }
}

fn response_window_after_line(input: &str, outcome: &Value) -> ResponseWindow {
    let command = input.split_whitespace().next().unwrap_or_default();
    match command {
        "/step" | "/silent" => ResponseWindow::for_step(&outcome["stop"]),
        "/wait" if stepping::incomplete_round(outcome) => ResponseWindow::Await,
        "/wait" => {
            // Fixed rounds remain a coarse, explicitly requested advance. If
            // the round displayed anything, do not start the next timer step.
            let view = round_display(outcome);
            if ["received_messages", "deliveries"].iter().any(|&key| {
                view["player_view"][key]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty())
            }) {
                ResponseWindow::Await
            } else {
                // Requesting one bounded advance is not a standing
                // instruction to waive an earlier response opportunity.
                ResponseWindow::Unchanged
            }
        }
        "" | "/resume" | "/look" | "/evidence" | "/recall" | "/status" | "/help" | "/pause"
        | "/fork" | "/quit" => ResponseWindow::Unchanged,
        _ if outcome["player_action"] == "CLARIFY"
            || outcome["decision"]["kind"] == "clarify"
            || outcome["decision"]["action"]["kind"] == "CLARIFY"
            || outcome["authority"]["authority_status"] == "clarify"
            || outcome.get("model_failure").is_some()
            || (outcome.get("player_action").is_some() && !outcome["event_id"].is_string()) =>
        {
            // A submitted line is not necessarily a settled player response.
            // In particular, reserve no next NPC turn while the console asks
            // what the player meant or reports an unresolved interpretation.
            ResponseWindow::Await
        }
        _ => ResponseWindow::Continue,
    }
}

fn render_recall(output: &Value) -> String {
    let mut lines = vec![format!(
        "{}的过往（初入时的记忆，不代表现状或你的选择）：",
        presentation::inline(output["role"]["name"].as_str().unwrap_or_default())
    )];
    for row in output["history"].as_array().into_iter().flatten() {
        let label = match row["kind"].as_str() {
            Some("rumor") => format!(
                "{}当时说",
                presentation::inline(row["speaker"].as_str().unwrap_or_default())
            ),
            Some("unknown") => "仍不确定".into(),
            Some("belief") => "当时以为".into(),
            Some("plan") => "曾经的打算".into(),
            Some("relationship") => "旧日关系".into(),
            _ => "记得".into(),
        };
        let chronology = match (row["effective_ms"].as_u64(), row["learned_ms"].as_u64()) {
            (Some(start), Some(learned)) if start != learned => {
                format!("；原作时间：{} 毫秒起，{} 毫秒得知", start, learned)
            }
            _ => String::new(),
        };
        lines.push(format!(
            "{}：{}（{}{chronology}）",
            label,
            presentation::inline(row["text"].as_str().unwrap_or_default()),
            presentation::inline(row["via"].as_str().unwrap_or_default())
        ));
    }
    if lines.len() == 1 {
        lines.push("没有更多可回想的往事。".into());
    }
    lines.join("\n")
}

fn render_console_output(vocabulary: PlayerVocabulary, input: &str, output: &Value) -> String {
    if input.split_whitespace().next() == Some("/step")
        && let Some(text) = output["text"].as_str()
    {
        return text.to_owned();
    }
    if let Some(error) = output.get("error").and_then(Value::as_str) {
        return format!("错误：{error}");
    }
    // Dispatch accepts a slash command followed by whitespace and arguments.
    // Render the same verb instead of falling back to the researcher payload.
    let command = input.split_whitespace().next().unwrap_or_default();
    if command == "/recall" {
        return render_recall(output);
    }
    if command == "/look" {
        return render_player_view(
            vocabulary,
            output.get("view").unwrap_or(&Value::Null),
            output["mode"].as_str(),
        );
    }
    if command == "/wait" {
        return render_round(vocabulary, &round_display(output));
    }
    if output.get("player_action").and_then(Value::as_str) == Some("COMMUNICATE") {
        let recipients = output["recipients"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|id| actor_label(vocabulary, id))
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .unwrap_or_else(|| "（无）".into());
        return format!(
            "你 → {recipients}：已发送\n状态：{}；事件：{}",
            output["status"].as_str().unwrap_or("unknown"),
            output["event_id"].as_str().unwrap_or("（无）")
        );
    }
    if output.get("player_action").and_then(Value::as_str) == Some("MODEL_PROPOSED") {
        let decision = output.get("decision").unwrap_or(&Value::Null);
        let action = match decision["kind"].as_str() {
            Some("act") => render_action(vocabulary, &decision["action"]),
            Some("speak") => format!("说：“{}”", decision["text"].as_str().unwrap_or("")),
            Some("clarify") => format!("需要澄清：“{}”", decision["text"].as_str().unwrap_or("")),
            Some("idle") if output["mode"] == "OFFLINE_FIXTURE" => {
                "离线模拟未作语义判断，世界未改变。".into()
            }
            Some("idle") => "未提出行动".into(),
            Some("open_proposal") => {
                let changes = decision["proposal"]["changes"]
                    .as_array()
                    .map(|items| items.len())
                    .unwrap_or(0);
                match output["authority"]["authority_status"].as_str() {
                    Some("accepted") => format!("开放语义提案获准（{changes} 项变化）"),
                    Some("clarify") => format!(
                        "需要澄清：{}",
                        decision["proposal"]["safe_question"]
                            .as_str()
                            .unwrap_or("尚无明确问题。")
                    ),
                    Some("rejected") if decision["proposal"]["disposition"] == "reject" => format!(
                        "没有发生：{}",
                        decision["proposal"]["reasoning_summary"]
                            .as_str()
                            .unwrap_or("未给出理由。")
                    ),
                    Some("rejected") => "提案被拒绝；没有写入变化。".into(),
                    Some("rejudge") => "需要重新判断；本次未追加请求或写入变化。".into(),
                    _ => "开放语义提案尚无已确认结果。".into(),
                }
            }
            _ => "模型未提出可执行决定".into(),
        };
        if output.get("model_failure").is_some() {
            return "决策未完成；没有可确认的模型解释。".into();
        }
        let source = match (output["mode"].as_str(), output["real_model_call"].as_bool()) {
            (Some("OFFLINE_FIXTURE"), Some(false)) => "离线模拟",
            (Some("LIVE"), Some(true)) => "已配置的提供方",
            _ => "来源未确认",
        };
        let mut displayed = format!(
            "自然语言解释（{source}）：{action}\n权威结果：{}；事件：{}",
            output["authority"]["submission_status"]
                .as_str()
                .unwrap_or("无世界提交"),
            output["event_id"].as_str().unwrap_or("（无）")
        );
        if let Some(notices) = output["player_fact_notices"].as_array() {
            for notice in notices.iter().filter_map(Value::as_str) {
                displayed.push('\n');
                displayed.push_str(notice);
            }
        }
        return displayed;
    }
    if let Some(action) = output.get("player_action").and_then(Value::as_str) {
        if action != "CLARIFY" {
            let execution = output["execution"]["status"].as_str().unwrap_or("unknown");
            return format!(
                "你执行 {action}：{}\n裁决：{}；模拟时间：{} ms；事件：{}",
                if output["execution"].is_null() {
                    "未生成执行记录"
                } else {
                    execution
                },
                output["status"].as_str().unwrap_or("unknown"),
                output["sim_time_ms"].as_u64().unwrap_or(0),
                output["event_id"].as_str().unwrap_or("（无）")
            );
        }
        if let Some(prompt) = output["prompt"].as_str() {
            return format!("需要澄清：{prompt}");
        }
    }
    if command == "/status" {
        return format_status(output);
    }
    if let Some(status) = output.get("status").and_then(Value::as_str) {
        return format!(
            "[{}] {status}",
            output["mode"].as_str().unwrap_or("PRODUCT")
        );
    }
    if command == "/help" {
        return "命令：/look /step /wait /say <text> /pause /resume /status /quit；明确行动走快速路径，其他自然语言由当前模式的决策器解释并交给权威裁决。"
            .into();
    }
    serde_json::to_string_pretty(output).unwrap_or_else(|_| "输出序列化失败".into())
}

// Scope the display before rendering. Neither an actor outcome, a researcher
// trace nor a send counter is evidence that the player observed anything.
fn round_display(output: &Value) -> Value {
    let view = &output["player_view"];
    let after = output["before_seq"].as_u64().unwrap_or(u64::MAX);
    let new_rows = |key: &str| -> Vec<&Value> {
        view[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                row["receipt"]["event_id"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("open-event-"))
                    .and_then(|s| s.parse::<u64>().ok())
                    .is_some_and(|seq| seq > after)
            })
            .collect()
    };
    json!({"mode":output["mode"],"round":output["round"],"actors_stepped":output["actors_stepped"],
    "player_view":{"location_id":view["location_id"],"reachable_location_ids":view["reachable_location_ids"],
    "received_messages":new_rows("received_messages"),"deliveries":new_rows("deliveries")}})
}

fn render_round(vocabulary: PlayerVocabulary, output: &Value) -> String {
    let mode = output["mode"].as_str().unwrap_or("UNKNOWN");
    let round = output["round"].as_u64().unwrap_or(0);
    let actors = output["actors_stepped"].as_u64().unwrap_or(0);
    let mut lines = vec![format!(
        "[{mode}] 第 {round} 轮完成，{actors} 个 NPC 已回应："
    )];
    let view = &output["player_view"];
    for message in view["received_messages"].as_array().into_iter().flatten() {
        lines.push(render_received_message(vocabulary, message));
    }
    for delivery in view["deliveries"].as_array().into_iter().flatten() {
        lines.push(format!(
            "收到 {}",
            delivery["item_id"].as_str().unwrap_or("?")
        ));
    }
    lines.push(render_player_position(vocabulary, view));
    lines.join("\n")
}

fn render_player_view(vocabulary: PlayerVocabulary, view: &Value, mode: Option<&str>) -> String {
    let mut lines = vec![format!(
        "[{}] 你在 {}；已知路线：{}",
        mode.unwrap_or("PRODUCT"),
        view["witnessed_location_label"]
            .as_str()
            .or_else(|| view["location_id"]
                .as_str()
                .map(|id| location_label(vocabulary, id)))
            .unwrap_or("未知位置"),
        view["reachable_location_ids"]
            .as_array()
            .map(|items| {
                let labels = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|id| location_label(vocabulary, id))
                    .collect::<Vec<_>>();
                if labels.is_empty() {
                    "尚未记录".into()
                } else {
                    labels.join("、")
                }
            })
            .unwrap_or_else(|| "无".into())
    )];
    for gift in view["deliveries"].as_array().into_iter().flatten() {
        lines.push(format!(
            "收到 {}（{}）",
            gift["item_id"].as_str().unwrap_or("?"),
            if gift["currently_held"] == true {
                "持有中"
            } else {
                "已转交"
            }
        ));
    }
    if let Some(messages) = view["received_messages"].as_array() {
        for message in messages {
            lines.push(render_received_message(vocabulary, message));
        }
    }
    if let Some(actions) = view["recent_actions"].as_array() {
        for action in actions.iter().rev().take(4) {
            lines.push(format!(
                "最近行动：{} / {}",
                action["kind"].as_str().unwrap_or("unknown"),
                action["result"]["reason_code"]
                    .as_str()
                    .unwrap_or("executed")
            ));
        }
    }
    lines.push("NPC 私有认知未向玩家公开。".into());
    lines.join("\n")
}

fn render_player_position(vocabulary: PlayerVocabulary, view: &Value) -> String {
    format!(
        "玩家当前：{}",
        view["witnessed_location_label"]
            .as_str()
            .or_else(|| view["location_id"]
                .as_str()
                .map(|id| location_label(vocabulary, id)))
            .unwrap_or("未知位置")
    )
}

fn render_received_message(vocabulary: PlayerVocabulary, message: &Value) -> String {
    format!(
        "{}：{}",
        actor_label(
            vocabulary,
            message["speaker_id"].as_str().unwrap_or("unknown")
        ),
        message["text"].as_str().unwrap_or("（空）")
    )
}

fn render_action(vocabulary: PlayerVocabulary, action: &Value) -> String {
    match action["kind"].as_str() {
        Some("MOVE") => format!(
            "移动到 {}",
            action["destination_id"]
                .as_str()
                .map(|id| location_label(vocabulary, id))
                .unwrap_or("未知地点")
        ),
        Some("COMMUNICATE") => {
            let recipients = action["recipient_ids"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|id| actor_label(vocabulary, id))
                        .collect::<Vec<_>>()
                        .join("、")
                })
                .unwrap_or_else(|| "未知对象".into());
            format!(
                "对 {recipients} 说：“{}”",
                action["speech_text"].as_str().unwrap_or("")
            )
        }
        Some("INTERACT") => format!(
            "与 {} 进行 {}",
            action["target_id"].as_str().unwrap_or("未知目标"),
            action["affordance_id"].as_str().unwrap_or("未知操作")
        ),
        Some("TRANSFER") => format!(
            "将 {} 交给 {}",
            action["item_id"].as_str().unwrap_or("未知物品"),
            actor_label(
                vocabulary,
                action["to_actor_id"].as_str().unwrap_or("unknown")
            )
        ),
        Some("WAIT") => format!("等待 {} ms", action["duration_ms"].as_u64().unwrap_or(0)),
        Some("CLARIFY") => format!("请求补充：{}", action["missing_fields"]),
        Some(kind) => format!("执行 {kind}"),
        None => "未知行动".into(),
    }
}

fn format_status(output: &Value) -> String {
    let live_budget = output["live_reserved_calls"]
        .as_u64()
        .map_or_else(String::new, |used| {
            let remaining = output["remaining_slots"].as_u64().unwrap_or(0);
            format!("；已预留真实调用 {used}，剩余 {remaining}")
        });
    format!(
        "[{}] {}；角色决策完成 {}/{}；已记录 HTTP 响应 {}{live_budget}；下一步 {}；世界序号 {}；研究序号 {}；世界写入代次 {}；研究写入代次 {}；{}",
        output["mode"].as_str().unwrap_or("PRODUCT"),
        output["research_state"].as_str().unwrap_or("unknown"),
        output["consumed_slots"].as_u64().unwrap_or(0),
        output["attempted_slots"].as_u64().unwrap_or(0),
        output["http_response_count"].as_u64().unwrap_or(0),
        output["next_step"].as_u64().unwrap_or(0),
        output["open_seq"],
        output["research_record_seq"].as_str().unwrap_or("?"),
        output["open_run_epoch"],
        output["research_run_epoch"].as_str().unwrap_or("?"),
        if output["paused"].as_bool().unwrap_or(false) {
            "已暂停"
        } else {
            "运行中"
        }
    )
}

fn actor_label<'a>(vocabulary: PlayerVocabulary<'a>, id: &'a str) -> &'a str {
    if id == "player" {
        "你"
    } else {
        vocabulary.actor_name(id).unwrap_or(id)
    }
}

fn location_label<'a>(vocabulary: PlayerVocabulary<'a>, id: &'a str) -> &'a str {
    vocabulary.location_name(id).unwrap_or(id)
}

pub fn replay_session(root: impl AsRef<Path>) -> Result<Value> {
    let root = root.as_ref();
    let meta: SessionMeta = read_json(&root.join(META_FILE))?;
    let fixture = ProductWorldFixture::resolve(root, &meta.world_id, &meta.pack_digest)?;
    if meta.schema_version != PRODUCT_SESSION_SCHEMA || meta.branch_id.is_empty() {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let snapshot =
        OpenStore::read_replay_snapshot(root.join(OPEN_DB), fixture.open_pack(), &meta.branch_id)?;
    let view = read_replayed_player(&snapshot, &fixture)?;
    Ok(json!({
        "mode": "REPLAY",
        "live_posts": 0,
        "world_id": meta.world_id,
        "branch_id": meta.branch_id,
        "replayed_seq": snapshot.projection.seq,
        "player_view": view,
        "notice": "REPLAY；没有模型调用或真实 POST。",
    }))
}

pub fn run_cli(args: &[String]) -> Result<()> {
    if args.is_empty() || args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        println!("realworld_demo rehearse-player-silent <begin|finish> <output-dir>");
        return Ok(());
    }
    if args[0] == "rehearse-player-silent" {
        return player_silent::command(&args[1..]);
    }
    if args[0] != "init" && args.iter().any(|arg| arg == "--role") {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    match args[0].as_str() {
        "create" => create::run(&args[1..]),
        "visit" => visit::run(&args[1..]),
        "roles" if args.len() == 3 && args[1] == "--reviewed-world" => {
            println!(
                "{}",
                ProductWorldFixture::role_options(Path::new(&args[2]))?
            );
            Ok(())
        }
        "source-compare" => {
            let [_, input_flag, path, starts_flag, from, to] = args else {
                return Err(Error::new("INVALID_SCHEMA"));
            };
            if input_flag != "--input" || starts_flag != "--starts" {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            let output = ProductWorldFixture::compare_source(Path::new(path), [from, to])?;
            println!("{output}");
            Ok(())
        }
        "source-review" | "source-compile" => {
            let compile = args[0] == "source-compile";
            if args.len() != if compile { 7 } else { 5 }
                || args[1] != "--input"
                || args[3] != "--entry"
                || (compile && args[5] != "--accept")
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            let output = ProductWorldFixture::interpret_source(
                Path::new(&args[2]),
                &args[4],
                args.get(6).map(String::as_str),
            )?;
            println!("{output}");
            Ok(())
        }
        "study-prepare" | "study-bind" | "study-step" | "study-report" => {
            let output = matched_study::command(args)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&output).map_err(|_| Error::new("SERIALIZE_ERROR"))?
            );
            Ok(())
        }
        "profile-digest" => {
            let path = required_arg(args, "--profile")?;
            let profile: ProviderProfile = read_json(Path::new(&path))?;
            profile.validate()?;
            println!("{}", profile.digest()?);
            Ok(())
        }
        "models" => {
            #[cfg(not(feature = "live-model"))]
            {
                Err(Error::new("LIVE_MODEL_UNAVAILABLE"))
            }
            #[cfg(feature = "live-model")]
            {
                let options = &args[1..];
                let mut seen = std::collections::BTreeSet::new();
                if options.len() % 2 != 0
                    || options.chunks_exact(2).any(|pair| {
                        !matches!(pair[0].as_str(), "--profile" | "--models-url" | "--cursor")
                            || pair[1].starts_with("--")
                            || !seen.insert(pair[0].as_str())
                    })
                {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                let path = required_arg(args, "--profile")?;
                let profile: ProviderProfile = read_json(&path)?;
                let url = optional_string_arg(args, "--models-url");
                let cursor = optional_string_arg(args, "--cursor");
                let page = crate::provider_http::discover_models(
                    &profile,
                    url.as_deref(),
                    cursor.as_deref(),
                )?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&page)
                        .map_err(|_| Error::new("SERIALIZE_ERROR"))?
                );
                Ok(())
            }
        }
        "init" => {
            let options = &args[1..];
            let mut keys = std::collections::BTreeSet::new();
            if !matches!(options.len(), 2 | 4 | 6)
                || options.chunks_exact(2).any(|pair| {
                    !matches!(
                        pair[0].as_str(),
                        "--session" | "--world" | "--reviewed-world" | "--role"
                    ) || pair[1].starts_with("--")
                        || pair[1].is_empty()
                        || !keys.insert(pair[0].as_str())
                })
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            let root = required_arg(args, "--session")?;
            if (keys.contains("--role") && !keys.contains("--reviewed-world"))
                || (keys.contains("--world") && keys.contains("--reviewed-world"))
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            let value = if let Some(path) = optional_string_arg(args, "--reviewed-world") {
                init_fixture(
                    Path::new(&root),
                    ProductWorldFixture::reviewed_entry(
                        Path::new(&path),
                        optional_string_arg(args, "--role").as_deref(),
                    )?,
                )?
            } else {
                let world_id =
                    optional_string_arg(args, "--world").unwrap_or(PRODUCT_WORLD_ID.to_owned());
                init_session_for_world(root, &world_id)?
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&value).map_err(|_| Error::new("SERIALIZE_ERROR"))?
            );
            Ok(())
        }
        "enact-rule" => {
            let options = &args[1..];
            let mut keys = std::collections::BTreeSet::new();
            if options.len() != 8
                || options.chunks_exact(2).any(|pair| {
                    !matches!(
                        pair[0].as_str(),
                        "--session" | "--scope" | "--source" | "--text"
                    ) || pair[1].starts_with("--")
                        || !keys.insert(pair[0].as_str())
                })
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            let root = required_arg(args, "--session")?;
            let mut session = ProductSession::open(root, None)?;
            let value = session.enact_rule(
                &optional_string_arg(args, "--scope")
                    .ok_or_else(|| Error::new("INVALID_SCHEMA"))?,
                &optional_string_arg(args, "--source")
                    .ok_or_else(|| Error::new("INVALID_SCHEMA"))?,
                &optional_string_arg(args, "--text").ok_or_else(|| Error::new("INVALID_SCHEMA"))?,
            )?;
            println!("{}", value);
            Ok(())
        }
        "replay" => {
            let root = required_arg(args, "--session")?;
            let value = replay_session(root)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&value).map_err(|_| Error::new("SERIALIZE_ERROR"))?
            );
            Ok(())
        }
        "command-stream" => {
            let repair = repair_option(args)?;
            let root = required_arg(args, "--session")?;
            let config = optional_arg(args, "--config");
            let mut session = ProductSession::open(root, config.as_deref())?;
            if !session.slots.unknown_slots().is_empty()
                || session.host.has_unsettled_provider_send()?
            {
                return Err(Error::new("OPEN_BLOCKED"));
            }
            session.repair_once = repair;
            session.command_stream = true;
            for line in io::stdin().lock().lines() {
                let line = line.map_err(|_| Error::new("STORAGE_ERROR"))?;
                let (rendered, failure) = session.handle_line_with_error(&line);
                println!("{rendered}");
                if let Some(error) = failure {
                    return Err(error);
                }
                if normalize_input_line(&line).split_whitespace().next() == Some("/quit") {
                    return Ok(());
                }
            }
            session.quit()?;
            Ok(())
        }
        "play" => {
            let repair = repair_option(args)?;
            let root = required_arg(args, "--session")?;
            let config = optional_arg(args, "--config");
            let mut session = ProductSession::open(root, config.as_deref())?;
            session.repair_once = repair;
            pacing::play(session, optional_string_arg(args, "--terminal").is_some())
        }
        _ => Err(Error::new("UNSUPPORTED")),
    }
}

fn provider_exchange(
    mode: &ProductRunMode,
    evidence_dir: &Path,
    actor_view: &ProductAuthorizedView,
    step_index: usize,
    actor_id: &str,
    pending: &crate::PendingCall,
    request: &ModelRequest,
    reservation: &ProviderSendReservation,
    host: &mut ResearchHost,
) -> Result<MultiActorProviderExchange> {
    provider_exchange_with_control(
        mode,
        evidence_dir,
        actor_view,
        step_index,
        actor_id,
        pending,
        request,
        reservation,
        host,
        false,
    )
}

fn provider_exchange_with_control(
    mode: &ProductRunMode,
    evidence_dir: &Path,
    actor_view: &ProductAuthorizedView,
    step_index: usize,
    actor_id: &str,
    pending: &crate::PendingCall,
    request: &ModelRequest,
    reservation: &ProviderSendReservation,
    host: &mut ResearchHost,
    player_silent_control: bool,
) -> Result<MultiActorProviderExchange> {
    if player_silent_control && !matches!(mode, ProductRunMode::OfflineFixture) {
        return Err(Error::new("OPEN_BLOCKED"));
    }
    fs::create_dir_all(evidence_dir).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let prefix = evidence_dir.join(format!(
        "step-{step_index:03}-{actor_id}-{}",
        request.role.as_str()
    ));
    fs::write(prefix.with_extension("request.json"), &request.body)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    match mode {
        ProductRunMode::OfflineFixture => {
            reservation.consume_for_request(&request.request_digest)?;
            #[cfg(test)]
            consequence_tests::cut("after-start");
            let decision = if player_silent_control {
                player_silent::wire_decision(request, actor_id)?
            } else if request.role == ResearchRole::MindInterpreter {
                let body = parse_json_persisted(&request.body)?;
                offline::mind_update(&body, actor_id)?
            } else if actor_id == "player" {
                offline::player_decision(&parse_json_persisted(&request.body)?)?
            } else if let Some(destination_id) = actor_view.reachable_location_ids.first() {
                json!({
                    "kind": "act",
                    "action": {"kind": "MOVE", "destination_id": destination_id},
                })
            } else {
                json!({"kind": "idle"})
            };
            #[cfg(test)]
            let decision = consequence_tests::response(request, decision)?;
            let content =
                serde_json::to_vec(&decision).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let raw_body = serde_json::to_vec(&json!({
                "id": format!("offline-{}", pending.call_id),
                "model": PRODUCT_ACTOR_MODEL_ID,
                "choices": [{"message": {"role": "assistant", "content": String::from_utf8_lossy(&content)}, "finish_reason": "stop"}],
            }))
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let result = ProviderResult::mock_with_raw_body(
                &pending.call_id,
                &request.request_digest,
                PRODUCT_ACTOR_MODEL_ID,
                raw_body.clone(),
                content,
                ProviderUsage::default(),
            )?;
            fs::write(prefix.with_extension("response.json"), &raw_body)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            Ok(MultiActorProviderExchange {
                result,
                decision_basis: json!({
                    "mode": PRODUCT_SEED_MODE,
                    "actor_id": actor_id,
                    "current_location": actor_view.location_id,
                    "reachable_location_ids": actor_view.reachable_location_ids,
                    "used_authorized_view": true,
                }),
                provider_mode: "OFFLINE_FIXTURE".into(),
                model_label_status: "EXACT_OFFLINE_PIN".into(),
                external_request: false,
                real_model_call: false,
                diagnostics: None,
            })
        }
        #[cfg(feature = "live-model")]
        ProductRunMode::Live(config) => {
            let review_catalog: Vec<&str> =
                config.review_catalog.iter().map(String::as_str).collect();
            let permit = ProviderPermit::authorize_for_call(
                &config.profile,
                &config.approval,
                &review_catalog,
                now_seconds()?,
                request.role,
                &pending.material_digest,
                &pending.job_id,
                &request.request_digest,
            )?;
            let context = ProviderInvocationContext::from_trusted_clock(
                config.profile.clone(),
                &pending.material_digest,
            )?;
            let transport = HttpModelTransport::new_with_product_credential(
                config.profile.clone(),
                config.credential.clone(),
            );
            let result = transport.invoke_with_response_capture(
                &permit,
                request,
                &context,
                reservation,
                &CancellationToken::new(),
                host,
            )?;
            if let Some(raw_body) = &result.raw_body_bytes {
                fs::write(prefix.with_extension("response.json"), raw_body)
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
            }
            if config.record_study_usage {
                matched_study::record_usage(&prefix, &pending.call_id, &result)?;
            }
            let label_variant = result.reported_model != config.profile.requested_model;
            Ok(MultiActorProviderExchange {
                result,
                decision_basis: json!({"mode": "LIVE", "actor_id": actor_id}),
                provider_mode: "LIVE".into(),
                model_label_status: if label_variant {
                    "APPROVED_LABEL_VARIANT"
                } else {
                    "EXACT_MODEL_PIN"
                }
                .into(),
                external_request: true,
                real_model_call: true,
                diagnostics: transport
                    .last_diagnostics()
                    .and_then(|value| serde_json::to_value(value).ok()),
            })
        }
        // Without the `live-model` feature the HTTP adapter is not compiled in,
        // so a live session must fail closed here instead of at link time.
        // The offline (`SEED` / `NOT_LIVE`) product path stays available.
        #[cfg(not(feature = "live-model"))]
        ProductRunMode::Live(_config) => Err(Error::new("LIVE_MODEL_UNAVAILABLE")),
    }
}

fn ensure_empty_directory(path: &Path) -> Result<()> {
    if path.exists() {
        if !path.is_dir() {
            return Err(Error::new("OUTPUT_NOT_EMPTY"));
        }
        if fs::read_dir(path)
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .next()
            .is_some()
        {
            return Err(Error::new("OUTPUT_NOT_EMPTY"));
        }
    } else {
        fs::create_dir_all(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(())
}

fn make_session_id(root: &Path) -> Result<String> {
    let now = now_seconds()?;
    Ok(format!(
        "product-session-{:x}",
        base16ct::HexDisplay(&Sha256::digest(
            format!("{}:{now}", root.display()).as_bytes()
        ))
    ))
}

fn now_seconds() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| Error::new("CLOCK_UNAVAILABLE"))
}

fn digest_json<T: Serialize>(value: &T) -> Result<String> {
    let bytes = crate::canonical_json(
        &serde_json::to_value(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    fs::write(path, bytes).map_err(|_| Error::new("STORAGE_ERROR"))
}

/// Replace a complete JSON file using a unique sibling temporary file. A
/// process interruption before rename leaves the previous publication intact.
/// This is not a cross-file transaction or a power-loss durability guarantee.
fn write_json_atomically<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let (temporary, mut file) = loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = path.with_extension(format!("json.tmp-{}-{sequence}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(Error::new("STORAGE_ERROR")),
        }
    };
    let result = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|_| Error::new("STORAGE_ERROR"))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    serde_json::from_slice(&bytes).map_err(|_| Error::new("CORRUPT_STATE"))
}

fn append_jsonl<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let line = serde_json::to_string(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    writeln!(file, "{line}").map_err(|_| Error::new("STORAGE_ERROR"))
}

fn append_transcript(path: &Path, kind: &str, text: &str) -> Result<()> {
    let line = serde_json::to_string(&json!({
        "kind": kind,
        "text": text,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    writeln!(file, "{line}").map_err(|_| Error::new("STORAGE_ERROR"))
}

fn repair_option(args: &[String]) -> Result<bool> {
    let mut seen = std::collections::BTreeSet::new();
    let options = &args[1..];
    if options.len() % 2 != 0
        || options.chunks_exact(2).any(|pair| {
            !(matches!(pair[0].as_str(), "--session" | "--config" | "--mind-repair")
                || (args[0] == "play" && pair[0] == "--terminal" && pair[1] == "xterm"))
                || (pair[0] == "--mind-repair" && pair[1] != "once")
                || pair[1].starts_with("--")
                || !seen.insert(pair[0].as_str())
        })
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(seen.contains("--mind-repair"))
}

fn required_arg(args: &[String], name: &str) -> Result<PathBuf> {
    optional_arg(args, name).ok_or_else(|| Error::new("INVALID_SCHEMA"))
}

fn optional_arg(args: &[String], name: &str) -> Option<PathBuf> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| PathBuf::from(&pair[1]))
}

fn optional_string_arg(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn print_help() {
    println!("realworld_demo visit [--terminal xterm] [--config <file>]    开始新生活或继续存档");
    println!(
        "realworld_demo create --output <new-dir> [--timeline] --source <text> [--source <text> ...]\nrealworld_demo source-review --input <json> --entry <id>\nrealworld_demo source-compare --input <json> --starts <from-number> <to-number>\nrealworld_demo source-compile --input <json> --entry <id> --accept <digest>\nrealworld_demo study-prepare --study <new-dir> --plan <json>\nrealworld_demo study-bind --study <dir> --configs <dir>\nrealworld_demo study-step --study <dir> --phase <name> [--configs <dir>]\nrealworld_demo study-report --study <dir>\nrealworld_demo profile-digest --profile <json>\nrealworld_demo models --profile <json> [--models-url <url>] [--cursor <cursor>]\nrealworld_demo roles --reviewed-world <json>\nrealworld_demo init --session <dir> [--world product-demo-archive-v1|product-demo-snowbound-mountain-inn-v1 | --reviewed-world <json> [--role <id>]]\nrealworld_demo play --session <dir> [--config <live.json>] [--mind-repair once] [--terminal xterm]\nrealworld_demo command-stream --session <dir> [--config <live.json>] [--mind-repair once]\nrealworld_demo replay --session <dir>\n\n裸输入：明确行动快速路径；其他自然语言由当前模式的决策器解释。命令：/look /step /wait /say <text> /pause /resume /status /quit /fork <dir>"
    );
    println!(
        "realworld_demo enact-rule --session <fresh-offline-fork> --scope <location> --source <public-location-ref> --text <rule>"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ResearchCommitRequest;

    #[test]
    fn rendering_uses_only_selected_world_labels_for_supplied_ids() {
        let fixture =
            ProductWorldFixture::for_world_id(crate::product_world::MOUNTAIN_INN_WORLD_ID).unwrap();
        let inn = fixture.player_vocabulary();
        let view = json!({
            "location_id": "loc-inn",
            "reachable_location_ids": ["loc-stable", "loc-mirror"],
            "received_messages": [
                {"speaker_id": "keeper-yan", "text": "hello", "receipt": {"event_id": "open-event-3"}},
                {"speaker_id": "player", "text": "thanks", "receipt": {"event_id": "open-event-2"}}
            ]
        });
        let look = render_console_output(inn, "/look", &json!({"view": view}));
        assert!(look.contains("你在 回声岭旅店；已知路线：风口马厩、loc-mirror"));
        assert!(look.contains("裴照：hello\n你：thanks"));
        assert!(!look.contains("霜脊山口"));
        let round = render_console_output(
            inn,
            "/wait",
            &json!({
                "before_seq":2,
                "researcher_trace":"private-trace",
                "player_view": view,
                "actor_outcomes": [
                    {"actor_id": "keeper-yan", "authority": {"event_id": "open-event-2"}},
                    {"actor_id": "guide-rong", "decision": {"kind": "act",
                     "action": {"kind": "MOVE", "destination_id": "loc-snowpass"}}},
                    {"actor_id": "npc-a", "decision": {"kind": "idle"}}
                ]
            }),
        );
        assert!(round.contains("裴照：hello"));
        assert!(!round.contains("thanks"));
        assert!(!round.contains("private-trace"));
        assert!(!round.contains("霜脊山口"));
        assert!(!round.contains("npc-a"));
        assert!(round.contains("玩家当前：回声岭旅店"));
    }

    pub(super) fn test_session(label: &str) -> (PathBuf, ProductSession) {
        test_session_for_world(label, PRODUCT_WORLD_ID)
    }

    pub(super) fn test_session_for_world(label: &str, world: &str) -> (PathBuf, ProductSession) {
        let root = std::env::temp_dir().join(format!(
            "realworld-product-demo-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("test clock")
                .as_nanos()
        ));
        init_session_for_world(&root, world).expect("initialize product session");
        let session = ProductSession::open(&root, None).expect("open product session");
        (root, session)
    }

    fn capture_offline_product_actor_outcome(
        session: &mut ProductSession,
        root: &Path,
    ) -> crate::RoleOutcome {
        use crate::actor_request::actor_decision_request_with_product_state;
        use crate::actor_response::{
            accept_normalized_actor_response, normalize_captured_actor_response,
        };

        let actor = "npc-a";
        let sources = product_actor_sources(&session.runtime, &session.fixture, actor).unwrap();
        let state = build_product_actor_state(
            &session.runtime,
            &session.fixture,
            actor,
            &sources.view,
            None,
        )
        .unwrap();
        let pending = session
            .runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut session.host,
                ResearchRole::ActorIntent,
                "stale-product-job",
                actor,
                &session.meta.pack_digest,
                &sources.authoritative_public_sources,
                &sources.scoped_sources,
            )
            .unwrap();
        let mode = session.mode.clone();
        let wire = mode.provider_wire();
        let request = actor_decision_request_with_product_state(
            &pending.call_id,
            &pending.job_id,
            pending.role,
            wire.model,
            &pending.request_bytes,
            Some(&state),
            crate::actor_request::PlayerChoiceContract::Literal,
        )
        .unwrap();
        let request = finalize_product_provider_request(request, mode.max_tokens(), wire).unwrap();
        let reservation = session
            .host
            .reserve_product_provider_send(
                &pending.call_id,
                &request.request_digest,
                &request.body,
                None,
            )
            .unwrap();
        let result = provider_exchange(
            &mode,
            &root.join(EVIDENCE_DIR),
            &sources.view,
            0,
            actor,
            &pending,
            &request,
            &reservation,
            &mut session.host,
        )
        .unwrap()
        .result;
        session
            .host
            .capture_provider_response(&pending.call_id, &pending.request_digest, &result)
            .unwrap();
        let normalized = normalize_captured_actor_response(&mut session.host, &pending, &result)
            .unwrap()
            .unwrap();
        accept_normalized_actor_response(&mut session.host, &pending, result, &normalized).unwrap()
    }

    #[test]
    fn forked_mind_sources_preserve_inherited_receipt_ownership() {
        let (root, mut parent) = test_session("forked-mind-ownership");
        let child_root = root.join("child");
        parent.fork(child_root.to_str().unwrap()).unwrap();
        drop(parent);
        let mut child = ProductSession::open(&child_root, None).unwrap();
        let round = child.wait_round().unwrap();
        for actor in round["actor_outcomes"].as_array().unwrap() {
            assert_eq!(actor["mind_update"]["status"], "committed", "{actor}");
        }

        let principal = "npc-a";
        let mind = actor_mind_source(&child.runtime, &AuthContext::Npc(principal.into()))
            .unwrap()
            .unwrap();
        let anchor = child.runtime.initial_projection();
        let foreign = anchor
            .knowledge_receipts
            .values()
            .find(|receipt| receipt.observer_id == "npc-b")
            .unwrap();
        let mut payload = mind.payload.clone();
        payload["source_receipt_refs"] = json!([foreign.receipt_id]);
        let forged = crate::research_context::ResearchSource::new_private(
            &mind.world_id,
            &mind.branch_origin,
            &mind.local_id,
            &mind.kind,
            principal,
            payload,
        )
        .unwrap();
        let sources = product_actor_sources(&child.runtime, &child.fixture, principal).unwrap();
        let before = child.host.reserved_provider_call_count().unwrap();
        let error = child
            .runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut child.host,
                ResearchRole::ActorIntent,
                "forged-forked-mind",
                principal,
                &child.meta.pack_digest,
                &sources.authoritative_public_sources,
                &[forged],
            )
            .unwrap_err();
        assert_eq!(error.code(), "UNAUTHORIZED_SOURCE");
        assert_eq!(child.host.reserved_provider_call_count().unwrap(), before);
        drop(child);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_product_actor_response_cannot_create_a_fresh_open_job() {
        let (root, mut session) = test_session("stale-product-response");
        let outcome = capture_offline_product_actor_outcome(&mut session, &root);
        let actor = outcome.principal.clone();
        let ticket = session.host.prepare_provider_commit(&outcome).unwrap();

        // A legitimate product intervention advances Open without replacing
        // the already captured provider response.
        let before = session.runtime.projection().unwrap();
        let speech = session
            .player_speech("The registration has changed.")
            .unwrap();
        assert!(speech["event_id"].is_string());
        let intervened = session.runtime.projection().unwrap();
        assert!(intervened.seq > before.seq);
        let error = session
            .runtime
            .commit_provider_role_outcome(
                &mut session.host,
                &ticket,
                &outcome,
                ResearchCommitRequest {
                    record_id: "stale-product-record".into(),
                    scheduler_key: "stale-product-slot".into(),
                    actor_id: actor.into(),
                    mind_update: None,
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "STALE_READ_SET");
        let after = session.runtime.projection().unwrap();
        assert_eq!(after.seq, intervened.seq);
        assert_eq!(after.head_digest, intervened.head_digest);
        assert_eq!(session.host.reserved_provider_call_count().unwrap(), 1);
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paused_and_reopened_product_cannot_admit_an_old_response() {
        let (root, mut session) = test_session("stale-product-epoch");
        let outcome = capture_offline_product_actor_outcome(&mut session, &root);
        let projection = session.runtime.projection().unwrap();
        let epoch = session.runtime.run_epoch();
        assert_eq!(session.dispatch("/pause").unwrap()["status"], "paused");
        drop(session);

        let mut reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.dispatch("/resume").unwrap()["status"], "running");
        assert!(reopened.runtime.run_epoch() > epoch);
        let error = crate::actor_response::commit_actor_provider_action(
            &mut reopened.runtime,
            &mut reopened.host,
            &outcome,
            ResearchCommitRequest {
                record_id: "stale-product-epoch-record".into(),
                scheduler_key: "stale-product-epoch-slot".into(),
                actor_id: outcome.principal.clone(),
                mind_update: None,
            },
        )
        .unwrap_err();
        assert!(matches!(error.code(), "STALE_EPOCH" | "INVALID_REFERENCE"));
        let after = reopened.runtime.projection().unwrap();
        assert_eq!(after.seq, projection.seq);
        assert_eq!(after.head_digest, projection.head_digest);
        assert_eq!(reopened.host.reserved_provider_call_count().unwrap(), 1);
        assert_eq!(reopened.host.http_response_count().unwrap(), 0);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_world_names_follow_offline_session_and_reopen() {
        use crate::product_world::MOUNTAIN_INN_WORLD_ID;
        for (world, start, destination, destination_id, foreign, actor, name) in [
            (
                PRODUCT_WORLD_ID,
                "门厅",
                "阅览室",
                "loc-mirror",
                "回声岭旅店",
                "npc-a",
                "林岑",
            ),
            (
                MOUNTAIN_INN_WORLD_ID,
                "回声岭旅店",
                "风口马厩",
                "loc-stable",
                "门厅",
                "keeper-yan",
                "裴照",
            ),
        ] {
            let (root, mut session) = test_session_for_world("world-names", world);
            let look = session.handle_line("/look");
            assert!(look.contains(start) && look.contains(destination));
            let before = session.runtime.projection().unwrap();
            let request = format!("去{foreign}");
            let interpreted = session.dispatch(&request).unwrap();
            assert_eq!(interpreted["player_action"], "MODEL_PROPOSED");
            assert_eq!(interpreted["intent"]["original_text"], request);
            assert!(interpreted["event_id"].is_null());
            assert_eq!(session.runtime.projection().unwrap(), before);
            assert_eq!(session.host.reserved_provider_call_count().unwrap(), 1);
            // At the shared starting location, the speaker's actual committed
            // event and the player's own receipt must agree before we name them.
            let recipients = vec!["player".to_owned()];
            validate_product_communication(
                &session.runtime,
                &session.fixture,
                actor,
                "speech",
                &recipients,
            )
            .unwrap();
            let utterance = ActionIntent::with_id(
                "world-name-greeting",
                vec![ActionStep {
                    step_id: "greeting".into(),
                    depends_on: Vec::new(),
                    action: Action::Communicate {
                        recipient_ids: recipients,
                        channel: "speech".into(),
                        speech_text: "Hello.".into(),
                    },
                }],
            )
            .unwrap();
            let event_id = session
                .runtime
                .product_submit_actor_action(
                    AuthContext::Npc(actor.into()),
                    "Hello.",
                    utterance,
                    None,
                )
                .unwrap()
                .event
                .unwrap()
                .event_id;
            let heard = session.look().unwrap()["view"].clone();
            assert!(
                heard["received_messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|message| message["speaker_id"] == actor
                        && message["receipt"]["event_id"] == event_id)
            );
            let vocabulary = session.fixture.player_vocabulary();
            let visible_round = json!({
                "before_seq":0,
                "actor_outcomes": [{"actor_id": actor, "authority": {"event_id": event_id}}],
                "player_view": heard,
            });
            let visible = render_console_output(vocabulary, "/wait", &visible_round);
            assert!(visible.contains(&format!("{name}：Hello.")) && visible.contains(start));
            assert_eq!(
                render_round(vocabulary, &round_display(&visible_round)),
                visible
            );

            let action = session.dispatch(&format!("去{destination}")).unwrap();
            assert_eq!(action["player_action"], "MODEL_PROPOSED");
            assert_eq!(action["decision"]["action"]["kind"], "MOVE");
            assert_eq!(action["player_view"]["location_id"], destination_id);
            assert!(
                session
                    .handle_line("/look")
                    .contains(&format!("你在 {destination}"))
            );

            let expected = session.look().unwrap()["view"].clone();
            let round = json!({
                "actor_outcomes": [{"actor_id": actor, "decision": {"kind": "idle"}}],
                "before_seq":session.runtime.projection().unwrap().seq,
                "player_view": expected,
            });
            // An idle outcome with no new receipt must not re-announce the
            // actor (or even the previous, genuinely observed utterance).
            let vocabulary = session.fixture.player_vocabulary();
            let foreground = render_console_output(vocabulary, "/wait", &round);
            assert!(foreground.contains(&format!("玩家当前：{destination}")));
            assert!(!foreground.contains(name) && !foreground.contains("Hello."));
            assert_eq!(render_round(vocabulary, &round_display(&round)), foreground);

            drop(session);
            assert_eq!(replay_session(&root).unwrap()["player_view"], expected);
            let mut reopened = ProductSession::open(&root, None).unwrap();
            assert!(reopened.handle_line("/look").contains(destination));
            drop(reopened);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn replay_and_play_reject_missing_or_uninitialized_open_database() {
        for (label, empty, replay) in [
            ("missing-replay", false, true),
            ("missing-play", false, false),
            ("empty-replay", true, true),
            ("empty-play", true, false),
        ] {
            let (root, session) = test_session(label);
            drop(session);
            let path = root.join(OPEN_DB);
            fs::remove_file(&path).unwrap();
            if empty {
                File::create(&path).unwrap();
            }
            let error = if replay {
                replay_session(&root).unwrap_err()
            } else {
                ProductSession::open(&root, None).err().unwrap()
            };
            assert_eq!(
                error.code(),
                if empty {
                    "CORRUPT_STATE"
                } else {
                    "STORAGE_ERROR"
                }
            );
            if empty {
                assert!(fs::read(&path).unwrap().is_empty());
            } else {
                assert!(!path.exists());
            }
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn replay_verifies_history_without_recovering_writer_journal() {
        let (root, session) = test_session("replay-recovery");
        let path = root.join(OPEN_DB);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO open_v1_settlement_journal(group_id,winner_job_id,losers_json,state)
             VALUES ('test-uncommitted','test-winner','[]','PREPARED')",
            [],
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        let expected = session.look().unwrap();
        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(
            replay["replayed_seq"],
            session.runtime.projection().unwrap().seq
        );
        assert_eq!(replay["player_view"], expected["view"]);
        assert_eq!(fs::read(&path).unwrap(), before);
        let journal_count = || {
            conn.query_row(
                "SELECT COUNT(*) FROM open_v1_settlement_journal",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        };
        assert_eq!(journal_count(), 1);
        drop(session);
        drop(ProductSession::open(&root, None).unwrap());
        assert_eq!(journal_count(), 0);
        drop(conn);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replay_rejects_corrupt_mismatched_and_unsupported_history_without_repair() {
        for (label, sql, code) in [
            (
                "digest",
                "UPDATE open_v1_projections SET state_digest='invalid' WHERE id=0",
                "CORRUPT_STATE",
            ),
            (
                "identity",
                "UPDATE open_v1_meta SET value='other-branch' WHERE key='branch_id'",
                "INVALID_REFERENCE",
            ),
            (
                "version",
                "UPDATE open_v1_meta SET value='unknown' WHERE key='schema_version'",
                "UNSUPPORTED_VERSION",
            ),
            (
                "missing-projection",
                "DROP TABLE open_v1_projections",
                "CORRUPT_STATE",
            ),
        ] {
            let (root, session) = test_session(label);
            drop(session);
            let path = root.join(OPEN_DB);
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(sql).unwrap();
            drop(conn);
            let before = fs::read(&path).unwrap();
            assert_eq!(replay_session(&root).unwrap_err().code(), code);
            assert_eq!(fs::read(&path).unwrap(), before);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn replay_preserves_existing_genesis_metadata_defaults_without_writes() {
        let (root, session) = test_session("legacy-replay-defaults");
        let expected = replay_session(&root).unwrap();
        drop(session);
        let path = root.join(OPEN_DB);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "DELETE FROM open_v1_meta WHERE key LIKE 'lineage_%' OR key='paused' OR key='job_high_water'",
            [],
        )
        .unwrap();
        drop(conn);
        let before = fs::read(&path).unwrap();
        assert_eq!(replay_session(&root).unwrap(), expected);
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(feature = "live-model"))]
    #[test]
    fn offline_build_refuses_live_config_before_binding_the_session() {
        let (root, session) = test_session("offline-live-config");
        let previous = fs::read(root.join(SLOT_FILE)).unwrap();
        drop(session);
        assert_eq!(
            ProductSession::open(&root, Some(&root.join("missing-live.json")))
                .err()
                .unwrap()
                .code(),
            "LIVE_MODEL_UNAVAILABLE"
        );
        assert_eq!(fs::read(root.join(SLOT_FILE)).unwrap(), previous);
        drop(ProductSession::open(&root, None).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn live_binding_cannot_be_dropped_or_reused_on_a_fork() {
        let (root, session) = test_session("live-binding");
        let mut slots = session.slots.clone();
        slots.live_binding = Some("parent-approval".into());
        write_json(&root.join(SLOT_FILE), &slots).unwrap();
        drop(session);
        assert_eq!(
            ProductSession::open(&root, None).err().unwrap().code(),
            "LIVE_AUTH_BLOCKED"
        );
        let child = slots.fork_child();
        assert_eq!(
            child
                .check_live_binding(Some("parent-approval"))
                .unwrap_err()
                .code(),
            "LIVE_AUTH_BLOCKED"
        );
        assert_eq!(
            child.check_live_binding(None).unwrap_err().code(),
            "LIVE_AUTH_BLOCKED"
        );
        child.check_live_binding(Some("child-approval")).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn product_writer_lock_survives_until_session_is_dropped() {
        let (root, session) = test_session("writer-lock");
        assert_eq!(
            ProductSession::open(&root, None).err().unwrap().code(),
            "WRITER_NOT_ACTIVE"
        );
        drop(session);
        drop(ProductSession::open(&root, None).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reporting_ledger_failure_does_not_fail_committed_speech_or_reopen() {
        let (root, mut session) = test_session("reporting-ledger-failure");
        let before = session.runtime.projection().unwrap().seq;
        fs::remove_file(root.join(LIVE_LEDGER_FILE)).unwrap();
        fs::create_dir(root.join(LIVE_LEDGER_FILE)).unwrap();

        let speech = session.dispatch("/say mirror-check").unwrap();
        assert!(speech["event_id"].is_string());
        assert_eq!(session.runtime.projection().unwrap().seq, before + 1);
        session.dispatch("/quit").unwrap();
        drop(session);

        let reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.runtime.projection().unwrap().seq, before + 1);
        assert_eq!(reopened.host.reserved_provider_call_count().unwrap(), 0);
        let primary = fs::read(root.join(SLOT_FILE)).unwrap();
        drop(reopened);
        fs::remove_dir(root.join(LIVE_LEDGER_FILE)).unwrap();
        drop(ProductSession::open(&root, None).unwrap());
        assert_eq!(fs::read(root.join(LIVE_LEDGER_FILE)).unwrap(), primary);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_slot_publication_recovers_cursor_without_resend() {
        let (root, mut session) = test_session("interrupted-slot-publication");
        let before = session.runtime.projection().unwrap().seq;
        let pending = session
            .host
            .prepare_call(ResearchRole::ActorIntent, "interrupted-call")
            .unwrap();
        let request = b"synthetic request";
        let request_digest = crate::open_execution::digest_bytes(request);
        session
            .host
            .reserve_product_provider_send(&pending.call_id, &request_digest, request, Some(1))
            .unwrap();
        let slot_id = "product-player-slot-r0-s0";
        let slot = SlotRecord {
            scheduled: false,
            state: "in_flight".into(),
            actor_id: "player".into(),
            job_id: pending.job_id.clone(),
            step_index: 0,
            call_id: None,
            provider_mode: Some(session.mode.label().into()),
            summary_digest: None,
            external_request: false,
            error: None,
            nonce: None,
            request_digest: None,
            response_digest: None,
            provider_request_id: None,
            reported_model: None,
            authority_event_id: None,
            authority_status: None,
            execution_status: None,
        };
        session.slots.slots.insert(slot_id.into(), slot);
        // Materialize the boundary after primary publication but before cursor
        // or reporting publication. No HTTP transport is invoked.
        write_json_atomically(&root.join(SLOT_FILE), &session.slots).unwrap();
        let stale_cursor: CursorFile = read_json(&root.join(CURSOR_FILE)).unwrap();
        assert_eq!(stale_cursor.next_step, 0);
        drop(session);

        let mut reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.cursor.next_step, 1);
        assert_eq!(reopened.slots.slots[slot_id].state, "unknown");
        assert_eq!(reopened.host.reserved_provider_call_count().unwrap(), 1);
        assert_eq!(reopened.host.http_response_count().unwrap(), 0);
        assert_eq!(reopened.runtime.projection().unwrap().seq, before);
        assert_eq!(reopened.allocate_step().unwrap(), 1);
        assert_eq!(reopened.slots.slots[slot_id].state, "unknown");
        let next = reopened
            .host
            .prepare_call(ResearchRole::ActorIntent, "next-call")
            .unwrap();
        assert_eq!(
            reopened
                .host
                .reserve_product_provider_send(&next.call_id, &request_digest, request, Some(1))
                .err()
                .unwrap()
                .code(),
            "LIMIT_REACHED"
        );
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn primary_ledger_publication_failure_stops_before_cursor_publication() {
        let (root, mut session) = test_session("primary-ledger-failure");
        let cursor_before = fs::read(root.join(CURSOR_FILE)).unwrap();
        let mirror_before = fs::read(root.join(LIVE_LEDGER_FILE)).unwrap();
        fs::remove_file(root.join(SLOT_FILE)).unwrap();
        fs::create_dir(root.join(SLOT_FILE)).unwrap();
        session.allocate_step().unwrap();

        assert_eq!(
            session.persist_cursor_and_slots().unwrap_err().code(),
            "STORAGE_ERROR"
        );
        assert_eq!(fs::read(root.join(CURSOR_FILE)).unwrap(), cursor_before);
        assert_eq!(
            fs::read(root.join(LIVE_LEDGER_FILE)).unwrap(),
            mirror_before
        );
        assert_eq!(session.host.reserved_provider_call_count().unwrap(), 0);
        drop(session);
        assert!(ProductSession::open(&root, None).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn atomic_json_publication_ignores_abandoned_temporary_file() {
        let (root, session) = test_session("abandoned-publication");
        let original = fs::read(root.join(CURSOR_FILE)).unwrap();
        let abandoned = root.join("cursor.json.tmp-abandoned");
        fs::write(&abandoned, b"{").unwrap();
        drop(session);
        let mut reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(fs::read(root.join(CURSOR_FILE)).unwrap(), original);
        assert_eq!(fs::read(&abandoned).unwrap(), b"{");
        reopened.cursor.next_step = 4;
        reopened.persist_cursor_and_slots().unwrap();
        let cursor: CursorFile = read_json(&root.join(CURSOR_FILE)).unwrap();
        assert_eq!(cursor.next_step, 4);
        drop(reopened);
        let reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.cursor.next_step, 4);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn product_call_budget_counts_reserved_calls_after_reopen() {
        let (root, mut session) = test_session("live-call-budget");
        let first = session
            .host
            .prepare_call(ResearchRole::ActorIntent, "first-call")
            .unwrap();
        let first_body = b"first";
        let first_digest = crate::open_execution::digest_bytes(first_body);
        session
            .host
            .reserve_product_provider_send(&first.call_id, &first_digest, first_body, Some(1))
            .unwrap();
        drop(session);
        let mut session = ProductSession::open(&root, None).unwrap();
        let next = session
            .host
            .prepare_call(ResearchRole::MindInterpreter, "next-call")
            .unwrap();
        let next_body = b"next";
        let next_digest = crate::open_execution::digest_bytes(next_body);
        assert_eq!(
            session
                .host
                .reserve_product_provider_send(&next.call_id, &next_digest, next_body, Some(1))
                .err()
                .unwrap()
                .code(),
            "LIMIT_REACHED"
        );
        assert_eq!(session.host.reserved_provider_call_count().unwrap(), 1);
        assert_eq!(session.host.http_response_count().unwrap(), 0);
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejected_http_response_is_counted_after_reopening() {
        let (root, mut session) = test_session("http-response-count");
        let pending = session
            .host
            .prepare_call(ResearchRole::ActorIntent, "rejected-http-response")
            .unwrap();
        let request_digest = crate::open_execution::digest_bytes(b"request");
        session
            .host
            .reserve_provider_send_with_body(&pending.call_id, &request_digest, b"request")
            .unwrap();
        let response = crate::provider::TransportResponseCapture::new(
            &pending.call_id,
            &request_digest,
            200,
            "application/json",
            b"invalid JSON".to_vec(),
        );
        session
            .host
            .capture_transport_response_body(&response)
            .unwrap();
        session
            .host
            .classify_transport_response(&response, "INVALID_PROVIDER_RESPONSE")
            .unwrap();
        assert_eq!(session.status().unwrap()["http_response_count"], 1);
        assert_eq!(session.status().unwrap()["real_post_count"], 0);
        drop(session);
        let reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.status().unwrap()["http_response_count"], 1);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn player_identity_is_stable_and_separate_from_npcs() {
        let (root, session) = test_session("identity");
        let banner = session.banner();
        let identity = banner["player_identity"]
            .as_str()
            .expect("banner exposes player identity");
        assert!(identity.starts_with("player-"));
        assert!(!PRODUCT_NPC_IDS.contains(&identity));

        drop(session);
        let reopened = ProductSession::open(&root, None).expect("reopen product session");
        let reopened_banner = reopened.banner();
        assert_eq!(reopened_banner["player_identity"].as_str(), Some(identity));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn natural_language_keeps_original_goal_conditions_and_composite_steps() {
        let (root, mut session) = test_session("intent");
        let input = "先去阅览室，再检查档案柜；如果登记通过再申请查阅档案";
        consequence_tests::next_player(
            json!({"kind":"act","action":{"kind":"MOVE","destination_id":"loc-mirror"}}),
        );
        let output = session.dispatch(input).expect("natural-language dispatch");

        assert_eq!(output["player_action"], "MODEL_PROPOSED");
        assert_eq!(output["input"], input);
        assert_eq!(output["intent"]["original_text"], input);
        assert_eq!(output["intent"]["conditions"].as_array().unwrap().len(), 1);
        assert_eq!(output["intent"]["steps"].as_array().unwrap().len(), 3);
        assert_ne!(output["authority"]["intent_id"], Value::Null);
        assert_ne!(
            output["authority"]["intent_id"],
            output["intent"]["action_intent"]["intent_id"]
        );
        assert_eq!(
            output["execution_summary"]["requested_plan_steps"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn offline_mind_fixture_reads_the_ordered_current_task_message() {
        let body = json!({
            "messages": [
                {
                    "role": "user",
                    "content": r#"{"section":"dynamic_state","fields":[]}"#
                },
                {
                    "role": "user",
                    "content": r#"{"section":"current_task","task":{"actor_id":"npc-a","source_receipt_refs":["receipt-1"]}}"#
                }
            ]
        });

        let (_, task) = offline::ordered_input(&body).expect("ordered task");
        assert_eq!(task["actor_id"], "npc-a");
        assert_eq!(task["source_receipt_refs"][0], "receipt-1");
    }

    #[test]
    fn composite_execution_reports_completed_and_unfinished_steps() {
        let (root, mut session) = test_session("partial");
        consequence_tests::next_player(json!({"kind":"act","action":{
            "kind":"INTERACT","target_id":"note-paper","affordance_id":"inspect_note","arguments":{}
        }}));
        let output = session
            .dispatch("检查纸条，然后去档案室")
            .expect("composite natural-language dispatch");
        let completed = output["execution_summary"]["completed_steps"]
            .as_array()
            .expect("completed steps");
        let unfinished = output["execution_summary"]["unfinished_steps"]
            .as_array()
            .expect("unfinished steps");

        assert_eq!(output["intent"]["steps"].as_array().unwrap().len(), 2);
        assert_eq!(
            output["execution_summary"]["requested_plan_steps"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(!completed.is_empty());
        assert!(!unfinished.is_empty());
        assert!(output["execution_summary"]["partial_failure"] == true);
        assert_eq!(completed[0]["status"], "accepted");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn forked_common_history_can_prepare_actor_context() {
        let parent_root = std::env::temp_dir().join(format!(
            "realworld-product-demo-fork-parent-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("test clock")
                .as_nanos()
        ));
        let child_root = parent_root.with_file_name(format!(
            "{}-child",
            parent_root.file_name().unwrap().to_string_lossy()
        ));
        init_session_for_world(&parent_root, SNOWBOUND_INN_WORLD_ID)
            .expect("initialize fork parent");
        let mut parent = ProductSession::open(&parent_root, None).expect("open fork parent");
        parent.wait_round().expect("advance common history");
        parent
            .fork(child_root.to_str().expect("child path"))
            .expect("create product fork");

        let mut child = ProductSession::open(&child_root, None).expect("open product fork");
        let replay = replay_session(&child_root).expect("replay fork beside writer");
        assert_eq!(replay["live_posts"], 0);
        assert_eq!(replay["branch_id"], child.meta.branch_id);
        assert_eq!(
            replay["replayed_seq"],
            child.runtime.projection().unwrap().seq
        );
        assert_eq!(replay["player_view"], child.look().unwrap()["view"]);
        let sources = product_actor_sources(&child.runtime, &child.fixture, "keeper-yan")
            .expect("build forked actor sources");
        assert!(
            sources
                .scoped_sources
                .iter()
                .any(|source| source.kind == "scoped_fork_retrieval")
        );
        let prepared = child
            .runtime
            .prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources(
                &mut child.host,
                ResearchRole::ActorIntent,
                "fork-context-test-job",
                "keeper-yan",
                &child.meta.pack_digest,
                &sources.authoritative_public_sources,
                &sources.scoped_sources,
            );
        assert!(prepared.is_ok(), "fork context rejected: {prepared:?}");
        let _ = fs::remove_dir_all(parent_root);
        let _ = fs::remove_dir_all(child_root);
    }

    fn audit_rows_containing(path: &Path, needle: &str) -> i64 {
        let conn =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("open project audit table");
        conn.query_row(
            "SELECT COUNT(*) FROM open_v1_audit WHERE json LIKE ?1",
            [format!("%{needle}%")],
            |row| row.get::<_, i64>(0),
        )
        .expect("count audit rows")
    }

    #[test]
    fn failed_control_audit_rolls_back_world_epoch_and_fences_product_commands() {
        let (root, mut session) = test_session("control-audit-failure");
        let before = session.runtime.run_epoch();
        let head = session.runtime.projection().unwrap().head_digest;
        let conn = rusqlite::Connection::open(root.join(OPEN_DB)).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER abort_pause_audit BEFORE INSERT ON open_v1_audit
             WHEN NEW.id LIKE 'audit-control-pause-%'
             BEGIN SELECT RAISE(ABORT, 'synthetic fault'); END;",
        )
        .unwrap();

        let (output, error) = session.handle_line_with_error("/pause");
        assert_eq!(error.unwrap().code(), "STORAGE_ERROR");
        assert!(output.contains("STORAGE_ERROR"));
        assert_eq!(session.runtime.run_epoch(), before);
        assert!(!session.runtime.is_paused().unwrap());
        assert!(session.host.is_paused());
        assert!(session.control_fenced);
        assert_eq!(
            session.dispatch("/resume").unwrap_err().code(),
            "OPEN_BLOCKED"
        );
        assert_eq!(session.wait_round().unwrap_err().code(), "OPEN_BLOCKED");
        assert_eq!(session.runtime.projection().unwrap().head_digest, head);
        assert_eq!(audit_rows_containing(&root.join(OPEN_DB), "PAUSED"), 0);
        drop(conn);
        drop(session);
        fs::remove_dir_all(root).unwrap();
    }

    /// Regression for the reported "`/resume` is permanently dead after a
    /// pause/reopen, `WRITER_NOT_ACTIVE`" defect.
    ///
    /// The product lifecycle must survive a closed paused session: reopening
    /// keeps both writers paused, `/resume` reopens them, both run epochs move
    /// forward, the Open audit carries a `REOPENED` control record, and the
    /// session can write again — all without weakening the paused guard that
    /// still refuses `/wait` before the resume.
    #[test]
    fn resume_after_pause_and_quit_reopens_both_writers_and_keeps_playing() {
        let root = std::env::temp_dir().join(format!(
            "realworld-product-demo-resume-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("test clock")
                .as_nanos()
        ));
        init_session(&root).expect("initialize resume session");
        let mut session = ProductSession::open(&root, None).expect("open resume session");
        session.dispatch("/look").expect("look before pause");
        session.dispatch("/pause").expect("pause session");
        let research_epoch_paused = session
            .host
            .head()
            .run_epoch
            .parse::<u64>()
            .expect("research epoch parses");
        let open_epoch_paused = session.runtime.run_epoch();
        session.dispatch("/quit").expect("quit paused session");
        drop(session);

        let mut reopened = ProductSession::open(&root, None).expect("reopen closed session");
        assert!(reopened.host.is_paused(), "reopened research writer paused");
        assert!(
            reopened.runtime.is_paused().expect("open paused flag"),
            "reopened open writer paused"
        );
        let refused = reopened
            .dispatch("/wait")
            .expect_err("paused writer refuses /wait");
        assert_eq!(refused.code(), "WRITER_NOT_ACTIVE");

        let resumed = reopened
            .dispatch("/resume")
            .expect("resume reopened session");
        assert_eq!(resumed["status"], "running");
        assert!(!reopened.host.is_paused(), "research writer resumed");
        assert!(
            !reopened.runtime.is_paused().expect("open paused flag"),
            "open writer resumed"
        );
        let research_epoch_resumed = reopened
            .host
            .head()
            .run_epoch
            .parse::<u64>()
            .expect("research epoch parses");
        assert!(
            research_epoch_resumed > research_epoch_paused,
            "research run epoch advanced {research_epoch_paused} -> {research_epoch_resumed}"
        );
        assert!(
            reopened.runtime.run_epoch() > open_epoch_paused,
            "open run epoch advanced {open_epoch_paused} -> {}",
            reopened.runtime.run_epoch()
        );
        assert!(
            audit_rows_containing(&root.join(OPEN_DB), "REOPENED") >= 1,
            "reopen control audit record is durable"
        );

        let seq_before = reopened.runtime.projection().expect("projection").seq;
        reopened.dispatch("/wait").expect("write after resume");
        let seq_after = reopened.runtime.projection().expect("projection").seq;
        assert!(seq_after > seq_before, "world accepted events after resume");
        reopened.dispatch("/quit").expect("quit resumed session");
        drop(reopened);

        let replay = replay_session(&root).expect("replay resumed session");
        assert_eq!(replay["mode"], "REPLAY");
        assert!(
            replay["replayed_seq"].as_u64().unwrap_or(0) > 0,
            "replay reproduces the post-resume history"
        );
        let _ = fs::remove_dir_all(root);
    }

    /// Regression for the packaging trap behind the same report: a UTF-8 BOM on
    /// the first piped line used to demote `/resume` to natural language, which
    /// then hit the (correct) paused-writer refusal. The mark must be ignored,
    /// while the paused guard itself must keep refusing real player input.
    #[test]
    fn byte_order_mark_prefixed_command_lines_still_run_as_commands() {
        let (root, mut session) = test_session("bom-command");
        let paused = session.handle_line("\u{feff}/pause");
        assert!(
            paused.contains("paused"),
            "BOM-prefixed /pause was not treated as a command: {paused}"
        );
        assert!(session.host.is_paused(), "pause took effect");

        let refused = session.handle_line("/wait");
        assert!(
            refused.contains("WRITER_NOT_ACTIVE"),
            "paused writer still refuses natural-language rounds: {refused}"
        );

        let resumed = session.handle_line("\u{feff}/resume");
        assert!(
            resumed.contains("running"),
            "BOM-prefixed /resume was not treated as a command: {resumed}"
        );
        assert!(!session.host.is_paused(), "resume took effect");
        assert!(
            !session.runtime.is_paused().expect("open paused flag"),
            "open writer resumed"
        );
        let _ = fs::remove_dir_all(root);
    }
}
