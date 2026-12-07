//! The sole authority: all domain mutations and control fences share one SQLite writer sequence.
use crate::{
    Ack, AuthContext, AuthorizedView, Binding, Error, FaultPoint, PauseAck, QueryRequest, Result,
    RetrievalRequest, RetrievalResponse, RunStatus,
    authority_fence::AuthorityFence,
    authority_registry::{
        AuthorityKey, AuthorityRegistry, AuthorityState, FencePurpose, TransferPhase,
    },
    domain::*,
    storage,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(all(feature = "fault-injection", debug_assertions))]
use std::{thread, time::Duration};

fn read_observation_feed(
    conn: &Connection,
    auth: &AuthContext,
    cursor: Option<&str>,
) -> Result<crate::ObservationFeed> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let (state, _) = load_checked(&tx)?;
    let observer_id = crate::observation::observer_id(auth)?;
    let feed = crate::observation::build_feed(&state, &observer_id)?;
    if cursor.is_some_and(|cursor| cursor != feed.public_cursor) {
        return Err(Error::new("INVALID_CURSOR"));
    }
    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(feed)
}

#[derive(Debug)]
pub struct Runtime {
    pub(crate) conn: Connection,
    pub(crate) fault: Option<FaultPoint>,
    writer_mode: RuntimeWriterMode,
}

#[derive(Debug, Clone)]
enum RuntimeWriterMode {
    Legacy,
    Managed {
        registry: AuthorityRegistry,
        expected_generation: u64,
    },
}

pub(crate) struct RuntimeWriteTransaction<'a> {
    transaction: Option<Transaction<'a>>,
    fence: Option<AuthorityFence>,
}

impl<'a> Deref for RuntimeWriteTransaction<'a> {
    type Target = Transaction<'a>;

    fn deref(&self) -> &Self::Target {
        self.transaction
            .as_ref()
            .expect("runtime write transaction already committed")
    }
}

impl DerefMut for RuntimeWriteTransaction<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.transaction
            .as_mut()
            .expect("runtime write transaction already committed")
    }
}

impl RuntimeWriteTransaction<'_> {
    pub(crate) fn commit(mut self) -> Result<()> {
        let managed = self.fence.is_some();
        let transaction = self
            .transaction
            .take()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        if managed {
            managed_test_force_hot_journal(&transaction)?;
            managed_test_hook_before("before-world-commit")?;
        }
        transaction
            .commit()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if managed {
            managed_test_hook_after_commit("after-world-commit-before-return");
        }
        if let Some(fence) = self.fence.take() {
            fence.release()?;
        }
        Ok(())
    }
}

impl Drop for RuntimeWriteTransaction<'_> {
    fn drop(&mut self) {
        if let Some(transaction) = self.transaction.take() {
            let _ = transaction.rollback();
        }
        if let Some(fence) = self.fence.take() {
            drop(fence);
        }
    }
}

#[derive(Debug)]
pub struct ReadOnlyRuntime {
    conn: Connection,
}

fn read_authorized(
    conn: &Connection,
    request: QueryRequest,
    auth: AuthContext,
) -> Result<AuthorizedView> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let (state, control) = load_checked(&tx)?;
    let view = crate::view::build_authorized_view(&state, &control, request, &auth)?;
    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(view)
}

fn ensure_debug_summaries(value: &mut Value) {
    if value.get("summaries").is_none()
        && let Some(object) = value.as_object_mut()
    {
        object.insert("summaries".into(), Value::Object(Default::default()));
    }
}

fn state_debug_value(state: &WorldState) -> Result<Value> {
    let mut value = serde_json::to_value(state).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    ensure_debug_summaries(&mut value);
    Ok(value)
}

impl ReadOnlyRuntime {
    pub(crate) fn validate(&self) -> Result<()> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let _ = load_checked(&tx)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(())
    }

    pub fn read(&self, request: QueryRequest, auth: AuthContext) -> Result<AuthorizedView> {
        read_authorized(&self.conn, request, auth)
    }

    pub fn retrieve(
        &self,
        request: RetrievalRequest,
        auth: AuthContext,
    ) -> Result<RetrievalResponse> {
        read_retrieval(&self.conn, request, auth)
    }

    pub fn read_observation_feed(
        &self,
        auth: &AuthContext,
        cursor: Option<&str>,
    ) -> Result<crate::ObservationFeed> {
        read_observation_feed(&self.conn, auth, cursor)
    }

    pub fn render_narration(
        &self,
        auth: &AuthContext,
        request: &crate::NarrationRequest,
    ) -> Result<crate::NarrationResult> {
        read_narration(&self.conn, auth, request)
    }
}

fn read_narration(
    conn: &Connection,
    auth: &AuthContext,
    request: &crate::NarrationRequest,
) -> Result<crate::NarrationResult> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let (state, _) = load_checked(&tx)?;
    let result = crate::observation::render_narration(&state, auth, request)?;
    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(result)
}

fn read_retrieval(
    conn: &Connection,
    request: RetrievalRequest,
    auth: AuthContext,
) -> Result<RetrievalResponse> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let (state, control) = load_checked(&tx)?;
    let target = match &request.target {
        crate::RetrievalTarget::SelfView => QueryRequest::self_view(),
        crate::RetrievalTarget::Actor(actor_id) => QueryRequest::actor(actor_id.clone()),
    };
    let view = match crate::view::build_authorized_view(&state, &control, target, &auth)? {
        AuthorizedView::Actor(view) => view,
        AuthorizedView::Research(_) => return Err(Error::new("UNSUPPORTED_ACTION")),
    };
    let events = storage::read_events(&tx)?;
    let derived_record_known_at_ms = crate::retrieval::derived_record_known_at(&view, &events)?;
    let bound_request = request.bind_known_at(state.sim_time_ms)?;
    let mut response = if derived_record_known_at_ms.is_empty() {
        crate::retrieval::retrieve_actor_view(
            &view,
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &bound_request,
        )?
    } else {
        crate::retrieval::retrieve_actor_view_with_record_times(
            &view,
            &state.world_identity.world_id,
            &state.world_identity.branch_id,
            &bound_request,
            &derived_record_known_at_ms,
        )?
    };
    response.retrieval_version = state.versions.retrieval_version.clone();
    loop {
        let serialized = serde_json::to_vec(&response).map_err(|_| Error::new("INVALID_SCHEMA"))?;
        if response.output_bytes == serialized.len() {
            break;
        }
        response.output_bytes = serialized.len();
    }
    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(response)
}
pub(crate) fn hash_value(value: &impl serde::Serialize) -> Result<String> {
    let v = serde_json::to_value(value).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    Ok(format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(crate::canonical_json(&v)?))
    ))
}
pub(crate) fn semantic_hash_of(state: &WorldState) -> Result<String> {
    let mut v = serde_json::to_value(state).map_err(|_| Error::new("INVALID_SCHEMA"))?;
    // Only the active branch label is excluded; all original source references stay intact.
    if let Some(identity) = v["world_identity"].as_object_mut() {
        identity.remove("branch_id");
    }
    hash_value(&v)
}

fn ids_overlap(left: &[String], right: &[String]) -> bool {
    left.iter().any(|id| right.iter().any(|other| id == other))
}

pub(crate) fn envelopes_conflict(left: &ImpactEnvelope, right: &ImpactEnvelope) -> bool {
    left.global_unknown
        || right.global_unknown
        || ids_overlap(&left.entity_ids, &right.entity_ids)
        || ids_overlap(&left.resource_ids, &right.resource_ids)
        || ids_overlap(&left.location_ids, &right.location_ids)
        || ids_overlap(&left.recipient_ids, &right.recipient_ids)
}

pub(crate) fn snapshot_value(state: &WorldState, key: &str) -> Result<String> {
    if let Some(actor_id) = key
        .strip_prefix("actor:")
        .and_then(|value| value.strip_suffix(".location_id"))
    {
        return state
            .physical_state
            .actors
            .get(actor_id)
            .map(|actor| actor.location_id.clone())
            .ok_or_else(|| Error::new("INCOMPLETE_READ_SET"));
    }
    if let Some(item_id) = key
        .strip_prefix("item:")
        .and_then(|value| value.strip_suffix(".owner_id"))
    {
        return state
            .physical_state
            .items
            .get(item_id)
            .map(|item| item.owner_id.clone())
            .ok_or_else(|| Error::new("INCOMPLETE_READ_SET"));
    }
    if let Some(item_id) = key
        .strip_prefix("item:")
        .and_then(|value| value.strip_suffix(".quantity"))
    {
        return state
            .physical_state
            .items
            .get(item_id)
            .map(|item| item.quantity.to_string())
            .ok_or_else(|| Error::new("INCOMPLETE_READ_SET"));
    }
    if let Some(actor_id) = key.strip_prefix("entity:") {
        return state
            .physical_state
            .actors
            .get(actor_id)
            .map(|actor| actor.location_id.clone())
            .ok_or_else(|| Error::new("INCOMPLETE_READ_SET"));
    }
    if let Some(item_id) = key.strip_prefix("resource:") {
        return state
            .physical_state
            .items
            .get(item_id)
            .map(|item| item.owner_id.clone())
            .ok_or_else(|| Error::new("INCOMPLETE_READ_SET"));
    }
    if let Some(location_id) = key.strip_prefix("location:") {
        return Ok(state
            .physical_state
            .locations
            .contains_key(location_id)
            .to_string());
    }
    if let Some(actor_id) = key.strip_prefix("recipient:") {
        return state
            .physical_state
            .actors
            .get(actor_id)
            .map(|actor| actor.location_id.clone())
            .ok_or_else(|| Error::new("INCOMPLETE_READ_SET"));
    }
    Err(Error::new("INCOMPLETE_READ_SET"))
}

pub(crate) fn capture_snapshot(
    state: &WorldState,
    keys: &[String],
) -> Result<AdmissionReadSnapshot> {
    let mut values = BTreeMap::new();
    for key in keys {
        values.insert(key.clone(), snapshot_value(state, key)?);
    }
    Ok(AdmissionReadSnapshot { values })
}

pub(crate) fn read_snapshot_matches(
    state: &WorldState,
    candidate: &FrontierAdmissionRecord,
) -> Result<()> {
    if candidate.read_snapshot.values.len() != candidate.read_keys.len()
        || candidate
            .read_keys
            .iter()
            .any(|key| !candidate.read_snapshot.values.contains_key(key))
    {
        return Err(Error::new("INCOMPLETE_READ_SET"));
    }
    for key in &candidate.read_keys {
        let actual = snapshot_value(state, key)?;
        if candidate.read_snapshot.values.get(key) != Some(&actual) {
            return Err(Error::new("STALE_READ_SET"));
        }
    }
    Ok(())
}

pub(crate) fn candidates_conflict(
    left: &FrontierAdmissionRecord,
    right: &FrontierAdmissionRecord,
) -> bool {
    envelopes_conflict(&left.impact_envelope, &right.impact_envelope)
        || ids_overlap(&left.read_keys, &right.write_keys)
        || ids_overlap(&right.read_keys, &left.write_keys)
        || ids_overlap(&left.write_keys, &right.write_keys)
        || left.task_id.is_some() && right.task_id.is_some() && left.task_id == right.task_id
}

pub(crate) fn progress_budget_reason(state: &WorldState) -> Option<&'static str> {
    let budget = state.frontier_progress_budget.as_ref()?;
    if state.rng_state.zero_time_steps >= crate::mock_runtime::ZERO_TIME_LIMIT
        || budget.consecutive_zero_time_or_no_progress >= crate::mock_runtime::NO_PROGRESS_LIMIT
    {
        return Some(
            if state.rng_state.zero_time_steps >= crate::mock_runtime::ZERO_TIME_LIMIT {
                "ZERO_TIME_LIMIT"
            } else {
                "NO_PROGRESS_LIMIT"
            },
        );
    }
    if budget.dispatch_opportunities_in_step >= crate::mock_runtime::MAX_EVENTS_PER_ADVANCE {
        return Some("STEP_BUDGET_LIMIT");
    }
    None
}

pub(crate) fn record_frontier_progress(
    state: &mut WorldState,
    previous_time: u64,
    made_progress: bool,
    invalid_replan: bool,
) -> Result<()> {
    let same_time = state.sim_time_ms == previous_time;
    state.rng_state.zero_time_steps = if same_time {
        state
            .rng_state
            .zero_time_steps
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
    } else {
        0
    };
    let budget = state.frontier_progress_budget.get_or_insert_default();
    budget.consecutive_zero_time_or_no_progress = if same_time || !made_progress {
        budget
            .consecutive_zero_time_or_no_progress
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
    } else {
        0
    };
    budget.consecutive_invalid_replans = if invalid_replan {
        budget
            .consecutive_invalid_replans
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
    } else {
        0
    };
    if !same_time {
        budget.dispatch_opportunities_in_step = 0;
    }
    budget.dispatch_opportunities_in_step = budget
        .dispatch_opportunities_in_step
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    Ok(())
}

pub(crate) fn admit_candidate(
    state: &mut WorldState,
    mut candidate: FrontierAdmissionRecord,
) -> Result<()> {
    if !crate::supports_frontier(&state.versions.schema_version) {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    if candidate.candidate_id.is_empty()
        || candidate.owner_id.is_empty()
        || candidate.frontier_id.is_some()
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    if let Some(existing) = state.frontier_admissions.get(&candidate.candidate_id) {
        return if existing == &candidate {
            Ok(())
        } else {
            Err(Error::new("IDEMPOTENCY_MISMATCH"))
        };
    }
    if state.frontier_groups.values().any(|group| {
        if !group.admission_closed
            || matches!(group.phase.as_str(), "settled" | "halted")
            || group.sim_time_ms != candidate.effect_time_ms
        {
            return false;
        }
        group.member_candidate_ids.iter().any(|member_id| {
            state
                .frontier_admissions
                .get(member_id)
                .is_some_and(|member| candidates_conflict(member, &candidate))
        })
    }) {
        return Err(Error::new("FRONTIER_CLOSED"));
    }
    candidate.status = "admitted".into();
    state
        .frontier_admissions
        .insert(candidate.candidate_id.clone(), candidate);
    Ok(())
}
pub(crate) fn event_hash(event: &EventRecord) -> Result<String> {
    let mut body = event.clone();
    body.post_hash.clear();
    hash_value(&body)
}
pub(crate) fn actor_of(auth: &AuthContext) -> Result<String> {
    match auth {
        AuthContext::Npc(id)
            if ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"].contains(&id.as_str()) =>
        {
            Ok(id.clone())
        }
        AuthContext::Player => Ok("player".into()),
        _ => Err(Error::new("UNAUTHORIZED")),
    }
}
pub(crate) fn research(auth: &AuthContext) -> Result<()> {
    if matches!(
        auth,
        AuthContext::Administrator | AuthContext::ResearcherReadOnly
    ) {
        Ok(())
    } else {
        Err(Error::new("UNAUTHORIZED"))
    }
}
pub(crate) fn check_binding(c: &ControlState, b: &Binding) -> Result<()> {
    if c.run_epoch != b.run_epoch {
        return Err(Error::new("STALE_EPOCH"));
    }
    if c.writer_state != "ACTIVE" || c.writer_generation != b.writer_generation {
        return Err(Error::new("WRITER_NOT_ACTIVE"));
    }
    if c.run_state != "RUNNING" {
        return Err(Error::new("NOT_RUNNING"));
    }
    Ok(())
}

const C_CONFIG_KEYS: [&str; 4] = [
    "narrative_style",
    "model_profile_ref",
    "display_preference",
    "mock_policy_profile_ref",
];

fn wall_clock_stamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().to_string())
        .unwrap_or_else(|_| "0".into())
}

fn default_config(state: &WorldState) -> crate::ConfigRevision {
    crate::ConfigRevision {
        config_scope: format!(
            "world:{}:branch:{}",
            state.world_identity.world_id, state.world_identity.branch_id
        ),
        revision: 0,
        parent_revision: 0,
        canonical_digest: hash_value(&BTreeMap::<String, String>::new()).unwrap_or_default(),
        allowed_keys: C_CONFIG_KEYS.iter().map(|key| (*key).into()).collect(),
        changed_by: "none".into(),
        recorded_wall_time: "0".into(),
        credential_ref_only: true,
        values: BTreeMap::new(),
    }
}

fn read_config(conn: &Connection, state: &WorldState) -> Result<crate::ConfigRevision> {
    let json = conn
        .query_row(
            "SELECT json FROM config_revisions WHERE id = 0",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    match json {
        Some(json) => serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")),
        None => Ok(default_config(state)),
    }
}

pub(crate) fn read_config_binding(
    conn: &Connection,
    state: &WorldState,
) -> Result<Option<(u64, String)>> {
    if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
        return Ok(None);
    }
    let config = read_config(conn, state)?;
    Ok(Some((config.revision, config.canonical_digest)))
}

fn write_config(conn: &Connection, revision: &crate::ConfigRevision) -> Result<()> {
    let json = serde_json::to_string(revision).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    conn.execute(
        "INSERT INTO config_revisions (id, json) VALUES (0, ?1) \
         ON CONFLICT(id) DO UPDATE SET json = excluded.json",
        params![json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn read_admin_draft(conn: &Connection, draft_id: &str) -> Result<Option<crate::AdminDraft>> {
    let json = conn
        .query_row(
            "SELECT json FROM admin_drafts WHERE id = ?1",
            params![draft_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    json.map(|json| serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE")))
        .transpose()
}

fn write_admin_draft(conn: &Connection, draft: &crate::AdminDraft) -> Result<()> {
    let json = serde_json::to_string(draft).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    conn.execute(
        "INSERT INTO admin_drafts (id, json) VALUES (?1, ?2) \
         ON CONFLICT(id) DO UPDATE SET json = excluded.json",
        params![draft.draft_id, json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn check_pause_fence(control: &ControlState, fence: &PauseAck) -> Result<()> {
    if control.run_state != "PAUSED" {
        return Err(Error::new("PRECONDITION_FAILED"));
    }
    if control.head_seq != fence.head_seq
        || control.run_epoch != fence.run_epoch
        || control.sim_time_ms != fence.sim_time_ms
    {
        return Err(Error::new("STALE_EPOCH"));
    }
    Ok(())
}

fn validate_intervention(state: &WorldState, effect: &crate::InterventionEffect) -> Result<()> {
    match effect {
        crate::InterventionEffect::TransferOwnedItem {
            item_id,
            from_owner_id,
            to_owner_id,
        } => {
            if item_id.is_empty() || from_owner_id.is_empty() || to_owner_id.is_empty() {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            let item = state
                .physical_state
                .items
                .get(item_id)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
            if item.owner_id != *from_owner_id || item.quantity == 0 {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
            if !state.physical_state.actors.contains_key(to_owner_id)
                && !state.physical_state.locations.contains_key(to_owner_id)
            {
                return Err(Error::new("INVALID_REFERENCE"));
            }
        }
        crate::InterventionEffect::SetArchiveDoorLocked {
            expected_locked,
            new_locked: _,
        } => {
            if state.physical_state.archive_door_locked != *expected_locked {
                return Err(Error::new("PRECONDITION_FAILED"));
            }
        }
    }
    Ok(())
}

fn intervention_digest(
    draft_id: &str,
    effect: &crate::InterventionEffect,
    reason: &str,
) -> Result<String> {
    hash_value(&json!({"draft_id": draft_id, "effect": effect, "reason": reason}))
}

fn read_checkpoint(conn: &Connection, checkpoint_id: &str) -> Result<crate::CheckpointRecord> {
    let json = conn
        .query_row(
            "SELECT json FROM checkpoints WHERE id = ?1",
            params![checkpoint_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| Error::new("STORAGE_ERROR"))?
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE"))
}

fn write_checkpoint(conn: &Connection, checkpoint: &crate::CheckpointRecord) -> Result<()> {
    let json = serde_json::to_string(checkpoint).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    conn.execute(
        "INSERT INTO checkpoints (id, json) VALUES (?1, ?2)",
        params![checkpoint.checkpoint_id, json],
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn validate_checkpoint_prefix(
    conn: &Connection,
    checkpoint: &crate::CheckpointRecord,
    source_state: &WorldState,
) -> Result<()> {
    let snapshot: WorldState = serde_json::from_value(checkpoint.state_snapshot.clone())
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    validate_state(&snapshot)?;
    if snapshot.world_identity.world_id != checkpoint.world_id
        || snapshot.world_identity.branch_id != checkpoint.branch_id
        || snapshot.sim_time_ms != checkpoint.sim_time_ms
        || hash_value(&snapshot)? != checkpoint.source_state_digest
        || semantic_hash_of(&snapshot)? != checkpoint.semantic_hash
    {
        return Err(Error::new("CHECKPOINT_NOT_FORKABLE"));
    }
    if source_state.world_identity.world_id != checkpoint.world_id
        || source_state.world_identity.branch_id != checkpoint.branch_id
    {
        return Err(Error::new("CHECKPOINT_NOT_FORKABLE"));
    }

    let genesis_hash = hash_value(&storage::read_genesis(conn)?)?;
    let events = storage::read_events(conn)?;
    let mut expected_prev = genesis_hash;
    let mut expected_seq = 1u64;
    for event in events
        .iter()
        .filter(|event| event.seq <= checkpoint.head_seq)
    {
        if event.seq != expected_seq || event.prev_hash != expected_prev {
            return Err(Error::new("CHECKPOINT_NOT_FORKABLE"));
        }
        expected_prev = event.post_hash.clone();
        expected_seq = expected_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
    }
    if expected_seq.saturating_sub(1) != checkpoint.head_seq
        || expected_prev != checkpoint.history_hash
    {
        return Err(Error::new("CHECKPOINT_NOT_FORKABLE"));
    }

    fn collect_refs(value: &Value, refs: &mut Vec<String>) {
        match value {
            Value::Object(object) => {
                for (key, child) in object {
                    let is_ref_field = key == "event_id"
                        || key.ends_with("_event_ref")
                        || key.ends_with("_event_refs")
                        || key.ends_with("_event_ids")
                        || key == "event_ids"
                        || key == "trigger_refs";
                    if is_ref_field {
                        match child {
                            Value::String(reference)
                                if reference == "genesis-01" || reference.starts_with("event-") =>
                            {
                                refs.push(reference.clone());
                            }
                            Value::Array(values) => {
                                refs.extend(values.iter().filter_map(|value| {
                                    value.as_str().and_then(|reference| {
                                        (reference == "genesis-01"
                                            || reference.starts_with("event-"))
                                        .then(|| reference.to_owned())
                                    })
                                }));
                            }
                            _ => {}
                        }
                    }
                    collect_refs(child, refs);
                }
            }
            Value::Array(values) => {
                for child in values {
                    collect_refs(child, refs);
                }
            }
            _ => {}
        }
    }

    let mut refs = Vec::new();
    collect_refs(&checkpoint.state_snapshot, &mut refs);
    let known_prefix: BTreeSet<String> = events
        .iter()
        .filter(|event| event.seq <= checkpoint.head_seq)
        .map(|event| event.event_id.clone())
        .chain(std::iter::once(
            source_state.world_identity.genesis_event_id.clone(),
        ))
        .collect();
    if refs
        .iter()
        .any(|reference| !known_prefix.contains(reference))
    {
        return Err(Error::new("CHECKPOINT_NOT_FORKABLE"));
    }
    Ok(())
}

fn rebind_branch(mut state: WorldState, branch_id: &str) -> Result<WorldState> {
    if !valid_branch_id(branch_id) || branch_id == "branch-baseline" {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    state.world_identity.branch_id = branch_id.into();
    let world_id = state.world_identity.world_id.clone();
    // Command receipts are namespace-scoped.  A fork keeps the materialized
    // checkpoint effects, but it must not inherit source-branch idempotency
    // keys that could replay an old command against the new branch.
    state.accepted_command_results.clear();
    let mut workflow_keys = BTreeMap::new();
    let workflows = std::mem::take(&mut state.action_workflows);
    for (old_key, workflow) in workflows {
        let new_key = crate::action::workflow_key(&state, &workflow.owner_id, &workflow.intent_id);
        workflow_keys.insert(old_key, new_key.clone());
        state.action_workflows.insert(new_key, workflow);
    }
    for task in state.scheduled_tasks.values_mut() {
        if let Some(old_key) = task.action_intent_id.as_mut()
            && let Some(new_key) = workflow_keys.get(old_key)
        {
            *old_key = new_key.clone();
        }
    }
    for candidate in state.frontier_admissions.values_mut() {
        if let Some(old_key) = candidate.workflow_id.as_mut()
            && let Some(new_key) = workflow_keys.get(old_key)
        {
            *old_key = new_key.clone();
        }
    }
    for job in state.mind_obligations.values_mut() {
        job.branch_id = branch_id.into();
    }
    for opportunity in state.decision_opportunities.values_mut() {
        opportunity.branch_id = branch_id.into();
    }
    for origin in state.experiment_fork_origins.values_mut() {
        origin.branch_id = branch_id.into();
    }
    for observation in state.observations.values_mut() {
        observation.public_cursor = crate::observation::observation_cursor(
            &world_id,
            branch_id,
            &observation.observer_id,
            &observation.observation_id,
            &observation.source_event_refs,
        );
    }
    for barrier in state.response_barriers.values_mut() {
        barrier.public_cursor = state
            .observations
            .get(&barrier.observation_id)
            .map(|observation| observation.public_cursor.clone())
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    }
    validate_state(&state)?;
    Ok(state)
}

fn apply_replacement(state: &mut WorldState, effect: &crate::InterventionEffect) -> Result<()> {
    validate_intervention(state, effect)?;
    match effect {
        crate::InterventionEffect::TransferOwnedItem {
            item_id,
            to_owner_id,
            ..
        } => {
            state
                .physical_state
                .items
                .get_mut(item_id)
                .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
                .owner_id = to_owner_id.clone();
        }
        crate::InterventionEffect::SetArchiveDoorLocked { new_locked, .. } => {
            state.physical_state.archive_door_locked = *new_locked;
        }
    }
    Ok(())
}

fn valid_operation_id(operation_id: &str) -> bool {
    !operation_id.is_empty()
        && operation_id.len() <= 128
        && operation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        && !matches!(
            operation_id.to_ascii_uppercase().as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

fn file_digest(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn preflight_branch_artifact_file_family(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            let file_type = metadata.file_type();
            if file_type.is_symlink() || !file_type.is_file() {
                return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
            }
            if let Err(error) = storage::preflight_sqlite_file_family(path)
                && error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN"
            {
                return Err(error);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let file_name = path
                .file_name()
                .ok_or_else(|| Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut sibling_name = file_name.to_os_string();
                sibling_name.push(suffix);
                let sibling = path.with_file_name(sibling_name);
                match std::fs::symlink_metadata(sibling) {
                    Ok(_) => return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
                }
            }
        }
        Err(_) => return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
    }
    Ok(())
}

fn verify_complete_branch_artifact(
    path: &Path,
    expected_record: &crate::BranchRegistryRecord,
    expected_checkpoint_history_hash: Option<&str>,
    expected_config: Option<&crate::ConfigRevision>,
    allowed_statuses: &[&str],
) -> Result<String> {
    let verify_error = || Error::new("BRANCH_STAGE_VERIFY_FAILED");
    storage::preflight_sqlite_file_family(path).map_err(|error| {
        if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" {
            error
        } else {
            verify_error()
        }
    })?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| verify_error())?;
    storage::configure_read_only(&conn).map_err(|_| verify_error())?;
    let tx = conn.unchecked_transaction().map_err(|_| verify_error())?;
    let (state, control) = load_checked(&tx).map_err(|_| verify_error())?;
    let actual_record = storage::read_branch_registry_record(&tx)
        .map_err(|_| verify_error())?
        .ok_or_else(verify_error)?;
    if actual_record != *expected_record
        || !allowed_statuses.contains(&actual_record.status.as_str())
        || state.world_identity.world_id != expected_record.world_id
        || state.world_identity.branch_id != expected_record.branch_id
        || (actual_record.status == "STAGED" && control.head_seq != 0)
    {
        return Err(verify_error());
    }

    let provenance_json: String = tx
        .query_row(
            "SELECT json FROM branch_provenance WHERE id = 0",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| verify_error())?
        .ok_or_else(verify_error)?;
    let provenance: Value = serde_json::from_str(&provenance_json).map_err(|_| verify_error())?;
    if provenance["operation_id"].as_str() != Some(expected_record.operation_id.as_str())
        || provenance["source_branch"].as_str() != expected_record.parent_branch_id.as_deref()
        || provenance["checkpoint_id"].as_str() != expected_record.checkpoint_id.as_deref()
        || provenance["checkpoint_history_hash"].as_str().is_none()
        || provenance["provenance_digest"].as_str()
            != Some(expected_record.provenance_digest.as_str())
    {
        return Err(verify_error());
    }

    let seal_json = storage::read_meta(&tx, "wp3c_stage_seal")
        .map_err(|_| verify_error())?
        .ok_or_else(verify_error)?;
    let seal: Value = serde_json::from_str(&seal_json).map_err(|_| verify_error())?;
    if seal["version"].as_str() != Some("wp3c.stage-seal/0.1")
        || seal["world_id"].as_str() != Some(expected_record.world_id.as_str())
        || seal["branch_id"].as_str() != Some(expected_record.branch_id.as_str())
        || seal["parent_branch_id"].as_str() != expected_record.parent_branch_id.as_deref()
        || seal["checkpoint_id"].as_str() != expected_record.checkpoint_id.as_deref()
        || seal["operation_id"].as_str() != Some(expected_record.operation_id.as_str())
        || seal["provenance_digest"].as_str() != Some(expected_record.provenance_digest.as_str())
        || seal["checkpoint_history_hash"].as_str()
            != provenance["checkpoint_history_hash"].as_str()
    {
        return Err(verify_error());
    }
    if expected_checkpoint_history_hash
        .is_some_and(|expected| seal["checkpoint_history_hash"].as_str() != Some(expected))
    {
        return Err(verify_error());
    }

    let config_json: Option<String> = tx
        .query_row(
            "SELECT json FROM config_revisions WHERE id = 0",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| verify_error())?;
    let config_digest = if let Some(json) = config_json {
        let config: crate::ConfigRevision =
            serde_json::from_str(&json).map_err(|_| verify_error())?;
        if config.config_scope
            != format!(
                "world:{}:branch:{}",
                expected_record.world_id, expected_record.branch_id
            )
        {
            return Err(verify_error());
        }
        if expected_config.is_some_and(|expected| expected != &config) {
            return Err(verify_error());
        }
        hash_value(&config).map_err(|_| verify_error())?
    } else {
        if expected_config.is_some() {
            return Err(verify_error());
        }
        "none".into()
    };
    if expected_config.is_some() && seal["config_digest"].as_str() != Some(config_digest.as_str()) {
        return Err(verify_error());
    }
    let lineage_digest =
        storage::branch_lineage_digest(&tx, expected_record).map_err(|_| verify_error())?;
    tx.commit().map_err(|_| verify_error())?;
    Ok(lineage_digest)
}

fn verify_published_branch_artifact(
    path: &Path,
    expected_lineage_digest: Option<&str>,
) -> Result<String> {
    storage::preflight_sqlite_file_family(path).map_err(|error| {
        if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" {
            error
        } else {
            Error::new("BRANCH_PUBLISH_INCOMPLETE")
        }
    })?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("BRANCH_PUBLISH_INCOMPLETE"))?;
    storage::configure_read_only(&conn).map_err(|_| Error::new("BRANCH_PUBLISH_INCOMPLETE"))?;
    let record = storage::read_branch_registry_record(&conn)
        .map_err(|_| Error::new("BRANCH_PUBLISH_INCOMPLETE"))?
        .ok_or_else(|| Error::new("BRANCH_PUBLISH_INCOMPLETE"))?;
    if record.status != "PUBLISHED" || record.parent_branch_id.is_none() {
        return Err(Error::new("BRANCH_PUBLISH_INCOMPLETE"));
    }
    drop(conn);
    let lineage_digest = verify_complete_branch_artifact(path, &record, None, None, &["PUBLISHED"])
        .map_err(|error| {
            if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" {
                error
            } else {
                Error::new("BRANCH_PUBLISH_INCOMPLETE")
            }
        })?;
    if expected_lineage_digest.is_some_and(|expected| expected != lineage_digest) {
        return Err(Error::new("BRANCH_PUBLISH_INCOMPLETE"));
    }
    Ok(lineage_digest)
}

fn branch_config_snapshot(
    state: &WorldState,
    config: Option<&crate::ConfigRevision>,
) -> Option<crate::ConfigRevision> {
    config.map(|config| {
        let mut branch_config = config.clone();
        branch_config.config_scope = format!(
            "world:{}:branch:{}",
            state.world_identity.world_id, state.world_identity.branch_id
        );
        branch_config
    })
}

fn same_path(left: &str, right: &Path) -> bool {
    std::fs::canonicalize(left).unwrap_or_else(|_| Path::new(left).to_path_buf())
        == std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf())
}

fn verify_published_child_lineage(
    path: &Path,
    record: &crate::BranchRegistryRecord,
    upgrade_legacy_record: bool,
) -> Result<String> {
    let source_path = storage::source_path_for_branch(path, &record.branch_id)?;
    let registry_path = storage::external_registry_path(&source_path)?;
    let registry = if upgrade_legacy_record {
        storage::open_external_registry(&registry_path)?
    } else {
        storage::open_external_registry_read_only(&registry_path)?
    };
    let mut operation = storage::read_external_operation(&registry, &record.operation_id)?
        .ok_or_else(|| Error::new("BRANCH_REGISTRY_UNAVAILABLE"))?;
    if operation.state != "PUBLISHED" || !same_path(&operation.final_path, path) {
        return Err(Error::new("BRANCH_REGISTRY_UNAVAILABLE"));
    }
    let lineage_digest =
        verify_published_branch_artifact(path, operation.lineage_digest.as_deref())?;
    if upgrade_legacy_record && operation.lineage_digest.is_none() {
        // Compatibility upgrade is journal-only and happens before the child
        // writer epoch transaction.  No mutable child bytes are rewritten.
        operation.lineage_digest = Some(lineage_digest.clone());
        let tx = registry
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        storage::write_external_operation(&tx, &operation)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    Ok(lineage_digest)
}

fn read_branch_provenance_source_head_seq(path: &Path) -> Result<u64> {
    storage::preflight_sqlite_file_family(path).map_err(|error| {
        if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" {
            error
        } else {
            Error::new("BRANCH_STAGE_VERIFY_FAILED")
        }
    })?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
    storage::configure_read_only(&conn).map_err(|_| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
    let tx = conn
        .unchecked_transaction()
        .map_err(|_| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
    let provenance_json: String = tx
        .query_row(
            "SELECT json FROM branch_provenance WHERE id = 0",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
    let provenance: Value = serde_json::from_str(&provenance_json)
        .map_err(|_| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
    let source_head_seq = provenance["source_head_seq"]
        .as_u64()
        .ok_or_else(|| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
    tx.commit()
        .map_err(|_| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
    Ok(source_head_seq)
}

#[allow(clippy::too_many_arguments)]
fn validate_published_retry(
    registry: &Connection,
    final_path: &Path,
    source_state: &WorldState,
    checkpoint: &crate::CheckpointRecord,
    spec: &crate::BranchRewriteSpec,
    operation_digest: &str,
    ack: &crate::BranchRewriteAck,
) -> Result<()> {
    let incomplete = || Error::new("BRANCH_PUBLISH_INCOMPLETE");
    if !final_path.exists() {
        return Err(incomplete());
    }
    let external_branch = storage::read_external_branch(registry, &spec.new_branch_id)
        .map_err(|_| incomplete())?
        .ok_or_else(incomplete)?;
    if external_branch.status != "PUBLISHED"
        || external_branch.branch_id != spec.new_branch_id
        || external_branch.world_id != source_state.world_identity.world_id
        || external_branch.parent_branch_id.as_deref()
            != Some(source_state.world_identity.branch_id.as_str())
        || external_branch.checkpoint_id.as_deref() != Some(checkpoint.checkpoint_id.as_str())
        || external_branch.operation_id != spec.operation_id
        || external_branch.provenance_digest != ack.provenance_digest
        || !same_path(&external_branch.branch_path, final_path)
    {
        return Err(incomplete());
    }
    let operation = storage::read_external_operation(registry, &spec.operation_id)
        .map_err(|_| incomplete())?
        .ok_or_else(incomplete)?;
    if operation.registry_version != storage::EXTERNAL_REGISTRY_VERSION
        || operation.state != "PUBLISHED"
        || operation.operation_digest != operation_digest
        || operation.source_world_id != source_state.world_identity.world_id
        || operation.source_branch_id != source_state.world_identity.branch_id
        || operation.checkpoint_id != checkpoint.checkpoint_id
        || operation.checkpoint_history_hash != checkpoint.history_hash
        || operation.new_branch_id != spec.new_branch_id
        || !same_path(&operation.final_path, final_path)
        || operation.stage_path.is_empty()
    {
        return Err(incomplete());
    }
    let published_ack = operation.published_ack.as_ref().ok_or_else(incomplete)?;
    if published_ack != ack
        || ack.branch_id != spec.new_branch_id
        || !same_path(&ack.branch_path, final_path)
        || ack.checkpoint_id != checkpoint.checkpoint_id
        || ack.source_history_hash != checkpoint.history_hash
        || ack.operation_digest != operation_digest
    {
        return Err(incomplete());
    }
    let expected_record = crate::BranchRegistryRecord {
        branch_id: spec.new_branch_id.clone(),
        world_id: source_state.world_identity.world_id.clone(),
        parent_branch_id: Some(source_state.world_identity.branch_id.clone()),
        checkpoint_id: Some(checkpoint.checkpoint_id.clone()),
        status: "PUBLISHED".into(),
        branch_path: final_path.display().to_string(),
        writer_generation: 1,
        run_epoch: 0,
        operation_id: spec.operation_id.clone(),
        provenance_digest: ack.provenance_digest.clone(),
    };
    let lineage_digest = verify_complete_branch_artifact(
        final_path,
        &expected_record,
        Some(&checkpoint.history_hash),
        None,
        &["PUBLISHED"],
    )
    .map_err(|error| {
        if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" {
            error
        } else {
            incomplete()
        }
    })?;
    if operation
        .lineage_digest
        .as_deref()
        .is_some_and(|expected| expected != lineage_digest)
    {
        return Err(incomplete());
    }
    if operation.lineage_digest.is_none()
        && operation.artifact_digest.as_deref() != Some(file_digest(final_path)?.as_str())
    {
        return Err(incomplete());
    }
    if read_branch_provenance_source_head_seq(final_path).map_err(|error| {
        if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" {
            error
        } else {
            incomplete()
        }
    })? != ack.source_head_seq
    {
        return Err(incomplete());
    }
    Ok(())
}
fn versions_valid(v: &Versions) -> bool {
    let has_cancellation = crate::supports_cancellation(&v.schema_version);
    let workflow_version = crate::is_workflow_version(&v.schema_version);
    let has_frontier = crate::supports_frontier(&v.schema_version);
    let autonomy_version = v.schema_version == crate::WP3B_PROTOCOL_VERSION;
    let admin_version = v.schema_version == crate::WP3C_PROTOCOL_VERSION;
    (v.schema_version == crate::LEGACY_PROTOCOL_VERSION
        || v.schema_version == crate::WP2_PROTOCOL_VERSION
        || v.schema_version == crate::WP2C_PROTOCOL_VERSION
        || has_cancellation)
        && v.rule_version == "r1.rules/0.1"
        && (workflow_version && v.reducer_version == crate::WP3A2_REDUCER_VERSION
            || has_frontier
                && ((autonomy_version && v.reducer_version == crate::WP3B_REDUCER_VERSION)
                    || (admin_version && v.reducer_version == crate::WP3C_REDUCER_VERSION)
                    || (!autonomy_version
                        && !admin_version
                        && v.reducer_version == crate::WP3A3_REDUCER_VERSION))
            || v.schema_version == crate::WP3_PROTOCOL_VERSION
                && v.reducer_version == crate::WP3_REDUCER_VERSION
            || !has_cancellation && v.reducer_version == "r1.reducer/0.1")
        && (workflow_version && v.scheduler_version == crate::WP3A2_SCHEDULER_VERSION
            || has_frontier
                && ((autonomy_version && v.scheduler_version == crate::WP3B_SCHEDULER_VERSION)
                    || (admin_version && v.scheduler_version == crate::WP3C_SCHEDULER_VERSION)
                    || (!autonomy_version
                        && !admin_version
                        && v.scheduler_version == crate::WP3A3_SCHEDULER_VERSION))
            || v.schema_version == crate::WP3_PROTOCOL_VERSION
                && v.scheduler_version == crate::WP3_SCHEDULER_VERSION
            || !has_cancellation && v.scheduler_version == "r1.scheduler/0.1")
        && ((has_frontier && v.tie_break_policy_version == crate::WP3A3_TIE_BREAK_VERSION)
            || (!has_frontier && v.tie_break_policy_version == "r1.tie-break/0.1"))
        && v.perception_version == "r1.perception/0.1"
        && (((v.schema_version == crate::WP2C_PROTOCOL_VERSION || has_cancellation)
            && v.observation_version == crate::WP2C_OBSERVATION_VERSION)
            || (v.schema_version != crate::WP2C_PROTOCOL_VERSION
                && !has_cancellation
                && v.observation_version == "r1.observation/0.1"))
        && v.mind_update_version == "r1.mind/0.1"
        && ((v.schema_version == crate::LEGACY_PROTOCOL_VERSION
            && v.retrieval_version == "r1.retrieval/0.1")
            || (v.schema_version == crate::WP2_PROTOCOL_VERSION
                && v.retrieval_version == crate::WP2_RETRIEVAL_VERSION)
            || ((v.schema_version == crate::WP2C_PROTOCOL_VERSION || has_cancellation)
                && v.retrieval_version == crate::WP2_RETRIEVAL_VERSION))
        && v.prng_version == "splitmix64/1"
}
pub(crate) fn validate_state(s: &WorldState) -> Result<()> {
    if !versions_valid(&s.versions) {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    if s.physical_state.actors.len() != 6
        || s.physical_state.locations.len() != 3
        || s.physical_state.items.len() != 2
        || s.world_identity.world_id != "world-r1-baseline"
        || !valid_branch_id(&s.world_identity.branch_id)
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    for (id, a) in &s.physical_state.actors {
        if !s.principals.contains_key(id)
            || !s.physical_state.locations.contains_key(&a.location_id)
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for item in s.physical_state.items.values() {
        if item.quantity != 1
            || !(s.physical_state.actors.contains_key(&item.owner_id)
                || s.physical_state.locations.contains_key(&item.owner_id))
        {
            return Err(Error::new("RESOURCE_CONFLICT"));
        }
    }
    for (id, r) in &s.perception_receipts {
        if id != &r.receipt_id
            || !s.principals.contains_key(&r.observer_id)
            || r.perceived_sim_time_ms > s.sim_time_ms
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    if s.versions.schema_version == crate::WP2C_PROTOCOL_VERSION
        || crate::supports_cancellation(&s.versions.schema_version)
    {
        for (id, observation) in &s.observations {
            let point_kind =
                crate::observation::ObservationPointKind::parse(&observation.point_kind)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if id != &observation.observation_id
                || observation.observer_id.is_empty()
                || !s.principals.contains_key(&observation.observer_id)
                || observation.text.is_empty() && observation.permitted_payload.is_empty()
                || observation.source_receipts.is_empty()
                || observation.source_event_refs.is_empty()
                || observation.source_receipts.iter().any(|receipt_id| {
                    s.perception_receipts.get(receipt_id).is_none_or(|receipt| {
                        receipt.observer_id != observation.observer_id
                            || !observation
                                .source_event_refs
                                .contains(&receipt.source_event_ref)
                    })
                })
                || observation.source_event_refs.iter().any(|event_id| {
                    event_id.is_empty() || !event_id.is_ascii() || event_id.len() > 128
                })
                || observation.sim_time_ms > s.sim_time_ms
                || observation.public_cursor.is_empty()
                || observation.public_cursor
                    != crate::observation::observation_cursor(
                        &s.world_identity.world_id,
                        &s.world_identity.branch_id,
                        &observation.observer_id,
                        &observation.observation_id,
                        &observation.source_event_refs,
                    )
                || (observation.response_required
                    && !matches!(
                        point_kind,
                        crate::observation::ObservationPointKind::Danger
                            | crate::observation::ObservationPointKind::Decision
                            | crate::observation::ObservationPointKind::Interaction
                    ))
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for (id, barrier) in &s.response_barriers {
            let observation = s
                .observations
                .get(&barrier.observation_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let allow_avoid = barrier.allowed_responses.len() == 2
                && barrier
                    .allowed_responses
                    .iter()
                    .filter(|choice| choice.as_str() == "allow")
                    .count()
                    == 1
                && barrier
                    .allowed_responses
                    .iter()
                    .filter(|choice| choice.as_str() == "avoid")
                    .count()
                    == 1;
            let resolution_valid = barrier
                .resolution
                .as_deref()
                .is_none_or(|choice| choice == "allow" || choice == "avoid");
            if id != &barrier.barrier_id
                || barrier.owner_id != "player"
                || !observation.response_required
                || barrier.blocked_task_id.is_empty()
                || !allow_avoid
                || !["pending", "resolved"].contains(&barrier.status.as_str())
                || !resolution_valid
                || barrier.status == "pending" && barrier.resolution.is_some()
                || barrier.status == "resolved" && barrier.resolution.is_none()
                || barrier.status == "pending"
                    && !s.scheduled_tasks.contains_key(&barrier.blocked_task_id)
                || barrier.created_event_ref.is_empty()
                || !barrier.created_event_ref.is_ascii()
                || barrier.resolved_event_ref.as_ref().is_some_and(|event_id| {
                    event_id.is_empty() || !event_id.is_ascii() || event_id.len() > 128
                })
                || barrier.status == "resolved" && barrier.resolved_event_ref.is_none()
                || barrier.status == "pending" && barrier.resolved_event_ref.is_some()
                || barrier.public_cursor != observation.public_cursor
                || barrier.public_cursor.is_empty()
                || crate::supports_cancellation(&s.versions.schema_version)
                    && barrier.status == "resolved"
                    && barrier.resolution.as_deref() == Some("avoid")
                    && !s.cancelled_tasks.contains_key(&barrier.blocked_task_id)
                || crate::supports_cancellation(&s.versions.schema_version)
                    && barrier.status == "resolved"
                    && barrier.resolution.as_deref() == Some("allow")
                    && s.cancelled_tasks.contains_key(&barrier.blocked_task_id)
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
    }
    for b in s.beliefs.values() {
        if b.confidence_bps > 10000
            || !["observation", "hearsay", "inference", "not_applicable"]
                .contains(&b.source_mode.as_str())
            || b.evidence_receipts.iter().any(|id| {
                s.perception_receipts
                    .get(id)
                    .is_none_or(|r| r.observer_id != b.owner_id)
            })
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for strategy in s.strategies.values() {
        if strategy
            .confidence_bps
            .is_some_and(|confidence| confidence > 10_000)
            || !["observation", "hearsay", "inference", "not_applicable"]
                .contains(&strategy.source_mode.as_str())
            || strategy.evidence_receipts.iter().any(|id| {
                s.perception_receipts
                    .get(id)
                    .is_none_or(|receipt| receipt.observer_id != strategy.owner_id)
            })
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for m in s.memories.values() {
        if m.evidence_receipts.iter().any(|id| {
            s.perception_receipts
                .get(id)
                .is_none_or(|r| r.observer_id != m.owner_id)
        }) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    for (id, t) in &s.scheduled_tasks {
        let marker_source = matches!(
            t.mock_effect.as_ref(),
            Some(crate::MockEffect::Marker { .. })
        );
        let planned_id_valid = t.planned_mind_job_id.as_ref().is_none_or(|planned_id| {
            !planned_id.is_empty() && planned_id.is_ascii() && planned_id.len() <= 128
        });
        if id != &t.task_id
            || t.status != "pending"
            || !s.principals.contains_key(&t.owner_id)
            || t.earliest_effect_time_ms > t.due_sim_time_ms
            || t.remaining_duration_ms != t.due_sim_time_ms.saturating_sub(s.sim_time_ms)
            || !planned_id_valid
            || marker_source != t.planned_mind_job_id.is_some()
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if let Some(goal_id) = &t.goal_id {
            let goal = s
                .goals
                .values()
                .find(|goal| goal.goal_id == *goal_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if goal.owner_id != t.owner_id
                || matches!(
                    t.mock_effect.as_ref(),
                    Some(crate::MockEffect::Communicate { recipient_id, .. })
                        if !crate::mock_runtime::goal_allows_recipient(goal_id, recipient_id)
                )
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        } else if matches!(
            t.mock_effect.as_ref(),
            Some(crate::MockEffect::Communicate { .. })
        ) {
            return Err(
                if s.versions.schema_version == crate::LEGACY_PROTOCOL_VERSION {
                    Error::new("UNSUPPORTED_VERSION")
                } else {
                    Error::new("CORRUPT_STATE")
                },
            );
        }
    }
    if !crate::supports_cancellation(&s.versions.schema_version) && !s.cancelled_tasks.is_empty() {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    for (id, cancellation) in &s.cancelled_tasks {
        if id != &cancellation.task_id
            || id.is_empty()
            || !id.is_ascii()
            || id.len() > 128
            || s.scheduled_tasks.contains_key(id)
            || cancellation.cause_task_id.is_empty()
            || !cancellation.cause_task_id.is_ascii()
            || cancellation.cause_task_id.len() > 128
            || cancellation.cancellation_event_ref.is_empty()
            || !cancellation.cancellation_event_ref.is_ascii()
            || cancellation.cancellation_event_ref.len() > 128
            || cancellation.reason.is_empty()
            || cancellation.reason.len() > 1024
            || !matches!(
                cancellation.source_kind.as_str(),
                "player_avoid" | "dependency_propagation"
            )
            || cancellation.source_kind == "player_avoid"
                && cancellation.cause_task_id != cancellation.task_id
            || cancellation.source_kind == "dependency_propagation"
                && (cancellation.cause_task_id == cancellation.task_id
                    || !s.cancelled_tasks.contains_key(&cancellation.cause_task_id))
            || s.accepted_command_results.values().any(|result| {
                result.task_id.as_deref() == Some(cancellation.task_id.as_str())
                    && result.command_kind != "PlayerResponse"
                    && !has_settled_cancelled_rejection(s, &cancellation.task_id)
            })
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    let mut planned_job_ids = BTreeSet::new();
    for task in s.scheduled_tasks.values() {
        if let Some(job_id) = &task.planned_mind_job_id
            && (s.scheduled_tasks.contains_key(job_id)
                || s.mind_obligations.contains_key(job_id)
                || !planned_job_ids.insert(job_id.as_str()))
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    for (id, job) in &s.mind_obligations {
        let mut target_set = BTreeSet::new();
        if id != &job.job_id
            || job.branch_id != s.world_identity.branch_id
            || !s.principals.contains_key(&job.holder)
            || !["pending", "accepted", "cancelled"].contains(&job.status.as_str())
            || job.layer_targets.is_empty()
            || job.layer_targets.iter().any(|layer| {
                !["personality", "belief", "strategy"].contains(&layer.as_str())
                    || !target_set.insert(layer.as_str())
            })
            || job.trigger_receipts.is_empty()
            || job.trigger_receipts.iter().any(|receipt_id| {
                s.perception_receipts
                    .get(receipt_id)
                    .is_none_or(|receipt| receipt.observer_id != job.holder)
            })
            || job.record_ids.len() != job.layer_targets.len()
            || job.record_ids.iter().any(|(layer, record_id)| {
                !job.layer_targets.contains(layer)
                    || record_id.is_empty()
                    || !record_id.is_ascii()
                    || record_id.len() > 128
            })
            || job.base_mind_versions.iter().any(|(layer, version)| {
                !["personality", "belief", "strategy"].contains(&layer.as_str())
                    || crate::parse_counter(version).is_err()
            })
            || (job.status == "pending"
                && (job.accepted_event_ref.is_some() || job.accepted_proposal_digest.is_some()))
            || (job.status == "accepted"
                && (job.accepted_event_ref.is_none() || job.accepted_proposal_digest.is_none()))
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    for (id, audit) in &s.interpretations {
        if id != &audit.audit_id
            || !s.mind_obligations.get(&audit.job_id).is_some_and(|job| {
                job.holder == audit.owner_id
                    && job.status == "accepted"
                    && job.accepted_event_ref.as_deref() == Some(audit.event_id.as_str())
            })
            || !["personality", "belief", "strategy"].contains(&audit.layer.as_str())
            || crate::parse_counter(&audit.before_version)
                .ok()
                .and_then(|before| before.checked_add(1))
                != crate::parse_counter(&audit.after_version).ok()
            || audit.evidence_receipts.iter().any(|receipt_id| {
                s.perception_receipts
                    .get(receipt_id)
                    .is_none_or(|receipt| receipt.observer_id != audit.owner_id)
            })
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    for action in s.inflight_actions.values() {
        if !s.scheduled_tasks.contains_key(&action.task_id) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
    }
    crate::action::validate_workflow_state(s)?;
    crate::summary::validate_state_summaries(s)?;
    if crate::supports_frontier(&s.versions.schema_version) {
        if s.frontier_progress_budget.is_none()
            || s.actor_fairness.len() != s.physical_state.actors.len()
            || s.actor_fairness
                .iter()
                .any(|(id, fair)| id != &fair.actor_id || !s.physical_state.actors.contains_key(id))
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        for (id, candidate) in &s.frontier_admissions {
            if id != &candidate.candidate_id
                || candidate.owner_id.is_empty()
                || !s.principals.contains_key(&candidate.owner_id)
                || candidate.read_keys.is_empty()
                || candidate.write_keys.is_empty()
                || candidate
                    .read_keys
                    .iter()
                    .any(|key| !candidate.read_snapshot.values.contains_key(key))
                || !matches!(
                    candidate.status.as_str(),
                    "admitted" | "ready" | "settled" | "cancelled" | "invalidated"
                )
                || candidate.frontier_id.as_ref().is_some_and(|group_id| {
                    !s.frontier_groups
                        .get(group_id)
                        .is_some_and(|group| group.member_candidate_ids.contains(id))
                })
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for (id, group) in &s.frontier_groups {
            if id != &group.group_id
                || group.member_candidate_ids.is_empty()
                || group
                    .member_candidate_ids
                    .windows(2)
                    .any(|pair| pair[0] >= pair[1])
                || group.member_candidate_ids.iter().any(|candidate_id| {
                    !s.frontier_admissions
                        .get(candidate_id)
                        .is_some_and(|candidate| candidate.frontier_id.as_deref() == Some(id))
                })
                || !matches!(
                    group.phase.as_str(),
                    "collecting" | "ready" | "ordered" | "settling" | "settled" | "halted"
                )
                || group.settled_index as usize > group.ordered_candidate_ids.len()
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        if s.actor_fairness.values().any(|fair| fair.service_debt > 5) {
            return Err(Error::new("CORRUPT_STATE"));
        }
    } else if !s.frontier_admissions.is_empty()
        || !s.frontier_groups.is_empty()
        || !s.actor_fairness.is_empty()
        || s.frontier_progress_budget.is_some()
    {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    Ok(())
}

fn valid_branch_id(branch_id: &str) -> bool {
    branch_id == "branch-baseline"
        || (branch_id.starts_with("branch-")
            && branch_id.len() <= 128
            && branch_id.len() > "branch-".len()
            && branch_id["branch-".len()..]
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)))
}
/// Reconstruct accepted effects, independently of adjudication and of the current projection.
pub(crate) fn replay_store(conn: &Connection) -> Result<(WorldState, String, u64)> {
    let mut state = storage::read_genesis(conn)?;
    validate_state(&state)?;
    let mut previous = hash_value(&state)?;
    let mut seq = 0u64;
    let mut known = BTreeSet::from([state.world_identity.genesis_event_id.clone()]);
    for event in storage::read_events(conn)? {
        seq = seq.checked_add(1).ok_or_else(|| Error::new("OVERFLOW"))?;
        if event.seq != seq
            || event.schema_version != state.versions.schema_version
            || event.branch_id != state.world_identity.branch_id
            || event.prev_hash != previous
            || event.post_hash != event_hash(&event)?
            || event.sim_time_ms < state.sim_time_ms
            || event.applied_effects.sim_time_ms != event.sim_time_ms
            || !versions_valid(&event.versions)
            || event.causal_parents.iter().any(|id| !known.contains(id))
            || known.contains(&event.event_id)
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let current_event_id = event.event_id.as_str();
        for receipt in event.applied_effects.perception_receipts.values() {
            if receipt.source_event_ref != current_event_id
                && !known.contains(&receipt.source_event_ref)
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        if event.schema_version == crate::WP2C_PROTOCOL_VERSION
            || crate::supports_cancellation(&event.schema_version)
        {
            for observation in event.applied_effects.observations.values() {
                if observation
                    .source_event_refs
                    .iter()
                    .any(|source| source != current_event_id && !known.contains(source))
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                for receipt_id in &observation.source_receipts {
                    let receipt = event
                        .applied_effects
                        .perception_receipts
                        .get(receipt_id)
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    if receipt.observer_id != observation.observer_id
                        || !observation
                            .source_event_refs
                            .contains(&receipt.source_event_ref)
                    {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                }
            }
            for barrier in event.applied_effects.response_barriers.values() {
                if (barrier.created_event_ref != current_event_id
                    && !known.contains(&barrier.created_event_ref))
                    || barrier.resolved_event_ref.as_ref().is_some_and(|event_id| {
                        event_id != current_event_id && !known.contains(event_id)
                    })
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
            if crate::supports_cancellation(&event.schema_version) {
                for cancellation in event.applied_effects.cancelled_tasks.values() {
                    if cancellation.cancellation_event_ref != current_event_id
                        && !known.contains(&cancellation.cancellation_event_ref)
                    {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                    if cancellation.cancellation_event_ref == current_event_id
                        && event.event_type != "PlayerResponse"
                    {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                }
            }
        }
        validate_cancellation_transition(
            &state,
            &event.applied_effects,
            event.event_type.as_str(),
            current_event_id,
        )?;
        for summary in event.applied_effects.summaries.values() {
            if summary.created_event_ref != current_event_id
                && !known.contains(&summary.created_event_ref)
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
            for receipt_id in &summary.evidence_receipts {
                let receipt = event
                    .applied_effects
                    .perception_receipts
                    .get(receipt_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if receipt.source_event_ref != current_event_id
                    && !known.contains(&receipt.source_event_ref)
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
        }
        for job in event.applied_effects.mind_obligations.values() {
            if job
                .accepted_event_ref
                .as_deref()
                .is_some_and(|id| id != current_event_id && !known.contains(id))
                || job
                    .cancellation_event_ref
                    .as_deref()
                    .is_some_and(|id| id != current_event_id && !known.contains(id))
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for audit in event.applied_effects.interpretations.values() {
            if audit.event_id != current_event_id && !known.contains(&audit.event_id) {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        if event.event_type == "MindUpdate" {
            let accepted_job = event
                .applied_effects
                .mind_obligations
                .values()
                .find(|job| job.accepted_event_ref.as_deref() == Some(current_event_id))
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let mut required_parents = BTreeSet::new();
            for audit in event
                .applied_effects
                .interpretations
                .values()
                .filter(|audit| audit.job_id == accepted_job.job_id)
            {
                for receipt_id in &audit.evidence_receipts {
                    let receipt = event
                        .applied_effects
                        .perception_receipts
                        .get(receipt_id)
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    required_parents.insert(receipt.source_event_ref.clone());
                }
            }
            for receipt_id in &accepted_job.trigger_receipts {
                let receipt = event
                    .applied_effects
                    .perception_receipts
                    .get(receipt_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                required_parents.insert(receipt.source_event_ref.clone());
            }
            if required_parents
                .iter()
                .any(|parent| !event.causal_parents.contains(parent))
            {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        for draw in &event.rng_outcomes {
            crate::parse_counter(draw)?;
        }
        validate_state(&event.applied_effects)?;
        known.insert(event.event_id.clone());
        previous = event.post_hash;
        state = event.applied_effects;
    }
    Ok((state, previous, seq))
}
pub(crate) fn load_checked(conn: &Connection) -> Result<(WorldState, ControlState)> {
    let meta_schema = storage::read_meta(conn, "schema_version")?
        .ok_or_else(|| Error::new("UNSUPPORTED_VERSION"))?;
    if meta_schema != crate::LEGACY_PROTOCOL_VERSION
        && meta_schema != crate::WP2_PROTOCOL_VERSION
        && meta_schema != crate::WP2C_PROTOCOL_VERSION
        && meta_schema != crate::WP3_PROTOCOL_VERSION
        && meta_schema != crate::WP3A2_PROTOCOL_VERSION
        && meta_schema != crate::WP3A3_PROTOCOL_VERSION
        && meta_schema != crate::WP3B_PROTOCOL_VERSION
        && meta_schema != crate::WP3C_PROTOCOL_VERSION
    {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    let state = storage::read_world_state(conn)?;
    if state.versions.schema_version != meta_schema {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    validate_state(&state)?;
    if semantic_hash_of(&state)? != storage::read_semantic_hash(conn)? {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let (replayed, _, head) = replay_store(conn)?;
    if hash_value(&state)? != hash_value(&replayed)? {
        return Err(Error::new("CORRUPT_STATE"));
    }
    storage::validate_mirrors(conn, &state)?;
    let control = storage::read_control(conn)?;
    if control.head_seq != head
        || control.sim_time_ms != state.sim_time_ms
        || !["PAUSED", "RUNNING", "CLOSED"].contains(&control.run_state.as_str())
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok((state, control))
}
pub(crate) fn fault_check(fault: Option<FaultPoint>, point: FaultPoint) -> Result<()> {
    crate::fault::maybe_exit(point);
    if fault == Some(point) {
        Err(Error::new("INJECTED_FAULT"))
    } else {
        Ok(())
    }
}

/// Resolve causal inputs before a new event is allowed to mutate any projection.
///
/// B opportunity requests may name either a committed event or an actor-owned
/// perception receipt. Receipts are only an input alias: the persisted parent
/// is always their committed source event. This keeps private receipt access
/// from becoming an arbitrary event-parent injection and makes the event
/// journal/replay invariant true at the write boundary as well as at reopen.
pub(crate) fn canonicalize_causal_parents(
    conn: &Connection,
    state: &WorldState,
    head_seq: u64,
    actor: &str,
    parents: &[String],
) -> Result<Vec<String>> {
    let events = storage::read_events(conn)?;
    let mut known = BTreeMap::new();
    for event in events {
        if event.seq > head_seq || event.branch_id != state.world_identity.branch_id {
            return Err(Error::new("CORRUPT_STATE"));
        }
        known.insert(event.event_id.clone(), event);
    }
    let mut canonical = BTreeSet::new();
    for parent in parents {
        if parent == &state.world_identity.genesis_event_id {
            canonical.insert(parent.clone());
            continue;
        }
        if known.contains_key(parent) {
            canonical.insert(parent.clone());
            continue;
        }
        let receipt = state
            .perception_receipts
            .get(parent)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if receipt.observer_id != actor {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let source = &receipt.source_event_ref;
        if source != &state.world_identity.genesis_event_id && !known.contains_key(source) {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        canonical.insert(source.clone());
    }
    Ok(canonical.into_iter().collect())
}

/// Called only inside the caller's IMMEDIATE transaction, after domain validation.
pub(crate) fn persist_event(
    conn: &Connection,
    control: &mut ControlState,
    state: WorldState,
    actor: &str,
    kind: &str,
    parents: Vec<String>,
    fault: Option<FaultPoint>,
) -> Result<Ack> {
    persist_event_with_rng(
        conn,
        control,
        state,
        actor,
        kind,
        parents,
        fault,
        Vec::new(),
    )
}

// Keep event inputs explicit so the persisted transaction boundary is easy to audit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn persist_event_with_rng(
    conn: &Connection,
    control: &mut ControlState,
    state: WorldState,
    actor: &str,
    kind: &str,
    parents: Vec<String>,
    fault: Option<FaultPoint>,
    rng_outcomes: Vec<String>,
) -> Result<Ack> {
    validate_state(&state)?;
    let seq = control
        .head_seq
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let event_id = format!("event-{seq}");
    let previous_state = storage::read_world_state(conn)?;
    let parents = if state.versions.schema_version == crate::WP3B_PROTOCOL_VERSION
        || state.versions.schema_version == crate::WP3C_PROTOCOL_VERSION
    {
        canonicalize_causal_parents(conn, &previous_state, control.head_seq, actor, &parents)?
    } else {
        parents
    };
    validate_cancellation_transition(&previous_state, &state, kind, &event_id)?;
    let previous = storage::read_events(conn)?
        .last()
        .map(|e| e.post_hash.clone())
        .unwrap_or(hash_value(&storage::read_genesis(conn)?)?);
    let event = EventRecord {
        schema_version: state.versions.schema_version.clone(),
        branch_id: state.world_identity.branch_id.clone(),
        event_id: event_id.clone(),
        seq,
        sim_time_ms: state.sim_time_ms,
        actor_id: actor.into(),
        event_type: kind.into(),
        causal_parents: parents,
        versions: state.versions.clone(),
        provenance_kind: if kind == "AdminIntervention" {
            "administrative"
        } else if kind == "MindUpdate" {
            "mind_update"
        } else if kind == "SummaryUpdate" {
            "summary_update"
        } else if kind == "MoveCompleted" {
            "world_rule"
        } else if actor == "player" {
            "player_action"
        } else {
            "npc_action"
        }
        .into(),
        rng_outcomes,
        applied_effects: state.clone(),
        prev_hash: previous,
        post_hash: String::new(),
    };
    let mut event = event;
    event.post_hash = event_hash(&event)?;
    storage::insert_event(conn, &event)?;
    fault_check(fault, FaultPoint::AfterEvent)?;
    storage::write_projection(conn, &state, &semantic_hash_of(&state)?)?;
    fault_check(fault, FaultPoint::AfterProjection)?;
    storage::write_receipts(conn, &state)?;
    fault_check(fault, FaultPoint::AfterReceipts)?;
    storage::write_tasks(conn, &state)?;
    if crate::supports_cancellation(&state.versions.schema_version) {
        storage::write_cancelled_tasks(conn, &state)?;
    }
    if crate::supports_workflows(&state.versions.schema_version) {
        storage::write_action_workflows(conn, &state)?;
    }
    if crate::supports_frontier(&state.versions.schema_version) {
        storage::write_frontier_mirrors(conn, &state)?;
    }
    fault_check(fault, FaultPoint::AfterTasks)?;
    storage::write_idempotency(conn, &state)?;
    fault_check(fault, FaultPoint::AfterIdempotency)?;
    storage::write_outbox(conn, &state)?;
    fault_check(fault, FaultPoint::AfterOutbox)?;
    control.head_seq = seq;
    control.sim_time_ms = state.sim_time_ms;
    storage::write_control(conn, control)?;
    Ok(Ack {
        event_seq: seq,
        event_id,
        task_id: None,
        idempotent_replay: false,
    })
}

fn invalidate_attempts(control: &mut ControlState) {
    for attempt in control.attempts.values_mut() {
        if attempt.status != "accepted" && attempt.status != "rejected" {
            attempt.result = None;
            attempt.status = "stale".into();
        }
    }
    crate::mind::invalidate_attempts(control);
}

fn record_mind_rejection(
    tx: &rusqlite::Transaction<'_>,
    control: &mut ControlState,
    attempt_id: &str,
    code: &'static str,
) -> Result<()> {
    let job_id = control
        .mind_attempts
        .get(attempt_id)
        .map(|attempt| attempt.job_id.clone())
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    let rejection_count = control.mind_rejection_counts.entry(job_id).or_insert(0);
    *rejection_count = rejection_count
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    let rejection_count = *rejection_count;
    if let Some(attempt) = control.mind_attempts.get_mut(attempt_id) {
        attempt.failure_count = rejection_count;
        attempt.validation_status = "rejected".into();
        attempt.last_failure_reason = Some(code.into());
        if rejection_count >= 2 {
            attempt.execution_status = "rejected".into();
        }
    }
    if rejection_count >= 2 {
        control.run_epoch = control
            .run_epoch
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        control.run_state = "PAUSED".into();
        control.last_pause_reason = Some("MIND_FAILURE_LIMIT".into());
        invalidate_attempts(control);
    }
    storage::write_control(tx, control)?;
    Ok(())
}

fn npc_actor(auth: &AuthContext) -> Result<String> {
    match auth {
        AuthContext::Npc(_) => actor_of(auth),
        _ => Err(Error::new("UNAUTHORIZED")),
    }
}

pub(crate) fn rewrap_attempts_with_config(
    state: &WorldState,
    control: &mut ControlState,
    config_binding: Option<(u64, String)>,
) {
    let mut previous = std::mem::take(&mut control.attempts);
    for attempt in previous.values_mut() {
        if attempt.status != "accepted" && attempt.status != "rejected" {
            attempt.result = None;
            attempt.status = "stale".into();
        }
    }
    control.attempts = previous.clone();
    for task in state
        .scheduled_tasks
        .values()
        .filter(|task| task.task_kind == "mock_decision")
    {
        let failure_count = previous
            .get(&task.task_id)
            .map(|attempt| attempt.failure_count)
            .unwrap_or(0);
        control.attempts.insert(
            task.task_id.clone(),
            MockAttemptRecord {
                run_epoch: control.run_epoch,
                writer_generation: control.writer_generation,
                status: "pending".into(),
                result: None,
                failure_count,
                last_failure_reason: previous
                    .get(&task.task_id)
                    .and_then(|attempt| attempt.last_failure_reason.clone()),
                config_revision: config_binding
                    .as_ref()
                    .map(|(revision, _)| *revision)
                    .unwrap_or_default(),
                config_digest: config_binding
                    .as_ref()
                    .map(|(_, digest)| digest.clone())
                    .unwrap_or_default(),
            },
        );
    }
}

pub(crate) fn create_initial(path: impl AsRef<Path>, state: WorldState) -> Result<Runtime> {
    create_initial_with_branch_status(path, state, "PUBLISHED")
}

pub(crate) fn create_initial_with_branch_status(
    path: impl AsRef<Path>,
    state: WorldState,
    branch_status: &str,
) -> Result<Runtime> {
    if !matches!(branch_status, "PUBLISHED" | "STAGED") {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    let path = path.as_ref();
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            Error::new(if e.kind() == std::io::ErrorKind::AlreadyExists {
                "ALREADY_EXISTS"
            } else {
                "STORAGE_ERROR"
            })
        })?;
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    storage::configure(&conn)?;
    {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        storage::create_schema(&tx, &state.versions.schema_version)?;
        validate_state(&state)?;
        storage::write_meta(&tx, "schema_version", &state.versions.schema_version)?;
        storage::write_genesis(&tx, &state)?;
        storage::write_projection(&tx, &state, &semantic_hash_of(&state)?)?;
        storage::write_mirrors(&tx, &state)?;
        storage::write_control(
            &tx,
            &ControlState {
                run_epoch: 0,
                writer_generation: 1,
                run_state: "PAUSED".into(),
                writer_state: "ACTIVE".into(),
                head_seq: 0,
                sim_time_ms: 0,
                attempts: BTreeMap::new(),
                mind_attempts: BTreeMap::new(),
                mind_rejection_counts: BTreeMap::new(),
                next_mind_attempt_seq: 0,
                last_pause_reason: None,
            },
        )?;
        if state.versions.schema_version == crate::WP3C_PROTOCOL_VERSION {
            storage::write_branch_registry(
                &tx,
                &crate::BranchRegistryRecord {
                    branch_id: state.world_identity.branch_id.clone(),
                    world_id: state.world_identity.world_id.clone(),
                    parent_branch_id: None,
                    checkpoint_id: None,
                    status: branch_status.into(),
                    branch_path: path.display().to_string(),
                    writer_generation: 1,
                    run_epoch: 0,
                    operation_id: "genesis".into(),
                    provenance_digest: hash_value(&state)?,
                },
            )?;
        }
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
    }
    if state.versions.schema_version == crate::WP3C_PROTOCOL_VERSION && branch_status == "PUBLISHED"
    {
        let record = crate::BranchRegistryRecord {
            branch_id: state.world_identity.branch_id.clone(),
            world_id: state.world_identity.world_id.clone(),
            parent_branch_id: None,
            checkpoint_id: None,
            status: "PUBLISHED".into(),
            branch_path: storage::database_path(&conn)?.display().to_string(),
            writer_generation: 1,
            run_epoch: 0,
            operation_id: "genesis".into(),
            provenance_digest: hash_value(&state)?,
        };
        storage::ensure_external_branch(path, &record)?;
    }
    Ok(Runtime {
        conn,
        fault: None,
        writer_mode: RuntimeWriterMode::Legacy,
    })
}

pub(crate) fn apply_move_completion(
    state: &mut WorldState,
    task: &TaskRecord,
    action: &InflightActionRecord,
) -> Result<()> {
    let source = state
        .physical_state
        .actors
        .get(&task.owner_id)
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        .location_id
        .clone();
    if task.action_intent_id.is_some() {
        crate::action::validate_deferred_move(state, &task.owner_id, action)?;
    }
    if task.task_kind != "move"
        || source != action.source_location_id
        || !state.physical_state.locations[&action.source_location_id]
            .adjacent
            .contains(&action.destination_id)
    {
        return Err(Error::new("PRECONDITION_FAILED"));
    }

    if task.due_sim_time_ms < state.sim_time_ms {
        return Err(Error::new("MISSED_TASK_DEADLINE"));
    }
    let old_time = state.sim_time_ms;
    state.sim_time_ms = task.due_sim_time_ms;
    state
        .physical_state
        .actors
        .get_mut(&task.owner_id)
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
        .location_id = action.destination_id.clone();
    state.scheduled_tasks.remove(&task.task_id);
    state.inflight_actions.remove(&task.task_id);
    for pending in state.scheduled_tasks.values_mut() {
        pending.remaining_duration_ms = pending.due_sim_time_ms.saturating_sub(state.sim_time_ms);
    }
    state.rng_state.zero_time_steps = if state.sim_time_ms == old_time {
        state
            .rng_state
            .zero_time_steps
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?
    } else {
        0
    };
    Ok(())
}
pub(crate) fn composite(scope: &str, key: &str) -> String {
    json!([scope, key]).to_string()
}
pub(crate) fn lookup(s: &WorldState, scope: &str, key: &str, digest: &str) -> Result<Option<Ack>> {
    if let Some(r) = s.accepted_command_results.get(&composite(scope, key)) {
        if r.request_digest != digest {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        return Ok(Some(Ack {
            event_seq: r.event_seq,
            event_id: r.event_id.clone(),
            task_id: r.task_id.clone(),
            idempotent_replay: true,
        }));
    }
    Ok(None)
}

fn dependency_refers_to(state: &WorldState, dependency_id: &str, cause_task_id: &str) -> bool {
    if dependency_id == cause_task_id {
        return true;
    }
    state
        .scheduled_tasks
        .get(cause_task_id)
        .and_then(|task| task.planned_mind_job_id.as_deref())
        .is_some_and(|planned_job_id| {
            planned_job_id == dependency_id && !state.mind_obligations.contains_key(dependency_id)
        })
}

fn task_has_accepted_effect(state: &WorldState, task_id: &str) -> bool {
    state
        .mind_obligations
        .get(task_id)
        .is_some_and(|job| job.status == "accepted")
        || state.accepted_command_results.values().any(|result| {
            result.task_id.as_deref() == Some(task_id) && result.command_kind != "PlayerResponse"
        })
}

fn validate_cancellation_transition(
    previous: &WorldState,
    current: &WorldState,
    event_type: &str,
    event_id: &str,
) -> Result<()> {
    if !crate::supports_cancellation(&current.versions.schema_version) {
        return Ok(());
    }
    let new_cancellations: BTreeMap<String, CancelledTaskRecord> = current
        .cancelled_tasks
        .iter()
        .filter(|(task_id, _)| !previous.cancelled_tasks.contains_key(*task_id))
        .map(|(task_id, record)| (task_id.clone(), record.clone()))
        .collect();
    if new_cancellations.is_empty() {
        return Ok(());
    }
    if event_type != "PlayerResponse" {
        return Err(Error::new("CORRUPT_STATE"));
    }

    let mut roots = Vec::new();
    for (task_id, cancellation) in &new_cancellations {
        if cancellation.cancellation_event_ref != event_id {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let task = previous
            .scheduled_tasks
            .get(task_id)
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if task.status != "pending"
            || (task.task_kind != "mock_completion" && !has_pending_mock_admission(previous, task))
            || previous.inflight_actions.contains_key(task_id)
            || task.impact_envelope.global_unknown
            || task
                .planned_mind_job_id
                .as_ref()
                .is_some_and(|job_id| previous.mind_obligations.contains_key(job_id))
            || task_has_accepted_effect(previous, task_id)
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if crate::supports_frontier(&current.versions.schema_version)
            && previous.frontier_admissions.values().any(|candidate| {
                candidate.task_id.as_deref() == Some(task_id.as_str())
                    && !matches!(candidate.status.as_str(), "settled" | "invalidated")
            })
            && !current.frontier_admissions.values().any(|candidate| {
                candidate.task_id.as_deref() == Some(task_id.as_str())
                    && candidate.status == "cancelled"
            })
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        match cancellation.source_kind.as_str() {
            "player_avoid" if cancellation.cause_task_id == *task_id => {
                roots.push(task_id.clone());
            }
            "dependency_propagation" => {
                if previous.response_barriers.values().any(|barrier| {
                    barrier.status == "pending" && barrier.blocked_task_id == *task_id
                }) {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                let cause = new_cancellations
                    .get(&cancellation.cause_task_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if cause.source_kind != "player_avoid"
                    && cause.source_kind != "dependency_propagation"
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                if !task.dependency_ids.iter().any(|dependency_id| {
                    dependency_refers_to(previous, dependency_id, &cancellation.cause_task_id)
                }) {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
            _ => return Err(Error::new("CORRUPT_STATE")),
        }
    }
    if roots.len() != 1 {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let root_id = &roots[0];
    let exact_barrier = current
        .response_barriers
        .iter()
        .any(|(barrier_id, barrier)| {
            barrier.status == "resolved"
                && barrier.resolution.as_deref() == Some("avoid")
                && barrier.blocked_task_id == *root_id
                && barrier.resolved_event_ref.as_deref() == Some(event_id)
                && previous
                    .response_barriers
                    .get(barrier_id)
                    .is_some_and(|previous_barrier| {
                        previous_barrier.status == "pending"
                            && previous_barrier.blocked_task_id == *root_id
                    })
        });
    if !exact_barrier {
        return Err(Error::new("CORRUPT_STATE"));
    }

    for cancellation in new_cancellations.values() {
        if cancellation.source_kind != "dependency_propagation" {
            continue;
        }
        let mut cursor = cancellation.cause_task_id.clone();
        let mut seen = BTreeSet::new();
        while cursor != *root_id {
            if !seen.insert(cursor.clone()) {
                return Err(Error::new("CORRUPT_STATE"));
            }
            cursor = new_cancellations
                .get(&cursor)
                .filter(|record| record.source_kind == "dependency_propagation")
                .map(|record| record.cause_task_id.clone())
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        }
    }
    Ok(())
}

fn has_pending_mock_admission(state: &WorldState, task: &TaskRecord) -> bool {
    crate::supports_frontier(&state.versions.schema_version)
        && task.task_kind == "mock_decision"
        && state.frontier_admissions.values().any(|candidate| {
            candidate.task_id.as_deref() == Some(task.task_id.as_str())
                && !matches!(candidate.status.as_str(), "settled" | "invalidated")
        })
}

fn has_settled_cancelled_rejection(state: &WorldState, task_id: &str) -> bool {
    crate::supports_frontier(&state.versions.schema_version)
        && state.frontier_admissions.values().any(|candidate| {
            candidate.task_id.as_deref() == Some(task_id)
                && candidate.status == "settled"
                && candidate.result_reason.as_deref() == Some("CANCELLED")
        })
}

fn cancellation_closure(
    state: &WorldState,
    root: &TaskRecord,
    cancellation_event_ref: &str,
) -> Result<Vec<CancelledTaskRecord>> {
    if root.status != "pending"
        || (root.task_kind != "mock_completion" && !has_pending_mock_admission(state, root))
        || state.inflight_actions.contains_key(&root.task_id)
        || root.impact_envelope.global_unknown
        || root
            .planned_mind_job_id
            .as_ref()
            .is_some_and(|job_id| state.mind_obligations.contains_key(job_id))
    {
        return Err(Error::new("UNSUPPORTED_ACTION"));
    }
    let mut causes = BTreeMap::from([(root.task_id.clone(), root.task_id.clone())]);
    loop {
        let mut additions = Vec::new();
        for task in state.scheduled_tasks.values() {
            if causes.contains_key(&task.task_id) {
                continue;
            }
            let Some(cause_task_id) = task
                .dependency_ids
                .iter()
                .filter_map(|dependency_id| {
                    causes
                        .keys()
                        .filter(|cause_id| dependency_refers_to(state, dependency_id, cause_id))
                        .min()
                        .cloned()
                })
                .min()
            else {
                continue;
            };
            if task.status != "pending"
                || (task.task_kind != "mock_completion" && !has_pending_mock_admission(state, task))
                || state.inflight_actions.contains_key(&task.task_id)
                || task.impact_envelope.global_unknown
                || state.response_barriers.values().any(|barrier| {
                    barrier.status == "pending" && barrier.blocked_task_id == task.task_id
                })
                || task
                    .planned_mind_job_id
                    .as_ref()
                    .is_some_and(|job_id| state.mind_obligations.contains_key(job_id))
            {
                return Err(Error::new("UNSUPPORTED_ACTION"));
            }
            additions.push((task.task_id.clone(), cause_task_id));
        }
        if additions.is_empty() {
            break;
        }
        additions.sort();
        for (task_id, cause_task_id) in additions {
            causes.insert(task_id, cause_task_id);
        }
    }

    Ok(causes
        .into_iter()
        .map(|(task_id, cause_task_id)| CancelledTaskRecord {
            source_kind: if task_id == root.task_id {
                "player_avoid".into()
            } else {
                "dependency_propagation".into()
            },
            task_id,
            cause_task_id,
            cancellation_event_ref: cancellation_event_ref.into(),
            reason: "player avoid cancelled an unaccepted dependency closure".into(),
        })
        .collect())
}

// Keep each idempotency/effect field visible at the call site for auditability.
#[allow(clippy::too_many_arguments)]
pub(crate) fn remember(
    s: &mut WorldState,
    scope: &str,
    key: &str,
    digest: String,
    actor: &str,
    kind: &str,
    seq: u64,
    task: Option<String>,
) {
    s.accepted_command_results.insert(
        composite(scope, key),
        AcceptedCommandResultRecord {
            scope: scope.into(),
            command_key: key.into(),
            owner_id: actor.into(),
            command_kind: kind.into(),
            request_digest: digest,
            event_seq: seq,
            event_id: format!("event-{seq}"),
            sim_time_ms: s.sim_time_ms,
            task_id: task,
        },
    );
}
pub(crate) fn notice(s: &mut WorldState, seq: u64, actor: &str) {
    let id = format!("outbox-{seq}");
    s.outbox_obligations.insert(
        id.clone(),
        OutboxRecord {
            obligation_id: id,
            owner_id: actor.into(),
            kind: "command_result".into(),
            text: format!("event-{seq}"),
            created_sim_time_ms: s.sim_time_ms,
        },
    );
}
fn validate_managed_markers(conn: &Connection, key: &AuthorityKey) -> Result<()> {
    let version = storage::read_meta(conn, storage::AUTHORITY_CONTRACT_VERSION_KEY)?;
    let digest = storage::read_meta(conn, storage::AUTHORITY_KEY_DIGEST_KEY)?;
    if version.is_none() && digest.is_none() {
        return Err(Error::new("AUTHORITY_REQUIRED"));
    }
    if version.as_deref() != Some(storage::MANAGED_AUTHORITY_CONTRACT_VERSION)
        || digest.as_deref() != Some(key.key_digest().as_str())
    {
        return Err(Error::new("AUTHORITY_MISMATCH"));
    }
    Ok(())
}

fn managed_world_sibling(path: &Path, suffix: &str) -> Result<PathBuf> {
    let file_name = path
        .file_name()
        .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
    let mut sibling_name = file_name.to_os_string();
    sibling_name.push(suffix);
    Ok(path.with_file_name(sibling_name))
}

fn preflight_managed_mutable_world_file_family(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() || !file_type.is_file() {
        return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
    }

    let mut file = File::open(path).map_err(|_| Error::new("STORAGE_ERROR"))?;
    let mut header = [0_u8; 100];
    std::io::Read::read_exact(&mut file, &mut header).map_err(|_| Error::new("STORAGE_ERROR"))?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err(Error::new("STORAGE_ERROR"));
    }
    if header[18] == 2 && header[19] == 2 {
        return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
    }

    for suffix in ["-wal", "-shm"] {
        let sibling = managed_world_sibling(path, suffix)?;
        match fs::symlink_metadata(sibling) {
            Ok(_) => return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
        }
    }

    let journal = managed_world_sibling(path, "-journal")?;
    match fs::symlink_metadata(journal) {
        Ok(metadata) => {
            let file_type = metadata.file_type();
            if file_type.is_symlink() || !file_type.is_file() {
                return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(Error::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
    }
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn managed_test_force_hot_journal(transaction: &Transaction<'_>) -> Result<()> {
    if std::env::var("WP5B4B_MANAGED_TEST_FORCE_HOT_JOURNAL")
        .ok()
        .as_deref()
        != Some("1")
    {
        return Ok(());
    }
    transaction
        .execute_batch("PRAGMA cache_size = 8")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let original: String = transaction
        .query_row("SELECT json FROM control WHERE id = 0", [], |row| {
            row.get(0)
        })
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    let padding = "x".repeat(8 * 1024 * 1024);
    let dirty_control = format!(r#"{{"fault_injection_padding":"{padding}"}}"#);
    transaction
        .execute(
            "UPDATE control SET json = ?1 WHERE id = 0",
            params![dirty_control],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    transaction
        .execute(
            "UPDATE control SET json = ?1 WHERE id = 0",
            params![original],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn managed_test_force_hot_journal(_transaction: &Transaction<'_>) -> Result<()> {
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn managed_test_hook_before(stage: &str) -> Result<()> {
    if std::env::var("WP5B4B_MANAGED_TEST_HOOK").ok().as_deref() != Some(stage) {
        return Ok(());
    }
    let Some(arm) = std::env::var_os("WP5B4B_MANAGED_TEST_ARM") else {
        return Ok(());
    };
    if !Path::new(&arm).is_file() {
        return Ok(());
    }
    let signal = std::env::var_os("WP5B4B_MANAGED_TEST_SIGNAL")
        .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
    let release = std::env::var_os("WP5B4B_MANAGED_TEST_RELEASE")
        .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
    fs::write(signal, stage.as_bytes()).map_err(|_| Error::new("STORAGE_ERROR"))?;
    if std::env::var("WP5B4B_MANAGED_TEST_FAIL").ok().as_deref() == Some(stage) {
        return Err(Error::new("INJECTED_FAULT"));
    }
    while !Path::new(&release).exists() {
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn managed_test_hook_before(_stage: &str) -> Result<()> {
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn managed_test_hook_after_commit(stage: &str) {
    if std::env::var("WP5B4B_MANAGED_TEST_HOOK").ok().as_deref() != Some(stage) {
        return;
    }
    let Some(arm) = std::env::var_os("WP5B4B_MANAGED_TEST_ARM") else {
        return;
    };
    if !Path::new(&arm).is_file() {
        return;
    }
    let (Some(signal), Some(release)) = (
        std::env::var_os("WP5B4B_MANAGED_TEST_SIGNAL"),
        std::env::var_os("WP5B4B_MANAGED_TEST_RELEASE"),
    ) else {
        return;
    };
    let _ = fs::write(signal, stage.as_bytes());
    while !Path::new(&release).exists() {
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn managed_test_hook_after_commit(_stage: &str) {}

fn validate_managed_write_transaction(
    transaction: &Transaction<'_>,
    key: &AuthorityKey,
    expected_generation: u64,
) -> Result<(WorldState, ControlState)> {
    validate_managed_markers(transaction, key)?;
    let (state, control) = load_checked(transaction)?;
    if state.world_identity.world_id != key.world_id()
        || state.world_identity.branch_id != key.branch_id()
    {
        return Err(Error::new("AUTHORITY_MISMATCH"));
    }
    if control.writer_state != "ACTIVE" {
        return Err(Error::new("WRITER_NOT_ACTIVE"));
    }
    if control.writer_generation != expected_generation {
        return Err(Error::new("STALE_EPOCH"));
    }
    Ok((state, control))
}

fn validate_source_sealing_registry(
    registry: &AuthorityRegistry,
    operation_id: &str,
    expected_generation: u64,
) -> Result<()> {
    let control = registry.read_control()?;
    if control.state != AuthorityState::Sealing {
        return Err(Error::new("REGISTRY_STATE"));
    }
    if control.writer_generation != expected_generation {
        return Err(Error::new("STALE_EPOCH"));
    }
    let operation = registry
        .read_operation(operation_id)?
        .ok_or_else(|| Error::new("REGISTRY_STATE"))?;
    if operation.phase != TransferPhase::SourceSealing
        || operation.writer_generation != expected_generation
    {
        return Err(Error::new("TRANSFER_MISMATCH"));
    }
    Ok(())
}

fn source_seal_pause_marker(operation_id: &str) -> String {
    format!("authority_seal:{operation_id}")
}

fn apply_source_seal_pause(
    transaction: &Transaction<'_>,
    key: &AuthorityKey,
    expected_generation: u64,
    operation_id: &str,
) -> Result<PauseAck> {
    let (_, mut control) =
        validate_managed_write_transaction(transaction, key, expected_generation)?;
    let marker = source_seal_pause_marker(operation_id);
    if let Some(existing) = control.last_pause_reason.as_deref() {
        if existing == marker {
            if control.run_state == "PAUSED" {
                return Ok(PauseAck {
                    head_seq: control.head_seq,
                    sim_time_ms: control.sim_time_ms,
                    run_epoch: control.run_epoch,
                });
            }
            return Err(Error::new("TRANSFER_UNCERTAIN"));
        }
        if existing.starts_with("authority_seal:") {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
    }
    if control.run_state == "CLOSED" {
        return Err(Error::new("NOT_RUNNING"));
    }
    control.run_epoch = control
        .run_epoch
        .checked_add(1)
        .ok_or_else(|| Error::new("OVERFLOW"))?;
    control.run_state = "PAUSED".into();
    control.last_pause_reason = Some(marker);
    invalidate_attempts(&mut control);
    storage::write_control(transaction, &control)?;
    Ok(PauseAck {
        head_seq: control.head_seq,
        sim_time_ms: control.sim_time_ms,
        run_epoch: control.run_epoch,
    })
}

impl Runtime {
    pub(crate) fn begin_write(&mut self) -> Result<RuntimeWriteTransaction<'_>> {
        match self.writer_mode.clone() {
            RuntimeWriterMode::Legacy => Ok(RuntimeWriteTransaction {
                transaction: Some(storage::begin_legacy_write(&mut self.conn)?),
                fence: None,
            }),
            RuntimeWriterMode::Managed {
                registry,
                expected_generation,
            } => {
                let fence = registry.acquire_fence(FencePurpose::OrdinaryCommit)?;
                {
                    let _token =
                        fence.authorize(expected_generation, FencePurpose::OrdinaryCommit)?;
                }
                managed_test_hook_before("after-authorize-before-world-begin")?;
                let transaction = self
                    .conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                if let Err(error) = validate_managed_write_transaction(
                    &transaction,
                    registry.key(),
                    expected_generation,
                ) {
                    let _ = transaction.rollback();
                    drop(fence);
                    return Err(error);
                }
                Ok(RuntimeWriteTransaction {
                    transaction: Some(transaction),
                    fence: Some(fence),
                })
            }
        }
    }

    pub fn begin_mind(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        job_id: &str,
    ) -> Result<crate::MindInput> {
        let actor = npc_actor(auth)?;
        if job_id.is_empty() || !job_id.is_ascii() || job_id.len() > 128 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let tx = self.begin_write()?;
        let (state, mut control) = load_checked(&tx)?;
        check_binding(&control, binding)?;
        let job = state
            .mind_obligations
            .get(job_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if job.holder != actor {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if job.status != "pending" {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        for previous in control
            .mind_attempts
            .values_mut()
            .filter(|attempt| attempt.job_id == job_id && attempt.execution_status == "pending")
        {
            previous.execution_status = "stale".into();
            previous.validation_status = "stale".into();
        }
        control.next_mind_attempt_seq = control
            .next_mind_attempt_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let attempt_id = format!("mind-attempt-{}", control.next_mind_attempt_seq);
        let allowed_receipt_ids: Vec<String> = state
            .perception_receipts
            .iter()
            .filter(|(_, receipt)| {
                receipt.observer_id == actor && receipt.perceived_sim_time_ms <= state.sim_time_ms
            })
            .map(|(id, _)| id.clone())
            .collect();
        let attempt = MindAttemptRecord {
            attempt_id: attempt_id.clone(),
            job_id: job_id.into(),
            holder: actor,
            run_epoch: control.run_epoch,
            writer_generation: control.writer_generation,
            base_mind_versions: crate::mind::current_mind_versions(&state, &job.holder),
            allowed_receipt_ids,
            execution_status: "pending".into(),
            validation_status: "awaiting".into(),
            failure_count: control
                .mind_rejection_counts
                .get(job_id)
                .copied()
                .unwrap_or(0),
            last_failure_reason: None,
        };
        let input = crate::mind::build_input(&state, &attempt, &job)?;
        control.mind_attempts.insert(attempt_id, attempt);
        storage::write_control(&tx, &control)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(input)
    }

    pub fn submit_mind(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        attempt_id: &str,
        proposal_json: &[u8],
    ) -> Result<Ack> {
        let parsed = crate::mind::parse_proposal(proposal_json);
        let actor = npc_actor(auth)?;
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        check_binding(&control, binding)?;
        let attempt = control
            .mind_attempts
            .get(attempt_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if attempt.holder != actor {
            return Err(Error::new("UNAUTHORIZED"));
        }
        let job = state
            .mind_obligations
            .get(&attempt.job_id)
            .cloned()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if job.holder != actor || job.branch_id != state.world_identity.branch_id {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if job.status == "accepted" {
            let digest = parsed
                .as_ref()
                .ok()
                .map(|(_, value)| hash_value(value))
                .transpose()?
                .ok_or_else(|| Error::new("IDEMPOTENCY_MISMATCH"))?;
            if job.accepted_proposal_digest.as_deref() != Some(digest.as_str()) {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            let event_id = job
                .accepted_event_ref
                .as_deref()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            let event = storage::read_events(&tx)?
                .into_iter()
                .find(|event| event.event_id == event_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(Ack {
                event_seq: event.seq,
                event_id: event.event_id,
                task_id: None,
                idempotent_replay: true,
            });
        }
        if (attempt.run_epoch, attempt.writer_generation)
            != (binding.run_epoch, binding.writer_generation)
            || attempt.execution_status == "stale"
        {
            return Err(Error::new("STALE_EPOCH"));
        }
        if job.status != "pending" {
            record_mind_rejection(&tx, &mut control, attempt_id, "PRECONDITION_FAILED")?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        if attempt.execution_status != "pending" {
            return Err(Error::new("STALE_EPOCH"));
        }
        let (proposal, value) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                let code = error.code();
                record_mind_rejection(&tx, &mut control, attempt_id, code)?;
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                return Err(Error::new(code));
            }
        };
        if proposal.job_id != attempt.job_id {
            record_mind_rejection(&tx, &mut control, attempt_id, "INVALID_REFERENCE")?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let digest = hash_value(&value)?;
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let event_id = format!("event-{seq}");
        let parents = match crate::mind::accept_proposal(
            &mut state,
            &attempt.job_id,
            &attempt,
            &proposal,
            &digest,
            &event_id,
        ) {
            Ok(parents) => parents,
            Err(error) => {
                let code = error.code();
                record_mind_rejection(&tx, &mut control, attempt_id, code)?;
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                return Err(Error::new(code));
            }
        };
        if let Some(attempt) = control.mind_attempts.get_mut(attempt_id) {
            attempt.execution_status = "accepted".into();
            attempt.validation_status = "accepted".into();
            attempt.last_failure_reason = None;
        }
        remember(
            &mut state,
            "mind-job",
            &attempt.job_id,
            digest,
            &attempt.holder,
            "MindUpdate",
            seq,
            None,
        );
        notice(&mut state, seq, &attempt.holder);
        let ack = persist_event(
            &tx,
            &mut control,
            state,
            &attempt.holder,
            "MindUpdate",
            parents,
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ack)
    }

    pub fn create(path: impl AsRef<Path>, seed: u64) -> Result<Self> {
        create_initial(path, crate::genesis::state(seed))
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path_ref = path.as_ref();
        if path_ref
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(".stage."))
        {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        storage::preflight_sqlite_file_family(path_ref)?;
        let preflight = Connection::open_with_flags(path_ref, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        storage::require_legacy_writable(&preflight)?;
        storage::configure_read_only(&preflight)?;
        if storage::branch_status(&preflight)?.is_some_and(|status| status != "PUBLISHED") {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        storage::validate_external_branch_open(&preflight, path_ref)?;
        let published_child_record = storage::read_branch_registry_record(&preflight)?
            .filter(|record| record.status == "PUBLISHED" && record.parent_branch_id.is_some());
        drop(preflight);
        if let Some(child_record) = published_child_record.as_ref() {
            verify_published_child_lineage(path_ref, child_record, true)?;
        }
        let mut conn = Connection::open_with_flags(path_ref, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        storage::configure(&conn)?;
        {
            let tx = storage::begin_legacy_write(&mut conn)?;
            let (s, mut c) = load_checked(&tx)?;
            if s.versions.schema_version == crate::WP3C_PROTOCOL_VERSION {
                storage::create_schema(&tx, crate::WP3C_PROTOCOL_VERSION)?;
                if storage::branch_status(&tx)?.is_none() {
                    storage::write_branch_registry(
                        &tx,
                        &crate::BranchRegistryRecord {
                            branch_id: s.world_identity.branch_id.clone(),
                            world_id: s.world_identity.world_id.clone(),
                            parent_branch_id: None,
                            checkpoint_id: None,
                            status: "PUBLISHED".into(),
                            branch_path: path_ref.display().to_string(),
                            writer_generation: c.writer_generation,
                            run_epoch: c.run_epoch,
                            operation_id: "legacy-open-migration".into(),
                            provenance_digest: hash_value(&s)?,
                        },
                    )?;
                }
            }
            c.run_epoch = c
                .run_epoch
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            c.run_state = "PAUSED".into();
            invalidate_attempts(&mut c);
            if c.last_pause_reason.is_none() {
                c.last_pause_reason = Some("reopened".into());
            }
            storage::write_control(&tx, &c)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        crate::fault::maybe_exit(FaultPoint::ChildEpochCommittedBeforeRegistryFollowup);
        Ok(Self {
            conn,
            fault: None,
            writer_mode: RuntimeWriterMode::Legacy,
        })
    }

    pub fn open_managed(path: impl AsRef<Path>, registry: AuthorityRegistry) -> Result<Self> {
        let path_ref = path.as_ref();
        if path_ref
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(".stage."))
        {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        let expected_generation = registry.read_control()?.writer_generation;
        let fence = registry.acquire_fence(FencePurpose::OrdinaryCommit)?;
        {
            let _token = fence.authorize(expected_generation, FencePurpose::OrdinaryCommit)?;
        }
        preflight_managed_mutable_world_file_family(path_ref)?;
        let mut conn = Connection::open_with_flags(path_ref, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        storage::configure(&conn)?;
        let transaction = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (_, mut control) =
            validate_managed_write_transaction(&transaction, registry.key(), expected_generation)?;
        if storage::branch_status(&transaction)?.as_deref() != Some("PUBLISHED") {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        storage::validate_external_branch_open(&transaction, path_ref)?;
        if let Some(child_record) = storage::read_branch_registry_record(&transaction)?
            .filter(|record| record.status == "PUBLISHED" && record.parent_branch_id.is_some())
        {
            verify_published_child_lineage(path_ref, &child_record, true)?;
        }
        control.run_epoch = control
            .run_epoch
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        control.run_state = "PAUSED".into();
        invalidate_attempts(&mut control);
        if control.last_pause_reason.is_none() {
            control.last_pause_reason = Some("reopened".into());
        }
        storage::write_control(&transaction, &control)?;
        transaction
            .commit()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fence.release()?;
        Ok(Self {
            conn,
            fault: None,
            writer_mode: RuntimeWriterMode::Managed {
                registry,
                expected_generation,
            },
        })
    }

    pub fn seal_pause_managed(&mut self, operation_id: &str) -> Result<PauseAck> {
        let (registry, expected_generation) = match self.writer_mode.clone() {
            RuntimeWriterMode::Managed {
                registry,
                expected_generation,
            } => (registry, expected_generation),
            RuntimeWriterMode::Legacy => return Err(Error::new("AUTHORITY_REQUIRED")),
        };
        validate_source_sealing_registry(&registry, operation_id, expected_generation)?;
        let fence = registry.acquire_seal_fence(operation_id)?;
        {
            let _token = fence.authorize(expected_generation, FencePurpose::SealPause)?;
        }
        managed_test_hook_before("after-authorize-before-world-begin")?;
        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if storage::branch_status(&transaction)?.as_deref() != Some("PUBLISHED") {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        let pause = apply_source_seal_pause(
            &transaction,
            registry.key(),
            expected_generation,
            operation_id,
        )?;
        managed_test_force_hot_journal(&transaction)?;
        managed_test_hook_before("before-world-commit")?;
        transaction
            .commit()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        managed_test_hook_after_commit("after-world-commit-before-return");
        fence.release()?;
        Ok(pause)
    }

    pub fn recover_source_seal_pause(
        path: impl AsRef<Path>,
        registry: AuthorityRegistry,
        operation_id: &str,
    ) -> Result<PauseAck> {
        let expected_generation = registry.read_control()?.writer_generation;
        validate_source_sealing_registry(&registry, operation_id, expected_generation)?;
        let fence = registry.acquire_recovery_fence(operation_id)?;
        {
            let _token = fence.authorize(expected_generation, FencePurpose::Recovery)?;
        }
        let path_ref = path.as_ref();
        if path_ref
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(".stage."))
        {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        preflight_managed_mutable_world_file_family(path_ref)?;
        let mut conn = Connection::open_with_flags(path_ref, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        storage::configure(&conn)?;
        let transaction = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if storage::branch_status(&transaction)?.as_deref() != Some("PUBLISHED") {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        storage::validate_external_branch_open(&transaction, path_ref)?;
        let pause = apply_source_seal_pause(
            &transaction,
            registry.key(),
            expected_generation,
            operation_id,
        )?;
        transaction
            .commit()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fence.release()?;
        Ok(pause)
    }

    pub fn open_read_only(path: impl AsRef<Path>) -> Result<ReadOnlyRuntime> {
        let path_ref = path.as_ref();
        if path_ref
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(".stage."))
        {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        storage::preflight_sqlite_file_family(path_ref)?;
        let conn = Connection::open_with_flags(path_ref, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        storage::configure_read_only(&conn)?;
        if storage::branch_status(&conn)?.is_some_and(|status| status != "PUBLISHED") {
            return Err(Error::new("BRANCH_NOT_PUBLISHED"));
        }
        storage::validate_external_branch_open(&conn, path_ref)?;
        if let Some(record) = storage::read_branch_registry_record(&conn)?
            .filter(|record| record.status == "PUBLISHED" && record.parent_branch_id.is_some())
        {
            verify_published_child_lineage(path_ref, &record, false)?;
        }
        Ok(ReadOnlyRuntime { conn })
    }

    pub fn read(&self, request: QueryRequest, auth: AuthContext) -> Result<AuthorizedView> {
        read_authorized(&self.conn, request, auth)
    }
    pub fn retrieve(
        &self,
        request: RetrievalRequest,
        auth: AuthContext,
    ) -> Result<RetrievalResponse> {
        read_retrieval(&self.conn, request, auth)
    }
    pub fn read_observation_feed(
        &self,
        auth: &AuthContext,
        cursor: Option<&str>,
    ) -> Result<crate::ObservationFeed> {
        read_observation_feed(&self.conn, auth, cursor)
    }

    pub fn render_narration(
        &self,
        auth: &AuthContext,
        request: &crate::NarrationRequest,
    ) -> Result<crate::NarrationResult> {
        read_narration(&self.conn, auth, request)
    }
    pub fn status(&self) -> Result<RunStatus> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (_, c) = load_checked(&tx)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(RunStatus {
            head_seq: c.head_seq,
            sim_time_ms: c.sim_time_ms,
            run_epoch: c.run_epoch,
            writer_generation: c.writer_generation,
            run_state: c.run_state,
            pause_reason: c.last_pause_reason,
        })
    }
    pub fn run(&mut self) -> Result<Binding> {
        let tx = self.begin_write()?;
        let (s, mut c) = load_checked(&tx)?;
        if s.response_barriers
            .values()
            .any(|barrier| barrier.status == "pending")
        {
            return Err(Error::new("RESPONSE_REQUIRED"));
        }
        if c.writer_state != "ACTIVE" {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if c.run_state == "CLOSED" {
            return Err(Error::new("NOT_RUNNING"));
        }
        if c.run_state == "PAUSED" {
            let config_binding = read_config_binding(&tx, &s)?;
            rewrap_attempts_with_config(&s, &mut c, config_binding);
        }
        c.run_state = "RUNNING".into();
        storage::write_control(&tx, &c)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(Binding {
            run_epoch: c.run_epoch,
            writer_generation: c.writer_generation,
        })
    }
    pub fn pause(&mut self, reason: &str) -> Result<PauseAck> {
        if ![
            "user",
            "input_started",
            "focus_lost",
            "observation",
            "limit",
            "error",
        ]
        .contains(&reason)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        self.fence(false, reason)
    }
    pub fn input_started(&mut self) -> Result<PauseAck> {
        self.pause("input_started")
    }
    pub fn focus_lost(&mut self) -> Result<PauseAck> {
        self.pause("focus_lost")
    }
    pub fn close(&mut self) -> Result<PauseAck> {
        self.fence(true, "closed")
    }
    fn fence(&mut self, close: bool, reason: &str) -> Result<PauseAck> {
        let tx = self.begin_write()?;
        let (_, mut c) = load_checked(&tx)?;
        if c.run_state == "RUNNING" {
            c.run_epoch = c
                .run_epoch
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
        }
        if close {
            c.run_state = "CLOSED".into();
        } else if c.run_state != "CLOSED" {
            c.run_state = "PAUSED".into();
        }
        c.last_pause_reason = Some(reason.to_string());
        invalidate_attempts(&mut c);
        storage::write_control(&tx, &c)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(PauseAck {
            head_seq: c.head_seq,
            sim_time_ms: c.sim_time_ms,
            run_epoch: c.run_epoch,
        })
    }
    pub fn debug_state(&self, auth: &AuthContext) -> Result<Value> {
        research(auth)?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (s, _) = load_checked(&tx)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        state_debug_value(&s)
    }

    /// Secret-free inspection of one durable mock-attempt binding for
    /// configuration/replay evidence.
    pub fn mock_attempt_metadata(&self, auth: &AuthContext, task_id: &str) -> Result<Value> {
        if !matches!(
            auth,
            AuthContext::Administrator | AuthContext::ResearcherReadOnly
        ) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (_, control) = load_checked(&tx)?;
        let attempt = control
            .attempts
            .get(task_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let value = json!({
            "task_id": task_id,
            "run_epoch": attempt.run_epoch,
            "writer_generation": attempt.writer_generation,
            "status": attempt.status,
            "config_revision": attempt.config_revision,
            "config_digest": attempt.config_digest,
        });
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(value)
    }

    pub fn config_revision(&self, auth: &AuthContext) -> Result<crate::ConfigRevision> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (state, _) = load_checked(&tx)?;
        if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let revision = read_config(&tx, &state)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(revision)
    }

    pub fn create_checkpoint(
        &mut self,
        auth: &AuthContext,
        fence: &PauseAck,
        checkpoint_id: &str,
    ) -> Result<crate::CheckpointRecord> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if checkpoint_id.is_empty() || !checkpoint_id.is_ascii() || checkpoint_id.len() > 128 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let tx = self.begin_write()?;
        storage::create_schema(&tx, crate::WP3C_PROTOCOL_VERSION)?;
        let (state, control) = load_checked(&tx)?;
        if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        check_pause_fence(&control, fence)?;
        if state
            .response_barriers
            .values()
            .any(|barrier| barrier.status == "pending")
            || state
                .frontier_admissions
                .values()
                .any(|candidate| matches!(candidate.status.as_str(), "admitted" | "ready"))
            || state.frontier_groups.values().any(|group| {
                matches!(
                    group.phase.as_str(),
                    "collecting" | "ready" | "ordered" | "settling"
                )
            })
        {
            return Err(Error::new("CHECKPOINT_NOT_FORKABLE"));
        }
        if let Some(existing) = tx
            .query_row(
                "SELECT json FROM checkpoints WHERE id = ?1",
                params![checkpoint_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        {
            let checkpoint: crate::CheckpointRecord =
                serde_json::from_str(&existing).map_err(|_| Error::new("CORRUPT_STATE"))?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(checkpoint);
        }
        let (replayed, history_hash, head_seq) = replay_store(&tx)?;
        if hash_value(&replayed)? != hash_value(&state)? || head_seq != control.head_seq {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let config = read_config(&tx, &state)?;
        let state_snapshot =
            serde_json::to_value(&state).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let pending_digest = hash_value(&json!({
            "scheduled_tasks": state.scheduled_tasks.clone(),
            "response_barriers": state.response_barriers.clone(),
            "a3_admissions": state.frontier_admissions.clone(),
            "attempts": control.attempts.clone(),
        }))?;
        let checkpoint = crate::CheckpointRecord {
            checkpoint_id: checkpoint_id.into(),
            world_id: state.world_identity.world_id.clone(),
            branch_id: state.world_identity.branch_id.clone(),
            head_seq,
            sim_time_ms: state.sim_time_ms,
            history_hash,
            semantic_hash: semantic_hash_of(&state)?,
            source_state_digest: hash_value(&state)?,
            control_digest: hash_value(&control)?,
            pending_digest,
            protocol_version: state.versions.schema_version.clone(),
            status: "SEALED".into(),
            state_snapshot,
            config_snapshot: Some(config),
        };
        write_checkpoint(&tx, &checkpoint)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(checkpoint)
    }

    /// Stage a new branch from a sealed checkpoint. The source journal is not
    /// copied: the checkpoint state becomes the new branch's sealed genesis,
    /// while the source suffix is recorded only as provenance. Publication is
    /// deliberately the final source-registry step, after an isolated staged
    /// database has been replay-verified.
    pub fn rewrite_history(
        &mut self,
        auth: &AuthContext,
        fence: &PauseAck,
        spec: crate::BranchRewriteSpec,
    ) -> Result<crate::BranchRewriteAck> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if matches!(self.writer_mode, RuntimeWriterMode::Managed { .. }) {
            return Err(Error::new("AUTHORITY_OPERATION_UNSUPPORTED"));
        }
        if spec.checkpoint_id.is_empty()
            || spec.operation_id.is_empty()
            || spec.reason.is_empty()
            || !spec.checkpoint_id.is_ascii()
            || !spec.new_branch_id.is_ascii()
            || spec.checkpoint_id.len() > 128
            || spec.reason.len() > 1024
            || !valid_operation_id(&spec.operation_id)
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if !valid_branch_id(&spec.new_branch_id) || spec.new_branch_id == "branch-baseline" {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        storage::require_legacy_writable(&self.conn)?;
        let operation_digest = hash_value(&json!({
            "checkpoint_id": spec.checkpoint_id.clone(),
            "new_branch_id": spec.new_branch_id.clone(),
            "operation_id": spec.operation_id.clone(),
            "reason": spec.reason.clone(),
            "replacement_effect": spec.replacement_effect.clone(),
        }))?;

        let (
            source_path,
            final_path,
            stage_path,
            checkpoint,
            source_state,
            source_control,
            provenance_digest,
        ) = {
            // This is intentionally a read-only transaction.  The source
            // journal and all source-side registry tables are immutable for a
            // fork operation.
            let tx = self
                .conn
                .unchecked_transaction()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let (state, control) = load_checked(&tx)?;
            if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
                return Err(Error::new("UNSUPPORTED_VERSION"));
            }
            check_pause_fence(&control, fence)?;
            let cp = read_checkpoint(&tx, &spec.checkpoint_id)?;
            if cp.status != "SEALED"
                || cp.protocol_version != crate::WP3C_PROTOCOL_VERSION
                || cp.world_id != state.world_identity.world_id
                || cp.branch_id != state.world_identity.branch_id
                || cp.head_seq > control.head_seq
            {
                return Err(Error::new("CHECKPOINT_NOT_FORKABLE"));
            }
            validate_checkpoint_prefix(&tx, &cp, &state)?;
            let events = storage::read_events(&tx)?;
            let suffix_event_ids: Vec<String> = events
                .iter()
                .filter(|event| event.seq > cp.head_seq)
                .map(|event| event.event_id.clone())
                .collect();
            let source_path = storage::database_path(&tx)?;
            let stem = source_path
                .file_stem()
                .and_then(|value| value.to_str())
                .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
            let final_path =
                source_path.with_file_name(format!("{stem}.{}.sqlite", spec.new_branch_id));
            let stage_path = source_path
                .with_file_name(format!(".{stem}.stage.{}.sqlite", &operation_digest[..32]));
            let provenance_digest = hash_value(&json!({
                "operation_id": spec.operation_id.clone(),
                "reason": spec.reason.clone(),
                "source_world": state.world_identity.world_id.clone(),
                "source_branch": state.world_identity.branch_id.clone(),
                "checkpoint_id": cp.checkpoint_id.clone(),
                "checkpoint_seq": cp.head_seq,
                "checkpoint_history_hash": cp.history_hash.clone(),
                "dropped_suffix_event_ids": suffix_event_ids,
                "replacement_effect": spec.replacement_effect.clone(),
            }))?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            (
                source_path,
                final_path,
                stage_path,
                cp,
                state,
                control,
                provenance_digest,
            )
        };

        preflight_branch_artifact_file_family(&stage_path)?;
        preflight_branch_artifact_file_family(&final_path)?;

        let source_record = crate::BranchRegistryRecord {
            branch_id: source_state.world_identity.branch_id.clone(),
            world_id: source_state.world_identity.world_id.clone(),
            parent_branch_id: None,
            checkpoint_id: None,
            status: "PUBLISHED".into(),
            branch_path: source_path.display().to_string(),
            writer_generation: source_control.writer_generation,
            run_epoch: source_control.run_epoch,
            operation_id: "genesis".into(),
            provenance_digest: hash_value(&source_state)?,
        };
        storage::ensure_external_branch(&source_path, &source_record)?;
        let registry_path = storage::external_registry_path(&source_path)?;
        let registry = storage::open_external_registry(&registry_path)?;

        let mut operation;
        {
            let tx = registry
                .unchecked_transaction()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            if let Some(existing) = storage::read_external_operation(&tx, &spec.operation_id)? {
                if existing.operation_digest != operation_digest
                    || existing.new_branch_id != spec.new_branch_id
                    || existing.final_path != final_path.display().to_string()
                {
                    return Err(Error::new("IDEMPOTENCY_MISMATCH"));
                }
                if existing.state == "PUBLISHED" {
                    let ack = existing
                        .published_ack
                        .clone()
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                    validate_published_retry(
                        &registry,
                        &final_path,
                        &source_state,
                        &checkpoint,
                        &spec,
                        &operation_digest,
                        &ack,
                    )?;
                    return Ok(ack);
                }
                operation = existing;
            } else {
                if storage::read_external_branch(&tx, &spec.new_branch_id)?.is_some()
                    || final_path.exists()
                {
                    return Err(Error::new("ALREADY_EXISTS"));
                }
                operation = crate::world_administration::ExternalBranchOperationRecord {
                    registry_version: storage::EXTERNAL_REGISTRY_VERSION.into(),
                    operation_id: spec.operation_id.clone(),
                    operation_digest: operation_digest.clone(),
                    source_world_id: source_state.world_identity.world_id.clone(),
                    source_branch_id: source_state.world_identity.branch_id.clone(),
                    checkpoint_id: checkpoint.checkpoint_id.clone(),
                    checkpoint_history_hash: checkpoint.history_hash.clone(),
                    new_branch_id: spec.new_branch_id.clone(),
                    stage_path: stage_path.display().to_string(),
                    final_path: final_path.display().to_string(),
                    state: "PREPARING".into(),
                    artifact_digest: None,
                    lineage_digest: None,
                    published_ack: None,
                };
                storage::write_external_operation(&tx, &operation)?;
                storage::write_external_branch(
                    &tx,
                    &crate::BranchRegistryRecord {
                        branch_id: spec.new_branch_id.clone(),
                        world_id: source_state.world_identity.world_id.clone(),
                        parent_branch_id: Some(source_state.world_identity.branch_id.clone()),
                        checkpoint_id: Some(checkpoint.checkpoint_id.clone()),
                        status: "STAGED".into(),
                        branch_path: stage_path.display().to_string(),
                        writer_generation: 1,
                        run_epoch: 0,
                        operation_id: spec.operation_id.clone(),
                        provenance_digest: provenance_digest.clone(),
                    },
                )?;
            }
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        }

        let mut branch_state: WorldState =
            serde_json::from_value(checkpoint.state_snapshot.clone())
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        branch_state = rebind_branch(branch_state, &spec.new_branch_id)?;
        if let Some(effect) = &spec.replacement_effect {
            apply_replacement(&mut branch_state, effect)?;
            validate_state(&branch_state)?;
        }
        let branch_config =
            branch_config_snapshot(&branch_state, checkpoint.config_snapshot.as_ref());
        let expected_stage_record =
            |status: &str, branch_path: &Path| crate::BranchRegistryRecord {
                branch_id: spec.new_branch_id.clone(),
                world_id: branch_state.world_identity.world_id.clone(),
                parent_branch_id: Some(source_state.world_identity.branch_id.clone()),
                checkpoint_id: Some(checkpoint.checkpoint_id.clone()),
                status: status.into(),
                branch_path: branch_path.display().to_string(),
                writer_generation: 1,
                run_epoch: 0,
                operation_id: spec.operation_id.clone(),
                provenance_digest: provenance_digest.clone(),
            };

        preflight_branch_artifact_file_family(&stage_path)?;

        if stage_path.exists() && !final_path.exists() {
            let expected = expected_stage_record("STAGED", &stage_path);
            match verify_complete_branch_artifact(
                &stage_path,
                &expected,
                Some(&checkpoint.history_hash),
                branch_config.as_ref(),
                &["STAGED"],
            ) {
                Ok(_) => {}
                Err(error) if error.code() == "SOURCE_FILE_FAMILY_UNCERTAIN" => {
                    return Err(error);
                }
                Err(_) => {
                    let mut quarantine = stage_path.with_file_name(format!(
                        "{}.incomplete",
                        stage_path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("stage")
                    ));
                    for suffix in 1..1000 {
                        if !quarantine.exists() {
                            break;
                        }
                        quarantine = stage_path.with_file_name(format!(
                            "{}.incomplete.{suffix}",
                            stage_path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("stage")
                        ));
                    }
                    std::fs::rename(&stage_path, quarantine)
                        .map_err(|_| Error::new("BRANCH_STAGE_VERIFY_FAILED"))?;
                }
            }
        }

        if !stage_path.exists() && !final_path.exists() {
            let stage_runtime =
                create_initial_with_branch_status(&stage_path, branch_state.clone(), "STAGED")?;
            drop(stage_runtime);
            fault_check(self.fault, FaultPoint::BranchStageInitAfterCreate)?;
            let mut stage_conn =
                Connection::open_with_flags(&stage_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
            storage::configure(&stage_conn)?;
            let tx = stage_conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let mut stage_control = storage::read_control(&tx)?;
            stage_control.sim_time_ms = branch_state.sim_time_ms;
            storage::write_control(&tx, &stage_control)?;
            storage::write_branch_registry(&tx, &expected_stage_record("STAGED", &stage_path))?;
            if let Some(config) = &branch_config {
                write_config(&tx, config)?;
            }
            let provenance_json = serde_json::to_string(&json!({
                "operation_id": spec.operation_id.clone(),
                "reason": spec.reason.clone(),
                "source_branch": source_state.world_identity.branch_id.clone(),
                "source_head_seq": source_control.head_seq,
                "checkpoint_id": checkpoint.checkpoint_id.clone(),
                "checkpoint_seq": checkpoint.head_seq,
                "checkpoint_history_hash": checkpoint.history_hash.clone(),
                "provenance_digest": provenance_digest.clone(),
                "replacement_effect": spec.replacement_effect.clone(),
            }))
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            tx.execute(
                "INSERT OR REPLACE INTO branch_provenance (id, json) VALUES (0, ?1)",
                params![provenance_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let stage_seal = serde_json::to_string(&json!({
                "version": "wp3c.stage-seal/0.1",
                "world_id": branch_state.world_identity.world_id.clone(),
                "branch_id": branch_state.world_identity.branch_id.clone(),
                "parent_branch_id": source_state.world_identity.branch_id.clone(),
                "checkpoint_id": checkpoint.checkpoint_id.clone(),
                "checkpoint_history_hash": checkpoint.history_hash.clone(),
                "operation_id": spec.operation_id.clone(),
                "provenance_digest": provenance_digest.clone(),
                "config_digest": branch_config
                    .as_ref()
                    .map(hash_value)
                    .transpose()?
                    .unwrap_or_else(|| "none".into()),
            }))
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            storage::write_meta(&tx, "wp3c_stage_seal", &stage_seal)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            fault_check(self.fault, FaultPoint::BranchStageCreated)?;
        }

        let lineage_digest = if final_path.exists() {
            verify_complete_branch_artifact(
                &final_path,
                &expected_stage_record("PUBLISHED", &final_path),
                Some(&checkpoint.history_hash),
                branch_config.as_ref(),
                &["PUBLISHED"],
            )?
        } else if stage_path.exists() {
            verify_complete_branch_artifact(
                &stage_path,
                &expected_stage_record("STAGED", &stage_path),
                Some(&checkpoint.history_hash),
                branch_config.as_ref(),
                &["STAGED"],
            )?
        } else {
            return Err(Error::new("BRANCH_STAGE_VERIFY_FAILED"));
        };

        if operation.state != "READY" || operation.lineage_digest.is_none() {
            if operation.state != "READY" {
                operation.state = "READY".into();
            }
            operation.artifact_digest = Some(file_digest(if stage_path.exists() {
                &stage_path
            } else {
                &final_path
            })?);
            operation.lineage_digest = Some(lineage_digest.clone());
            let tx = registry
                .unchecked_transaction()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            storage::write_external_operation(&tx, &operation)?;
            storage::write_external_branch(
                &tx,
                &crate::BranchRegistryRecord {
                    branch_id: spec.new_branch_id.clone(),
                    world_id: source_state.world_identity.world_id.clone(),
                    parent_branch_id: Some(source_state.world_identity.branch_id.clone()),
                    checkpoint_id: Some(checkpoint.checkpoint_id.clone()),
                    status: if final_path.exists() {
                        "PUBLISHED"
                    } else {
                        "STAGED"
                    }
                    .into(),
                    branch_path: if final_path.exists() {
                        final_path.display().to_string()
                    } else {
                        stage_path.display().to_string()
                    },
                    writer_generation: 1,
                    run_epoch: 0,
                    operation_id: spec.operation_id.clone(),
                    provenance_digest: provenance_digest.clone(),
                },
            )?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            fault_check(self.fault, FaultPoint::BranchStageVerified)?;
        }

        if !final_path.exists() {
            let mut stage_conn =
                Connection::open_with_flags(&stage_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
            storage::configure(&stage_conn)?;
            let tx = stage_conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            storage::write_branch_registry(
                &tx,
                &crate::BranchRegistryRecord {
                    branch_id: spec.new_branch_id.clone(),
                    world_id: source_state.world_identity.world_id.clone(),
                    parent_branch_id: Some(source_state.world_identity.branch_id.clone()),
                    checkpoint_id: Some(checkpoint.checkpoint_id.clone()),
                    status: "PUBLISHED".into(),
                    branch_path: final_path.display().to_string(),
                    writer_generation: 1,
                    run_epoch: 0,
                    operation_id: spec.operation_id.clone(),
                    provenance_digest: provenance_digest.clone(),
                },
            )?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            drop(stage_conn);
            fault_check(self.fault, FaultPoint::BranchRenameBefore)?;
            preflight_branch_artifact_file_family(&final_path)?;
            std::fs::rename(&stage_path, &final_path).map_err(|_| Error::new("STORAGE_ERROR"))?;
            fault_check(self.fault, FaultPoint::BranchRenameAfter)?;
        }

        {
            let tx = self
                .conn
                .unchecked_transaction()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            let (state, control) = load_checked(&tx)?;
            check_pause_fence(&control, fence)?;
            if state.world_identity.branch_id != source_state.world_identity.branch_id {
                return Err(Error::new("STALE_EPOCH"));
            }
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        }

        let ack = crate::BranchRewriteAck {
            branch_id: spec.new_branch_id.clone(),
            branch_path: final_path.display().to_string(),
            checkpoint_id: checkpoint.checkpoint_id.clone(),
            source_head_seq: source_control.head_seq,
            source_history_hash: checkpoint.history_hash.clone(),
            provenance_digest: provenance_digest.clone(),
            operation_digest: operation_digest.clone(),
        };
        if operation.state != "PUBLISHED" {
            fault_check(self.fault, FaultPoint::BranchRegistryPublishBefore)?;
            fault_check(self.fault, FaultPoint::BranchAckBefore)?;
            operation.state = "PUBLISHED".into();
            operation.artifact_digest = Some(file_digest(&final_path)?);
            operation.lineage_digest = Some(lineage_digest);
            operation.published_ack = Some(ack.clone());
            let tx = registry
                .unchecked_transaction()
                .map_err(|_| Error::new("STORAGE_ERROR"))?;
            storage::write_external_operation(&tx, &operation)?;
            storage::write_external_branch(
                &tx,
                &crate::BranchRegistryRecord {
                    branch_id: spec.new_branch_id,
                    world_id: source_state.world_identity.world_id,
                    parent_branch_id: Some(source_state.world_identity.branch_id),
                    checkpoint_id: Some(checkpoint.checkpoint_id),
                    status: "PUBLISHED".into(),
                    branch_path: final_path.display().to_string(),
                    writer_generation: 1,
                    run_epoch: 0,
                    operation_id: spec.operation_id,
                    provenance_digest,
                },
            )?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            fault_check(self.fault, FaultPoint::BranchRegistryPublishAfter)?;
            fault_check(self.fault, FaultPoint::BranchAckAfter)?;
        }
        Ok(ack)
    }

    pub fn admin_audit(
        &self,
        auth: &AuthContext,
        event_id: &str,
    ) -> Result<crate::AdminInterventionAudit> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (state, _) = load_checked(&tx)?;
        if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let json = tx
            .query_row(
                "SELECT json FROM admin_audits WHERE id = ?1",
                params![event_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let audit = serde_json::from_str(&json).map_err(|_| Error::new("CORRUPT_STATE"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(audit)
    }

    pub fn save_configuration(
        &mut self,
        auth: &AuthContext,
        expected_revision: u64,
        patch: crate::ConfigPatch,
        command_id: &str,
    ) -> Result<crate::ConfigRevision> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if command_id.is_empty() || !command_id.is_ascii() || command_id.len() > 128 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let tx = self.begin_write()?;
        let (state, _) = load_checked(&tx)?;
        if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let digest = hash_value(&json!({
            "expected_revision": expected_revision,
            "changes": patch.changes.clone(),
        }))?;
        if let Some(existing) = tx
            .query_row(
                "SELECT json FROM config_commands WHERE id = ?1",
                params![command_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("STORAGE_ERROR"))?
        {
            let existing: Value =
                serde_json::from_str(&existing).map_err(|_| Error::new("CORRUPT_STATE"))?;
            if existing["digest"].as_str() != Some(digest.as_str()) {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            let revision: crate::ConfigRevision =
                serde_json::from_value(existing["revision"].clone())
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(revision);
        }
        let current = read_config(&tx, &state)?;
        if current.revision != expected_revision {
            return Err(Error::new("STALE_CONFIG_REVISION"));
        }
        if patch.changes.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        for (key, value) in &patch.changes {
            if !C_CONFIG_KEYS.contains(&key.as_str())
                || key.len() > 64
                || value.is_empty()
                || value.len() > 256
            {
                return Err(Error::new("CONFIG_NOT_NONCAUSAL"));
            }
            let lower = format!("{key}={value}").to_ascii_lowercase();
            if ["api_key", "secret", "password", "access_token"]
                .iter()
                .any(|needle| lower.contains(needle))
            {
                return Err(Error::new("CONFIG_NOT_NONCAUSAL"));
            }
            if key.ends_with("_profile_ref")
                && (!value.starts_with("ref:")
                    || value.len() <= 4
                    || !value[4..]
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
                    || ["sk-", "bearer", "token"]
                        .iter()
                        .any(|needle| lower.contains(needle)))
            {
                return Err(Error::new("CONFIG_NOT_NONCAUSAL"));
            }
        }
        let mut values = current.values.clone();
        values.extend(patch.changes);
        let revision = crate::ConfigRevision {
            config_scope: current.config_scope,
            revision: current
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?,
            parent_revision: current.revision,
            canonical_digest: hash_value(&values)?,
            allowed_keys: C_CONFIG_KEYS.iter().map(|key| (*key).into()).collect(),
            changed_by: "administrator".into(),
            recorded_wall_time: wall_clock_stamp(),
            credential_ref_only: true,
            values,
        };
        write_config(&tx, &revision)?;
        let command_json = serde_json::to_string(&json!({
            "digest": digest,
            "revision": revision,
        }))
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO config_commands (id, json) VALUES (?1, ?2)",
            params![command_id, command_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(revision)
    }

    pub fn draft_current_intervention(
        &mut self,
        auth: &AuthContext,
        fence: &PauseAck,
        draft_id: &str,
        reason: &str,
        effect: crate::InterventionEffect,
    ) -> Result<crate::AdminDraft> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if draft_id.is_empty() || !draft_id.is_ascii() || draft_id.len() > 128 || reason.is_empty()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let tx = self.begin_write()?;
        let (state, control) = load_checked(&tx)?;
        if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        check_pause_fence(&control, fence)?;
        validate_intervention(&state, &effect)?;
        let digest = intervention_digest(draft_id, &effect, reason)?;
        if let Some(existing) = read_admin_draft(&tx, draft_id)? {
            if existing.canonical_digest != digest {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(existing);
        }
        let draft = crate::AdminDraft {
            draft_id: draft_id.into(),
            admin_principal: "administrator".into(),
            world_id: state.world_identity.world_id.clone(),
            branch_id: state.world_identity.branch_id.clone(),
            base_seq: control.head_seq,
            base_epoch: control.run_epoch,
            base_sim_time_ms: control.sim_time_ms,
            reason: reason.into(),
            effect,
            status: "validated".into(),
            canonical_digest: digest,
        };
        write_admin_draft(&tx, &draft)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(draft)
    }

    pub fn cancel_draft(
        &mut self,
        auth: &AuthContext,
        draft_id: &str,
    ) -> Result<crate::AdminDraft> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        let tx = self.begin_write()?;
        let (state, _) = load_checked(&tx)?;
        if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let mut draft =
            read_admin_draft(&tx, draft_id)?.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if draft.status == "applied" {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        draft.status = "cancelled".into();
        write_admin_draft(&tx, &draft)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(draft)
    }

    pub fn apply_current_intervention(
        &mut self,
        auth: &AuthContext,
        fence: &PauseAck,
        draft_id: &str,
        idempotency_key: &str,
    ) -> Result<Ack> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if idempotency_key.is_empty() || !idempotency_key.is_ascii() || idempotency_key.len() > 128
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        if state.versions.schema_version != crate::WP3C_PROTOCOL_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let draft =
            read_admin_draft(&tx, draft_id)?.ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let scope = "administrator:wp3c:ApplyCurrentIntervention";
        let digest = draft.canonical_digest.clone();
        if let Some(ack) = lookup(&state, scope, idempotency_key, &digest)? {
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(ack);
        }
        check_pause_fence(&control, fence)?;
        if draft.status != "validated" || draft.base_seq != fence.head_seq {
            return Err(Error::new("STALE_EPOCH"));
        }
        validate_intervention(&state, &draft.effect)?;
        let (before, after, target_ids) = match &draft.effect {
            crate::InterventionEffect::TransferOwnedItem {
                item_id,
                from_owner_id: _,
                to_owner_id,
            } => {
                let item = state
                    .physical_state
                    .items
                    .get(item_id)
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
                let quantity = item.quantity;
                let owner_id = item.owner_id.clone();
                let before =
                    json!({"item_id": item_id, "owner_id": owner_id, "quantity": quantity});
                state
                    .physical_state
                    .items
                    .get_mut(item_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .owner_id = to_owner_id.clone();
                let after =
                    json!({"item_id": item_id, "owner_id": to_owner_id, "quantity": quantity});
                (before, after, vec![item_id.clone()])
            }
            crate::InterventionEffect::SetArchiveDoorLocked { new_locked, .. } => {
                let before =
                    json!({"archive_door_locked": state.physical_state.archive_door_locked});
                state.physical_state.archive_door_locked = *new_locked;
                let after = json!({"archive_door_locked": new_locked});
                (before, after, vec!["archive_door".into()])
            }
        };
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        remember(
            &mut state,
            scope,
            idempotency_key,
            digest,
            "administrator",
            "AdminIntervention",
            seq,
            None,
        );
        notice(&mut state, seq, "administrator");
        let parents = storage::read_events(&tx)?
            .last()
            .map(|event| vec![event.event_id.clone()])
            .unwrap_or_else(|| vec![state.world_identity.genesis_event_id.clone()]);
        let ack = persist_event(
            &tx,
            &mut control,
            state.clone(),
            "administrator",
            "AdminIntervention",
            parents,
            fault,
        )?;
        let audit = crate::AdminInterventionAudit {
            admin_principal: "administrator".into(),
            operation_id: draft_id.into(),
            command_id: idempotency_key.into(),
            reason: draft.reason.clone(),
            target_ids,
            before,
            after,
            base_seq: fence.head_seq,
            actual_seq: ack.event_seq,
            event_id: ack.event_id.clone(),
            sim_time_ms: control.sim_time_ms,
            recorded_wall_time: wall_clock_stamp(),
            world_id: state.world_identity.world_id.clone(),
            branch_id: state.world_identity.branch_id.clone(),
            provenance: "administrative".into(),
        };
        let audit_json =
            serde_json::to_string(&audit).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        tx.execute(
            "INSERT INTO admin_audits (id, json) VALUES (?1, ?2)",
            params![ack.event_id, audit_json],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
        fault_check(fault, FaultPoint::AfterAdminAudit)?;
        let mut applied = draft;
        applied.status = "applied".into();
        write_admin_draft(&tx, &applied)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ack)
    }
    pub fn start_move(
        &mut self,
        auth: &AuthContext,
        binding: &Binding,
        key: &str,
        destination: &str,
    ) -> Result<Ack> {
        let actor = actor_of(auth)?;
        if key.is_empty() || !key.is_ascii() || key.len() > 128 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let scope = format!("{actor}:world-r1-baseline:branch-baseline:SubmitIntent:Move");
        let digest =
            hash_value(&json!({"actor":actor,"destination":destination,"command":"Move"}))?;
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut s, mut c) = load_checked(&tx)?;
        if let Some(ack) = lookup(&s, &scope, key, &digest)? {
            return Ok(ack);
        }
        check_binding(&c, binding)?;
        if crate::supports_frontier(&s.versions.schema_version) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        let source = s
            .physical_state
            .actors
            .get(&actor)
            .ok_or_else(|| Error::new("UNAUTHORIZED"))?
            .location_id
            .clone();
        let loc = s
            .physical_state
            .locations
            .get(&source)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if !loc.adjacent.iter().any(|id| id == destination)
            || s.inflight_actions.values().any(|i| i.owner_id == actor)
            || s.physical_state.archive_door_locked
                && (source == "archive" || destination == "archive")
        {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        let seq = c
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let due = s
            .sim_time_ms
            .checked_add(60000)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let base_task_id = format!("move-{seq}-{actor}");
        let mut task_id = base_task_id.clone();
        let mut suffix = 1u64;
        while s.scheduled_tasks.contains_key(&task_id)
            || s.inflight_actions.contains_key(&task_id)
            || s.mind_obligations.contains_key(&task_id)
            || s.mind_obligations.values().any(|job| {
                job.record_ids
                    .values()
                    .any(|record_id| record_id == &task_id)
            })
            || s.scheduled_tasks
                .values()
                .any(|task| task.planned_mind_job_id.as_deref() == Some(task_id.as_str()))
            || s.accepted_command_results
                .values()
                .any(|result| result.task_id.as_deref() == Some(task_id.as_str()))
        {
            task_id = format!("{base_task_id}-{suffix}");
            suffix = suffix
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
        }
        s.scheduled_tasks.insert(
            task_id.clone(),
            TaskRecord {
                task_id: task_id.clone(),
                planned_mind_job_id: None,
                owner_id: actor.clone(),
                goal_id: None,
                task_kind: "move".into(),
                status: "pending".into(),
                due_sim_time_ms: due,
                earliest_effect_time_ms: due,
                decision_barrier_time_ms: None,
                read_set: vec![format!("actor:{actor}"), format!("location:{destination}")],
                may_write_set: vec![format!("actor:{actor}")],
                dependency_ids: Vec::new(),
                visibility_routes: Vec::new(),
                impact_envelope: ImpactEnvelope {
                    global_unknown: false,
                    entity_ids: vec![actor.clone()],
                    resource_ids: Vec::new(),
                    location_ids: vec![source.clone(), destination.into()],
                    recipient_ids: Vec::new(),
                    earliest_effect_time_ms: due,
                },
                remaining_duration_ms: 60000,
                scheduler_version: s.versions.scheduler_version.clone(),
                tie_break_policy_version: s.versions.tie_break_policy_version.clone(),
                eligibility_counters: 0,
                mock_effect: None,
                action_intent_id: None,
                action_step_id: None,
            },
        );
        s.inflight_actions.insert(
            task_id.clone(),
            InflightActionRecord {
                action_id: task_id.clone(),
                owner_id: actor.clone(),
                task_id: task_id.clone(),
                action_kind: "move".into(),
                source_location_id: source,
                destination_id: destination.into(),
                task_start_sim_time_ms: s.sim_time_ms,
                start_event_id: format!("event-{seq}"),
            },
        );
        remember(
            &mut s,
            &scope,
            key,
            digest,
            &actor,
            "MoveStarted",
            seq,
            Some(task_id.clone()),
        );
        notice(&mut s, seq, &actor);
        let mut ack = persist_event(
            &tx,
            &mut c,
            s,
            &actor,
            "MoveStarted",
            vec!["genesis-01".into()],
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        ack.task_id = Some(task_id);
        Ok(ack)
    }
    pub fn complete_move(&mut self, binding: &Binding, task_id: &str) -> Result<Ack> {
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut s, mut c) = load_checked(&tx)?;
        let scope = "world-r1-baseline:branch-baseline:CompleteMove";
        let digest = hash_value(&task_id)?;
        if let Some(ack) = lookup(&s, scope, task_id, &digest)? {
            return Ok(ack);
        }
        check_binding(&c, binding)?;
        if crate::supports_frontier(&s.versions.schema_version)
            && let Some(candidate) = s
                .frontier_admissions
                .values()
                .find(|candidate| candidate.task_id.as_deref() == Some(task_id))
        {
            if let Some(event_id) = candidate.settled_event_id.as_deref()
                && let Some(result) = s
                    .accepted_command_results
                    .values()
                    .find(|result| result.event_id == event_id)
            {
                return Ok(Ack {
                    event_seq: result.event_seq,
                    event_id: event_id.into(),
                    task_id: Some(task_id.into()),
                    idempotent_replay: true,
                });
            }
            return Err(Error::new("FRONTIER_NOT_READY"));
        }
        let task = s
            .scheduled_tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        let action = s
            .inflight_actions
            .get(task_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if !crate::scheduler::direct_completion_allowed(&s, &task) {
            return Err(Error::new("EARLIER_TASK_PENDING"));
        }
        apply_move_completion(&mut s, &task, &action)?;
        let seq = c
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        remember(
            &mut s,
            scope,
            task_id,
            digest,
            &task.owner_id,
            "MoveCompleted",
            seq,
            Some(task_id.into()),
        );
        notice(&mut s, seq, &task.owner_id);
        let mut ack = persist_event(
            &tx,
            &mut c,
            s,
            &task.owner_id,
            "MoveCompleted",
            vec![action.start_event_id],
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        ack.task_id = Some(task_id.into());
        Ok(ack)
    }

    pub fn respond(
        &mut self,
        auth: &AuthContext,
        barrier_id: &str,
        choice: crate::BarrierChoice,
    ) -> Result<Ack> {
        if !matches!(auth, AuthContext::Player) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if barrier_id.is_empty() || !barrier_id.is_ascii() || barrier_id.len() > 128 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        let scope = "world-r1-baseline:branch-baseline:RespondObservation";
        let digest = hash_value(&json!({"barrier_id": barrier_id, "choice": choice}))?;
        if let Some(ack) = lookup(&state, scope, barrier_id, &digest)? {
            return Ok(ack);
        }
        let barrier = state
            .response_barriers
            .get(barrier_id)
            .cloned()
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if barrier.owner_id != "player" {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if barrier.status != "pending"
            || !barrier
                .allowed_responses
                .iter()
                .any(|allowed| allowed == choice.as_str())
        {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let cancellation_event_ref = format!("event-{seq}");
        if choice == crate::BarrierChoice::Avoid {
            if crate::supports_cancellation(&state.versions.schema_version) {
                let root = state
                    .scheduled_tasks
                    .get(&barrier.blocked_task_id)
                    .cloned()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let closure = cancellation_closure(&state, &root, &cancellation_event_ref)?;
                for cancellation in closure {
                    if crate::supports_frontier(&state.versions.schema_version) {
                        for candidate in
                            state.frontier_admissions.values_mut().filter(|candidate| {
                                candidate.task_id.as_deref() == Some(cancellation.task_id.as_str())
                            })
                        {
                            if !matches!(candidate.status.as_str(), "settled" | "invalidated") {
                                candidate.status = "cancelled".into();
                                candidate.result_reason = Some("CANCELLED".into());
                            }
                        }
                    }
                    state.scheduled_tasks.remove(&cancellation.task_id);
                    state
                        .cancelled_tasks
                        .insert(cancellation.task_id.clone(), cancellation);
                }
            } else {
                state
                    .scheduled_tasks
                    .remove(&barrier.blocked_task_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            }
        } else if !state.scheduled_tasks.contains_key(&barrier.blocked_task_id) {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let blocked_task_id = barrier.blocked_task_id.clone();
        let response_task_id = blocked_task_id.clone();
        let created_event_ref = barrier.created_event_ref.clone();
        {
            let barrier = state
                .response_barriers
                .get_mut(barrier_id)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            barrier.status = "resolved".into();
            barrier.resolution = Some(choice.as_str().into());
            barrier.resolved_event_ref = Some(cancellation_event_ref);
        }
        if choice == crate::BarrierChoice::Avoid
            && crate::supports_cancellation(&state.versions.schema_version)
            && control.run_state == "RUNNING"
        {
            control.run_epoch = control
                .run_epoch
                .checked_add(1)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
            control.run_state = "PAUSED".into();
            control.last_pause_reason = Some("avoid".into());
            invalidate_attempts(&mut control);
        }
        remember(
            &mut state,
            scope,
            barrier_id,
            digest,
            "player",
            "PlayerResponse",
            seq,
            Some(blocked_task_id),
        );
        notice(&mut state, seq, "player");
        let has_cancellation = crate::supports_cancellation(&state.versions.schema_version);
        let mut ack = persist_event(
            &tx,
            &mut control,
            state,
            "player",
            "PlayerResponse",
            vec![created_event_ref],
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        if has_cancellation {
            ack.task_id = Some(response_task_id);
        }
        Ok(ack)
    }

    pub fn step(
        &mut self,
        auth: &AuthContext,
        budget: crate::StepBudget,
    ) -> Result<crate::StepOutcome> {
        if !matches!(auth, AuthContext::Player) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        let start = self.status()?;
        if start.run_state == "CLOSED" {
            return Err(Error::new("NOT_RUNNING"));
        }
        let binding = if start.run_state == "PAUSED" {
            self.run()?
        } else {
            Binding {
                run_epoch: start.run_epoch,
                writer_generation: start.writer_generation,
            }
        };
        let mut accepted = 0u64;
        loop {
            if accepted >= budget.max_events {
                let ack = self.pause("limit")?;
                return Ok(crate::StepOutcome {
                    status: "paused".into(),
                    reason_code: Some("STEP_LIMIT".into()),
                    event_id: None,
                    observation_id: None,
                    head_seq: ack.head_seq.to_string(),
                    sim_time_ms: ack.sim_time_ms.to_string(),
                });
            }
            let current = self.status()?;
            if current.sim_time_ms.saturating_sub(start.sim_time_ms) >= budget.max_sim_time_ms {
                let ack = self.pause("limit")?;
                return Ok(crate::StepOutcome {
                    status: "paused".into(),
                    reason_code: Some("STEP_LIMIT".into()),
                    event_id: None,
                    observation_id: None,
                    head_seq: ack.head_seq.to_string(),
                    sim_time_ms: ack.sim_time_ms.to_string(),
                });
            }
            let next_due = self.next_due_time()?;
            if next_due
                .is_none_or(|due| due.saturating_sub(start.sim_time_ms) > budget.max_sim_time_ms)
            {
                let ack = self.pause("limit")?;
                return Ok(crate::StepOutcome {
                    status: "paused".into(),
                    reason_code: Some("STEP_LIMIT".into()),
                    event_id: None,
                    observation_id: None,
                    head_seq: ack.head_seq.to_string(),
                    sim_time_ms: ack.sim_time_ms.to_string(),
                });
            }
            let tick = self.tick(&binding)?;
            if tick.status == "progressed" {
                accepted = accepted.saturating_add(1);
                let observation_id = tick.event_id.as_deref().and_then(|event_id| {
                    self.read_observation_feed(&AuthContext::Player, None)
                        .ok()?
                        .observations
                        .into_iter()
                        .find(|observation| {
                            observation
                                .source_event_refs
                                .iter()
                                .any(|source| source == event_id)
                        })
                        .map(|observation| observation.observation_id)
                });
                if let Some(observation_id) = observation_id {
                    let ack = self.pause("observation")?;
                    return Ok(crate::StepOutcome {
                        status: "paused".into(),
                        reason_code: Some("OBSERVATION_POINT".into()),
                        event_id: tick.event_id,
                        observation_id: Some(observation_id),
                        head_seq: ack.head_seq.to_string(),
                        sim_time_ms: ack.sim_time_ms.to_string(),
                    });
                }
            }
            if tick.status == "paused" {
                let observation_id = tick.event_id.as_deref().and_then(|event_id| {
                    self.read_observation_feed(&AuthContext::Player, None)
                        .ok()?
                        .observations
                        .into_iter()
                        .find(|observation| {
                            observation
                                .source_event_refs
                                .iter()
                                .any(|source| source == event_id)
                        })
                        .map(|observation| observation.observation_id)
                });
                let status = self.status()?;
                return Ok(crate::StepOutcome {
                    status: tick.status,
                    reason_code: tick.reason_code,
                    event_id: tick.event_id,
                    observation_id,
                    head_seq: status.head_seq.to_string(),
                    sim_time_ms: status.sim_time_ms.to_string(),
                });
            }
            if tick.status != "progressed" {
                let ack = self.pause("limit")?;
                return Ok(crate::StepOutcome {
                    status: "paused".into(),
                    reason_code: Some("STEP_LIMIT".into()),
                    event_id: tick.event_id,
                    observation_id: None,
                    head_seq: ack.head_seq.to_string(),
                    sim_time_ms: ack.sim_time_ms.to_string(),
                });
            }
        }
    }

    fn next_due_time(&self) -> Result<Option<u64>> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (state, _) = load_checked(&tx)?;
        let due = state
            .scheduled_tasks
            .values()
            .filter(|task| !crate::scheduler::task_is_cancelled(&state, &task.task_id))
            .map(|task| task.due_sim_time_ms)
            .min();
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(due)
    }
    pub fn seal_frontier(&mut self, binding: &Binding, sim_time_ms: u64) -> Result<Ack> {
        let fault = self.fault;
        let tx = self.begin_write()?;
        let (mut state, mut control) = load_checked(&tx)?;
        if !crate::supports_frontier(&state.versions.schema_version) {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        check_binding(&control, binding)?;
        if sim_time_ms < state.sim_time_ms {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        if let Some(reason) = progress_budget_reason(&state) {
            crate::mock_runtime::pause_with_reason(&mut control, reason)?;
            storage::write_control(&tx, &control)?;
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Err(Error::new(reason));
        }
        let scope = "wp3a3:seal_frontier";
        let mut candidates: Vec<String> = state
            .frontier_admissions
            .values()
            .filter(|candidate| {
                candidate.effect_time_ms == sim_time_ms && candidate.frontier_id.is_none()
            })
            .map(|candidate| candidate.candidate_id.clone())
            .collect();
        candidates.sort();
        if candidates.is_empty() {
            let prefix = format!("{sim_time_ms}:");
            if let Some(result) = state
                .accepted_command_results
                .values()
                .filter(|result| result.scope == scope && result.command_key.starts_with(&prefix))
                .max_by_key(|result| result.event_seq)
            {
                tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
                return Ok(Ack {
                    event_seq: result.event_seq,
                    event_id: result.event_id.clone(),
                    task_id: result.task_id.clone(),
                    idempotent_replay: true,
                });
            }
            return Err(Error::new("INVALID_REFERENCE"));
        }
        let member_fingerprint = hash_value(&candidates)?;
        let command_key = format!("{sim_time_ms}:{member_fingerprint}");
        let digest = hash_value(&json!({
            "sim_time_ms": sim_time_ms,
            "candidate_ids": candidates.clone(),
        }))?;
        if let Some(ack) = lookup(&state, scope, &command_key, &digest)? {
            tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
            return Ok(ack);
        }
        let mut unseen: BTreeSet<String> = candidates.iter().cloned().collect();
        let mut components = Vec::new();
        while let Some(first) = unseen.iter().next().cloned() {
            unseen.remove(&first);
            let mut component = vec![first.clone()];
            let mut frontier = vec![first];
            while let Some(current_id) = frontier.pop() {
                let current = state
                    .frontier_admissions
                    .get(&current_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let connected: Vec<String> = unseen
                    .iter()
                    .filter(|other_id| {
                        let other = &state.frontier_admissions[*other_id];
                        let dependency_related =
                            current.task_id.as_ref().is_some_and(|task_id| {
                                other.task_id.as_ref().is_some_and(|other_task_id| {
                                    state.scheduled_tasks.get(task_id).is_some_and(|task| {
                                        task.dependency_ids.contains(other_task_id)
                                    }) || state
                                        .scheduled_tasks
                                        .get(other_task_id)
                                        .is_some_and(|task| task.dependency_ids.contains(task_id))
                                })
                            });
                        candidates_conflict(current, other) || dependency_related
                    })
                    .cloned()
                    .collect();
                for id in connected {
                    unseen.remove(&id);
                    component.push(id.clone());
                    frontier.push(id);
                }
            }
            component.sort();
            components.push(component);
        }
        for members in components {
            let mut impact = ImpactEnvelope {
                global_unknown: false,
                entity_ids: Vec::new(),
                resource_ids: Vec::new(),
                location_ids: Vec::new(),
                recipient_ids: Vec::new(),
                earliest_effect_time_ms: sim_time_ms,
            };
            for candidate_id in &members {
                let candidate = state
                    .frontier_admissions
                    .get(candidate_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                impact.global_unknown |= candidate.impact_envelope.global_unknown;
                impact
                    .entity_ids
                    .extend(candidate.impact_envelope.entity_ids.iter().cloned());
                impact
                    .resource_ids
                    .extend(candidate.impact_envelope.resource_ids.iter().cloned());
                impact
                    .location_ids
                    .extend(candidate.impact_envelope.location_ids.iter().cloned());
                impact
                    .recipient_ids
                    .extend(candidate.impact_envelope.recipient_ids.iter().cloned());
            }
            for ids in [
                &mut impact.entity_ids,
                &mut impact.resource_ids,
                &mut impact.location_ids,
                &mut impact.recipient_ids,
            ] {
                ids.sort();
                ids.dedup();
            }
            let group_id = format!(
                "a3-frontier-{}",
                &hash_value(&json!({
                    "sim_time_ms": sim_time_ms,
                    "members": members,
                    "version": crate::WP3A3_SCHEDULER_VERSION,
                }))?[..32]
            );
            for candidate_id in &members {
                state
                    .frontier_admissions
                    .get_mut(candidate_id)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                    .frontier_id = Some(group_id.clone());
            }
            state.frontier_groups.insert(
                group_id.clone(),
                ClosedFrontierGroup {
                    group_id,
                    sim_time_ms,
                    member_candidate_ids: members.clone(),
                    impact_envelope: impact,
                    dependency_hash: hash_value(&members)?,
                    phase: "collecting".into(),
                    admission_closed: true,
                    ordered_candidate_ids: Vec::new(),
                    tie_break_version: crate::WP3A3_TIE_BREAK_VERSION.into(),
                    tie_draw: None,
                    settled_index: 0,
                    failure_reasons: BTreeMap::new(),
                    event_ids: BTreeMap::new(),
                },
            );
        }
        let previous_time = state.sim_time_ms;
        record_frontier_progress(&mut state, previous_time, true, false)?;
        let seq = control
            .head_seq
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        remember(
            &mut state,
            scope,
            &command_key,
            digest,
            "administrator",
            "FrontierSealed",
            seq,
            None,
        );
        notice(&mut state, seq, "administrator");
        let parents = storage::read_events(&tx)?
            .last()
            .map(|event| vec![event.event_id.clone()])
            .unwrap_or_else(|| vec![state.world_identity.genesis_event_id.clone()]);
        let ack = persist_event(
            &tx,
            &mut control,
            state,
            "administrator",
            "FrontierSealed",
            parents,
            fault,
        )?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(ack)
    }

    pub fn set_fault(&mut self, p: Option<FaultPoint>) {
        self.fault = p;
    }
    pub fn event_log(&self, auth: &AuthContext) -> Result<Vec<Value>> {
        research(auth)?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        load_checked(&tx)?;
        let result = storage::read_events(&tx)?
            .iter()
            .map(|e| {
                let mut value =
                    serde_json::to_value(e).map_err(|_| Error::new("INVALID_SCHEMA"))?;
                if let Some(applied_effects) = value.get_mut("applied_effects") {
                    ensure_debug_summaries(applied_effects);
                }
                Ok(value)
            })
            .collect();
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        result
    }
    pub fn replay(&self, auth: &AuthContext) -> Result<Value> {
        research(auth)?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (state, _, _) = replay_store(&tx)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        state_debug_value(&state)
    }
    pub fn semantic_hash(&self) -> Result<String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let (s, _) = load_checked(&tx)?;
        let hash = semantic_hash_of(&s)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(hash)
    }
    pub fn history_hash(&self) -> Result<String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        load_checked(&tx)?;
        let (_, hash, _) = replay_store(&tx)?;
        tx.commit().map_err(|_| Error::new("STORAGE_ERROR"))?;
        Ok(hash)
    }
    pub fn sqlite_info(&self) -> Result<Value> {
        storage::sqlite_info(&self.conn)
    }
}

#[cfg(test)]
mod cancellation_replay_tests {
    use super::*;
    use crate::{BarrierChoice, MockEffect, MockScenario, MockTaskSpec};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DB: AtomicU64 = AtomicU64::new(0);

    fn temp_db(tag: &str) -> std::path::PathBuf {
        let id = NEXT_DB.fetch_add(1, Ordering::SeqCst);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "realworld_cancellation_replay_{tag}_{}_{}.sqlite",
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn scenario() -> MockScenario {
        MockScenario {
            tasks: vec![
                MockTaskSpec {
                    task_id: "threat-prelude".into(),
                    owner_id: "npc-b".into(),
                    goal_id: None,
                    due_sim_time_ms: 100,
                    decision_barrier_time_ms: None,
                    dependency_ids: Vec::new(),
                    global_unknown: false,
                    entity_ids: Vec::new(),
                    resource_ids: Vec::new(),
                    location_ids: vec!["hall".into()],
                    effect: MockEffect::VisibleThreat {
                        consequence_task_id: "danger-consequence".into(),
                        text: "门厅里有人举起了武器。".into(),
                    },
                },
                MockTaskSpec {
                    task_id: "danger-consequence".into(),
                    owner_id: "npc-b".into(),
                    goal_id: None,
                    due_sim_time_ms: 200,
                    decision_barrier_time_ms: None,
                    dependency_ids: vec!["threat-prelude".into()],
                    global_unknown: false,
                    entity_ids: Vec::new(),
                    resource_ids: vec!["key-unique".into()],
                    location_ids: vec!["hall".into()],
                    effect: MockEffect::ClaimItem {
                        item_id: "key-unique".into(),
                    },
                },
                MockTaskSpec {
                    task_id: "after-consequence".into(),
                    owner_id: "npc-b".into(),
                    goal_id: None,
                    due_sim_time_ms: 300,
                    decision_barrier_time_ms: None,
                    dependency_ids: vec!["danger-consequence".into()],
                    global_unknown: false,
                    entity_ids: Vec::new(),
                    resource_ids: Vec::new(),
                    location_ids: vec!["hall".into()],
                    effect: MockEffect::Marker {
                        text: "marker-after".into(),
                    },
                },
                MockTaskSpec {
                    task_id: "after-after-consequence".into(),
                    owner_id: "npc-b".into(),
                    goal_id: None,
                    due_sim_time_ms: 400,
                    decision_barrier_time_ms: None,
                    dependency_ids: vec!["after-consequence".into()],
                    global_unknown: false,
                    entity_ids: Vec::new(),
                    resource_ids: Vec::new(),
                    location_ids: vec!["hall".into()],
                    effect: MockEffect::Marker {
                        text: "marker-after-after".into(),
                    },
                },
            ],
            key_on_hall_floor: true,
            npc_b_in_hall: true,
        }
    }

    fn tampered_history<F>(tag: &str, mutate: F) -> std::path::PathBuf
    where
        F: FnOnce(&mut WorldState),
    {
        let path = temp_db(tag);
        let mut runtime =
            Runtime::create_cancellation_scenario(&path, 101, scenario()).expect("WP3 scenario");
        let binding = runtime.run().expect("run");
        runtime.tick(&binding).expect("threat prelude");
        let barrier_id = runtime
            .read_observation_feed(&crate::AuthContext::Player, None)
            .expect("feed")
            .barriers[0]
            .barrier_id
            .clone();
        runtime
            .respond(
                &crate::AuthContext::Player,
                &barrier_id,
                BarrierChoice::Avoid,
            )
            .expect("avoid");
        drop(runtime);

        let conn = Connection::open(&path).expect("sqlite");
        let mut event = storage::read_events(&conn)
            .expect("events")
            .pop()
            .expect("PlayerResponse event");
        mutate(&mut event.applied_effects);
        event.post_hash = event_hash(&event).expect("event hash");
        conn.execute(
            "UPDATE events SET json = ?1, post_hash = ?2 WHERE seq = ?3",
            rusqlite::params![
                serde_json::to_string(&event).expect("event JSON"),
                event.post_hash,
                event.seq.to_string()
            ],
        )
        .expect("rewrite event");
        storage::write_projection(
            &conn,
            &event.applied_effects,
            &semantic_hash_of(&event.applied_effects).expect("semantic hash"),
        )
        .expect("rewrite projection");
        storage::write_cancelled_tasks(&conn, &event.applied_effects)
            .expect("rewrite cancellation mirror");
        path
    }

    #[test]
    fn replay_rejects_existing_reference_with_wrong_direct_cause() {
        let path = tampered_history("wrong-cause", |state| {
            state
                .cancelled_tasks
                .get_mut("after-consequence")
                .expect("cancelled task")
                .cause_task_id = "after-after-consequence".into();
        });
        assert_eq!(
            Runtime::open(&path)
                .expect_err("wrong existing cause must fail replay")
                .code(),
            "CORRUPT_STATE"
        );
    }

    #[test]
    fn replay_rejects_existing_extra_player_avoid_root() {
        let path = tampered_history("extra-root", |state| {
            let cancellation = state
                .cancelled_tasks
                .get_mut("after-consequence")
                .expect("cancelled task");
            cancellation.source_kind = "player_avoid".into();
            cancellation.cause_task_id = "after-consequence".into();
        });
        assert_eq!(
            Runtime::open(&path)
                .expect_err("extra existing root must fail replay")
                .code(),
            "CORRUPT_STATE"
        );
    }

    #[test]
    fn replay_hash_control_accepts_legal_audit_reason_change() {
        let path = tampered_history("valid-reason", |state| {
            state
                .cancelled_tasks
                .get_mut("danger-consequence")
                .expect("cancelled task")
                .reason = "same legal cancellation, alternate audit wording".into();
        });
        Runtime::open(&path).expect("valid event and mirror hashes must remain readable");
    }
}

#[cfg(test)]
mod authority_guard_tests {
    use super::*;
    use crate::{AuthorityBootstrap, MockScenario};
    use std::{
        sync::{
            atomic::{AtomicU64, Ordering},
            mpsc::{Receiver, sync_channel},
        },
        time::Duration,
    };

    static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

    fn managed_fixture() -> (std::path::PathBuf, AuthorityRegistry) {
        let root = std::env::temp_dir().join(format!(
            "realworld-runtime-authority-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).expect("fixture root");
        let world = root.join("world.sqlite");
        let runtime = Runtime::create_administration_scenario(&world, 17, MockScenario::default())
            .expect("world fixture");
        let state = runtime
            .debug_state(&AuthContext::Administrator)
            .expect("world identity");
        let key = AuthorityKey::new(
            "device-runtime-authority",
            state["world_identity"]["world_id"]
                .as_str()
                .expect("world id"),
            state["world_identity"]["branch_id"]
                .as_str()
                .expect("branch id"),
        )
        .expect("authority key");
        let registry = AuthorityRegistry::initialize_new_world(
            root.join("authority"),
            key.clone(),
            AuthorityBootstrap::default(),
        )
        .expect("authority registry");
        storage::write_meta(
            &runtime.conn,
            storage::AUTHORITY_CONTRACT_VERSION_KEY,
            storage::MANAGED_AUTHORITY_CONTRACT_VERSION,
        )
        .expect("managed version marker");
        storage::write_meta(
            &runtime.conn,
            storage::AUTHORITY_KEY_DIGEST_KEY,
            &key.key_digest(),
        )
        .expect("managed digest marker");
        drop(runtime);
        (world, registry)
    }

    fn await_acquired(receiver: &Receiver<()>) {
        receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("competing fence should acquire after world commit");
    }

    #[test]
    fn managed_write_guard_holds_fence_until_world_commit() {
        let (world, registry) = managed_fixture();
        let mut runtime = Runtime::open_managed(&world, registry.clone()).expect("managed open");
        let guard = runtime.begin_write().expect("managed write guard");
        let (attempt_tx, attempt_rx) = sync_channel(1);
        let (acquired_tx, acquired_rx) = sync_channel(1);
        let contender_registry = registry.clone();
        let contender = std::thread::spawn(move || {
            attempt_tx.send(()).expect("attempt signal");
            let fence = contender_registry
                .acquire_fence(FencePurpose::OrdinaryCommit)
                .expect("contender fence");
            acquired_tx.send(()).expect("acquired signal");
            fence.release().expect("contender release");
        });

        attempt_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("contender should report its attempt");
        assert!(
            acquired_rx
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "competing fence acquired before world commit"
        );
        guard.commit().expect("world commit releases fence");
        await_acquired(&acquired_rx);
        contender.join().expect("contender join");
        drop(runtime);
        let _ = std::fs::remove_dir_all(world.parent().expect("fixture parent").to_owned());
    }
}
