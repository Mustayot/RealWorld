//! Product-only ownership of cross-store lifecycle operations.
//!
//! The databases remain authoritative for writer control and sends. The
//! intent records an already chosen operation, not permission to execute a
//! model call or recover an unknown provider outcome.

use super::{OPEN_DB, ProductSession, RESEARCH_DB, SessionMeta, write_json_atomically};
use crate::open_storage::OpenStore;
use crate::product_world::ProductWorldFixture;
use crate::research_store::ResearchStore;
use crate::{Error, OpenRuntime, ResearchHead, ResearchHost, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

const INTENT_FILE: &str = "product_control.json";
const MAX_INTENT_BYTES: u64 = 16 * 1024;
const INTENT_SCHEMA: &str = "realworld-demo.control/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Pause,
    Resume,
    Quit,
}

impl Operation {
    fn stop_reason(self) -> &'static str {
        match self {
            Self::Pause => "product_pause",
            Self::Resume => "product_interrupted_resume",
            Self::Quit => "product_quit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorldControl {
    seq: u64,
    digest: String,
    epoch: u64,
    paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResearchControl {
    head: ResearchHead,
    paused: bool,
    closed: bool,
    reason: Option<String>,
}

impl ResearchControl {
    fn epoch(&self) -> Result<u64> {
        crate::parse_counter(&self.head.run_epoch)
    }

    fn generation(&self) -> Result<u64> {
        crate::parse_counter(&self.head.writer_generation)
    }

    fn same_history(&self, other: &Self) -> bool {
        let mut head = self.head.clone();
        head.run_epoch.clone_from(&other.head.run_epoch);
        head.writer_generation
            .clone_from(&other.head.writer_generation);
        head == other.head
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlState {
    world: WorldControl,
    research: ResearchControl,
}

impl ControlState {
    fn observe(runtime: &OpenRuntime, host: &ResearchHost) -> Result<Self> {
        let projection = runtime.projection()?;
        Ok(Self {
            world: WorldControl {
                seq: projection.seq,
                digest: projection.head_digest,
                epoch: runtime.run_epoch(),
                paused: runtime.is_paused()?,
            },
            research: ResearchControl {
                head: host.head().clone(),
                paused: host.is_paused(),
                closed: host.run_outcome().state == "closed",
                reason: host.pause_reason().map(str::to_owned),
            },
        })
    }

    fn aligned(&self) -> Result<bool> {
        Ok(self.world.epoch == self.research.epoch()?
            && self.world.paused == self.research.paused
            && (!self.research.closed || self.research.paused))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ControlIntent {
    schema: String,
    session_id: String,
    world_id: String,
    branch_id: String,
    pack_digest: String,
    operation: Operation,
    start: ControlState,
    // A writer open normally claims a new research generation. Authorize at
    // most the next claim in the intent before opening either writer, so a
    // crash during that claim is distinguishable from a stale intent.
    generation_limit: u64,
}

fn blocked() -> Error {
    Error::new("OPEN_BLOCKED")
}

fn next_epoch(epoch: u64) -> Result<u64> {
    epoch.checked_add(1).ok_or_else(blocked)
}

impl ControlIntent {
    fn new(meta: &SessionMeta, operation: Operation, start: ControlState) -> Result<Self> {
        if !start.aligned()? || start.research.reason.as_deref() == Some("RECONCILIATION_REQUIRED")
        {
            return Err(blocked());
        }
        let generation_limit = start.research.generation()?;
        Ok(Self {
            schema: INTENT_SCHEMA.into(),
            session_id: meta.session_id.clone(),
            world_id: meta.world_id.clone(),
            branch_id: meta.branch_id.clone(),
            pack_digest: meta.pack_digest.clone(),
            operation,
            start,
            generation_limit,
        })
    }

    fn read(root: &Path) -> Result<Option<Self>> {
        let file = match File::open(root.join(INTENT_FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(blocked()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_INTENT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| blocked())?;
        if bytes.len() as u64 > MAX_INTENT_BYTES {
            return Err(blocked());
        }
        let intent = serde_json::from_slice(&bytes).map_err(|_| blocked())?;
        Ok(Some(intent))
    }

    fn persist(&self, root: &Path) -> Result<()> {
        let size = serde_json::to_vec_pretty(self)
            .map_err(|_| Error::new("SERIALIZE_ERROR"))?
            .len() as u64;
        if size > MAX_INTENT_BYTES {
            return Err(blocked());
        }
        write_json_atomically(&root.join(INTENT_FILE), self)
    }

    fn validate(&self, meta: &SessionMeta, current: &ControlState) -> Result<()> {
        if self.schema != INTENT_SCHEMA
            || self.session_id != meta.session_id
            || self.world_id != meta.world_id
            || self.branch_id != meta.branch_id
            || self.pack_digest != meta.pack_digest
            || !self.start.aligned()?
            || self.start.world.seq != current.world.seq
            || self.start.world.digest != current.world.digest
            || !self.start.research.same_history(&current.research)
        {
            return Err(blocked());
        }
        let generation = current.research.generation()?;
        let initial_generation = self.start.research.generation()?;
        if generation < initial_generation
            || generation > self.generation_limit
            || generation < self.generation_limit.saturating_sub(1)
        {
            return Err(blocked());
        }
        let e = self.start.world.epoch;
        let r = current.research.epoch()?;
        let w = current.world.epoch;
        let initial_research = r == e
            && current.research.paused == self.start.research.paused
            && current.research.closed == self.start.research.closed
            && current.research.reason == self.start.research.reason;
        let initial_world = w == e && current.world.paused == self.start.world.paused;
        let stopped = |epoch| {
            r == epoch
                && current.research.paused
                && !current.research.closed
                && current.research.reason.as_deref() == Some(self.operation.stop_reason())
        };
        let closed = |epoch| {
            self.operation == Operation::Quit
                && r == epoch
                && current.research.paused
                && current.research.closed
                && current.research.reason.as_deref() == Some("close")
        };
        let valid = if self.operation == Operation::Resume && self.start.world.paused {
            let resumed = next_epoch(e)?;
            let rolled_back = next_epoch(resumed)?;
            let research_running = r == resumed
                && !current.research.paused
                && !current.research.closed
                && current.research.reason.is_none();
            let world_running = w == resumed && !current.world.paused;
            (initial_research && initial_world)
                || (research_running && (initial_world || world_running))
                || (stopped(rolled_back)
                    && (world_running || (current.world.paused && (e..=rolled_back).contains(&w))))
        } else if self.start.world.paused {
            initial_world && (initial_research || closed(e))
        } else {
            let stop = next_epoch(e)?;
            let world_stopped = current.world.paused && w == stop;
            (initial_research && initial_world)
                || (stopped(stop) && (initial_world || world_stopped))
                || (closed(stop) && world_stopped)
        };
        if !valid {
            return Err(blocked());
        }
        Ok(())
    }

    fn arm_recovery(&mut self, root: &Path, current: &ControlState) -> Result<()> {
        self.generation_limit = next_epoch(current.research.generation()?)?;
        self.persist(root)
    }
}

/// Older saves have no intent. A host paused specifically by the old product
/// stop, exactly one epoch ahead of a running world, identifies a safe stop.
/// Other divergent states must not be made more ambiguous by generic recovery.
fn legacy_stop(
    meta: &SessionMeta,
    current: &ControlState,
    persisted_session_id: &str,
) -> Result<Option<ControlIntent>> {
    if current.world.paused == current.research.paused {
        if current.world.paused && current.research.reason.as_deref() == Some("RECOVERY") {
            return Err(blocked());
        }
        return Ok(None);
    }
    if !current.world.paused
        && current.research.paused
        && !current.research.closed
        && current.research.reason.as_deref() == Some("RECOVERY")
    {
        // A crash during ordinary writer open, before its automatic resume.
        return Ok(None);
    }
    let operation = match current.research.reason.as_deref() {
        Some("product_pause") => Operation::Pause,
        Some("product_quit") => Operation::Quit,
        _ => return Err(blocked()),
    };
    if current.world.paused
        || !current.research.paused
        || current.research.closed
        || current.research.epoch()? != next_epoch(current.world.epoch)?
        || persisted_session_id != meta.session_id
    {
        return Err(blocked());
    }
    let mut start = current.clone();
    start.research.paused = false;
    start.research.reason = None;
    start.research.head.run_epoch = start.world.epoch.to_string();
    Ok(Some(ControlIntent::new(meta, operation, start)?))
}

pub(super) fn open_writers(
    root: &Path,
    meta: &SessionMeta,
    fixture: &ProductWorldFixture,
) -> Result<(OpenRuntime, ResearchHost, Option<ControlIntent>)> {
    let mut intent = ControlIntent::read(root)?;
    let (projection, epoch, paused) = OpenStore::inspect_product_control(
        root.join(OPEN_DB),
        fixture.open_pack(),
        &meta.branch_id,
    )?;
    let research = ResearchStore::inspect_product_control(root.join(RESEARCH_DB))?;
    if research.head.world_id != fixture.research_pack().pack.world_id
        || research.head.pack_digest != fixture.research_pack().pack.digest
        || research.head.branch_id != meta.branch_id
    {
        return Err(Error::new("INVALID_REFERENCE"));
    }
    let current = ControlState {
        world: WorldControl {
            seq: projection.seq,
            digest: projection.head_digest,
            epoch,
            paused,
        },
        research: ResearchControl {
            head: research.head,
            paused: research.paused,
            closed: research.closed,
            reason: research.reason,
        },
    };
    if intent.is_none() {
        intent = legacy_stop(meta, &current, &research.session_id)?;
    }
    if let Some(intent) = &mut intent {
        if research.pending_reconciliation {
            return Err(Error::new("RECONCILIATION_REQUIRED"));
        }
        if research.session_id != meta.session_id {
            return Err(blocked());
        }
        intent.validate(meta, &current)?;
        intent.arm_recovery(root, &current)?;
    }
    let mut runtime = OpenRuntime::open_existing_with_branch(
        root.join(OPEN_DB),
        fixture.open_pack().clone(),
        &meta.branch_id,
    )?;
    let mut host = match &intent {
        Some(intent) => ResearchHost::open_for_product_stop(
            root.join(RESEARCH_DB),
            &meta.session_id,
            intent.operation.stop_reason(),
        )?,
        None => ResearchHost::open(root.join(RESEARCH_DB), &meta.session_id)?,
    };
    if let Some(intent) = &intent {
        if host.has_pending_reconciliation()? {
            return Err(Error::new("RECONCILIATION_REQUIRED"));
        }
        intent.validate(meta, &ControlState::observe(&runtime, &host)?)?;
    } else {
        if host.is_paused() && host.pause_reason() == Some("RECOVERY") {
            host.resume(&meta.session_id)?;
        }
        if runtime.is_paused()? != host.is_paused() {
            return Err(blocked());
        }
        synchronize_epoch(&mut runtime, &host)?;
    }
    Ok((runtime, host, intent))
}

fn synchronize_epoch(runtime: &mut OpenRuntime, host: &ResearchHost) -> Result<()> {
    let research_epoch = crate::parse_counter(&host.head().run_epoch)?;
    if runtime.run_epoch() > research_epoch {
        return Err(Error::new("STALE_EPOCH"));
    }
    while runtime.run_epoch() < research_epoch {
        runtime.advance_epoch()?;
    }
    Ok(())
}

impl ProductSession {
    pub(super) fn finish_lifecycle_open(&mut self, intent: Option<ControlIntent>) -> Result<()> {
        if let Some(intent) = intent {
            self.control_fenced = true;
            if !self.host.is_paused() {
                return Err(blocked());
            }
            // Complete only missing stop effects. In particular, a partially
            // resumed host was stopped by its existing crash recovery path;
            // never resume it automatically under an interrupted intent.
            if !self.runtime.is_paused()? {
                self.runtime.pause()?;
            }
            synchronize_epoch(&mut self.runtime, &self.host)?;
            if intent.operation == Operation::Quit && self.host.run_outcome().state != "closed" {
                self.host.close()?;
            }
            self.publish_control_state()?;
            self.clear_control_intent()?;
        } else {
            self.publish_control_state()?;
        }
        Ok(())
    }

    pub(super) fn pause(&mut self) -> Result<Value> {
        self.control(Operation::Pause)
    }

    pub(super) fn resume(&mut self) -> Result<Value> {
        self.control(Operation::Resume)
    }

    pub(super) fn quit(&mut self) -> Result<Value> {
        self.control(Operation::Quit)
    }

    fn control(&mut self, operation: Operation) -> Result<Value> {
        if self.control_fenced {
            return Err(blocked());
        }
        if self.host.has_pending_reconciliation()? {
            return Err(Error::new("RECONCILIATION_REQUIRED"));
        }
        self.control_fenced = true;
        let intent = ControlIntent::new(
            &self.meta,
            operation,
            ControlState::observe(&self.runtime, &self.host)?,
        )?;
        intent.persist(&self.root)?;
        match operation {
            Operation::Pause | Operation::Quit => {
                if !self.host.is_paused() {
                    self.host.pause(operation.stop_reason())?;
                }
                if !self.runtime.is_paused()? {
                    self.runtime.pause()?;
                }
                if operation == Operation::Quit && self.host.run_outcome().state != "closed" {
                    self.host.close()?;
                }
            }
            Operation::Resume => {
                if self.host.is_paused() {
                    self.host.resume(&self.meta.session_id)?;
                }
                if self.runtime.is_paused()? {
                    self.runtime.reopen()?;
                }
            }
        }
        self.publish_control_state()?;
        self.clear_control_intent()?;
        let status = match operation {
            Operation::Pause => "paused",
            Operation::Resume => "running",
            Operation::Quit => "closed",
        };
        Ok(json!({"status": status, "mode": self.mode.label()}))
    }

    fn publish_control_state(&mut self) -> Result<()> {
        let state = ControlState::observe(&self.runtime, &self.host)?;
        if !state.aligned()? {
            return Err(blocked());
        }
        self.cursor.paused = state.research.paused;
        self.cursor.clean_stop = state.research.closed;
        self.persist_cursor_and_slots()
    }

    fn clear_control_intent(&mut self) -> Result<()> {
        fs::remove_file(self.root.join(INTENT_FILE)).map_err(|_| Error::new("STORAGE_ERROR"))?;
        self.control_fenced = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_demo::tests::test_session;
    use crate::product_demo::{CURSOR_FILE, SLOT_FILE, replay_session};
    use rusqlite::Connection;

    fn audit_count(root: &Path, operation: &str) -> i64 {
        let conn = Connection::open(root.join(OPEN_DB)).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM open_v1_audit WHERE id LIKE ?1",
            [format!("audit-control-{operation}-%")],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn intent_for(session: &ProductSession, operation: Operation) -> ControlIntent {
        ControlIntent::new(
            &session.meta,
            operation,
            ControlState::observe(&session.runtime, &session.host).unwrap(),
        )
        .unwrap()
    }

    fn assert_recovery(
        root: &Path,
        initial: &ControlState,
        epoch: u64,
        closed: bool,
        pause_audits: i64,
        reopen_audits: i64,
    ) {
        let slots = fs::read(root.join(SLOT_FILE)).unwrap();
        let mut previous_cursor = None;
        for _ in 0..2 {
            let session = ProductSession::open(root, None).unwrap();
            let actual = ControlState::observe(&session.runtime, &session.host).unwrap();
            assert!(actual.aligned().unwrap());
            assert!(actual.world.paused);
            assert_eq!(actual.world.epoch, epoch);
            assert_eq!(actual.research.closed, closed);
            assert_eq!(actual.world.seq, initial.world.seq);
            assert_eq!(actual.world.digest, initial.world.digest);
            assert!(actual.research.same_history(&initial.research));
            assert_eq!(session.host.reserved_provider_call_count().unwrap(), 0);
            assert_eq!(session.host.http_response_count().unwrap(), 0);
            assert!(session.cursor.paused);
            assert_eq!(session.cursor.clean_stop, closed);
            assert!(!session.control_fenced);
            assert!(!root.join(INTENT_FILE).exists());
            assert_eq!(fs::read(root.join(SLOT_FILE)).unwrap(), slots);
            assert_eq!(audit_count(root, "pause"), pause_audits);
            assert_eq!(audit_count(root, "reopen"), reopen_audits);
            let cursor = fs::read(root.join(CURSOR_FILE)).unwrap();
            if let Some(previous) = &previous_cursor {
                assert_eq!(previous, &cursor);
            }
            previous_cursor = Some(cursor);
            assert_eq!(replay_session(root).unwrap()["live_posts"], 0);
            drop(session);
        }
        let mut session = ProductSession::open(root, None).unwrap();
        assert_eq!(
            session.dispatch("/wait").unwrap_err().code(),
            "WRITER_NOT_ACTIVE"
        );
        session.dispatch("/resume").unwrap();
        session.dispatch("/say recovery-check").unwrap();
        assert_eq!(
            session.runtime.projection().unwrap().seq,
            initial.world.seq + 1
        );
        session.dispatch("/quit").unwrap();
        drop(session);
        assert_eq!(
            replay_session(root).unwrap()["replayed_seq"],
            initial.world.seq + 1
        );
        fs::remove_dir_all(root).unwrap();
    }

    // Materialize the process-death boundaries using the same durable store
    // operations as the product owner. No fake provider outcome is introduced.
    fn stop_cuts(operation: Operation) {
        let closed = operation == Operation::Quit;
        let store_legs = if closed { 3 } else { 2 };
        for cut in 0..=store_legs + 1 {
            let (root, mut session) = test_session(&format!("stop-{operation:?}-{cut}"));
            let intent = intent_for(&session, operation);
            let initial = intent.start.clone();
            let pause_audits = audit_count(&root, "pause");
            let reopen_audits = audit_count(&root, "reopen");
            intent.persist(&root).unwrap();
            if cut >= 1 {
                session.host.pause(operation.stop_reason()).unwrap();
            }
            if cut >= 2 {
                session.runtime.pause().unwrap();
            }
            if closed && cut >= 3 {
                session.host.close().unwrap();
            }
            if cut > store_legs {
                session.publish_control_state().unwrap();
            }
            drop(session);
            assert_recovery(
                &root,
                &initial,
                initial.world.epoch + 1,
                closed,
                pause_audits + 1,
                reopen_audits,
            );
        }
    }

    #[test]
    fn interrupted_pause_recovers_each_durable_boundary() {
        stop_cuts(Operation::Pause);
    }

    #[test]
    fn interrupted_quit_recovers_each_durable_boundary() {
        stop_cuts(Operation::Quit);
    }

    #[test]
    fn interrupted_resume_recovers_each_durable_boundary_without_running() {
        for cut in 0..=3 {
            let (root, mut session) = test_session(&format!("resume-cut-{cut}"));
            session.dispatch("/quit").unwrap();
            drop(session);
            let mut session = ProductSession::open(&root, None).unwrap();
            let intent = intent_for(&session, Operation::Resume);
            let initial = intent.start.clone();
            let pause_audits = audit_count(&root, "pause");
            let reopen_audits = audit_count(&root, "reopen");
            intent.persist(&root).unwrap();
            if cut >= 1 {
                session.host.resume(&session.meta.session_id).unwrap();
            }
            if cut >= 2 {
                session.runtime.reopen().unwrap();
            }
            if cut >= 3 {
                session.publish_control_state().unwrap();
            }
            drop(session);
            assert_recovery(
                &root,
                &initial,
                initial.world.epoch + if cut == 0 { 0 } else { 2 },
                cut == 0,
                pause_audits + if cut >= 2 { 1 } else { 0 },
                reopen_audits + if cut >= 2 { 1 } else { 0 },
            );
        }
    }

    #[test]
    fn failed_intent_publication_never_touches_either_authority() {
        let (root, mut session) = test_session("intent-publication-fault");
        let initial = ControlState::observe(&session.runtime, &session.host).unwrap();
        fs::create_dir(root.join(INTENT_FILE)).unwrap();
        assert_eq!(
            session.dispatch("/quit").unwrap_err().code(),
            "STORAGE_ERROR"
        );
        assert_eq!(
            ControlState::observe(&session.runtime, &session.host).unwrap(),
            initial
        );
        assert_eq!(
            session.dispatch("/say fenced").unwrap_err().code(),
            "OPEN_BLOCKED"
        );
        fs::remove_dir(root.join(INTENT_FILE)).unwrap();
        drop(session);
        let reopened = ProductSession::open(&root, None).unwrap();
        assert!(!reopened.runtime.is_paused().unwrap());
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cursor_publication_failure_leaves_intent_for_recovery() {
        let (root, mut session) = test_session("control-cursor-fault");
        let initial = ControlState::observe(&session.runtime, &session.host).unwrap();
        let pause_audits = audit_count(&root, "pause");
        let reopen_audits = audit_count(&root, "reopen");
        let cursor_path = root.join(CURSOR_FILE);
        let cursor = fs::read(&cursor_path).unwrap();
        fs::remove_file(&cursor_path).unwrap();
        fs::create_dir(&cursor_path).unwrap();
        assert_eq!(
            session.dispatch("/quit").unwrap_err().code(),
            "STORAGE_ERROR"
        );
        assert!(root.join(INTENT_FILE).is_file());
        assert_eq!(session.wait_round().unwrap_err().code(), "OPEN_BLOCKED");
        fs::remove_dir(&cursor_path).unwrap();
        fs::write(&cursor_path, cursor).unwrap();
        drop(session);
        assert_recovery(
            &root,
            &initial,
            initial.world.epoch + 1,
            true,
            pause_audits + 1,
            reopen_audits,
        );
    }

    #[test]
    fn legacy_stop_recovers_but_ambiguous_resume_does_not_churn_epochs() {
        let (root, mut session) = test_session("legacy-stop");
        let initial = ControlState::observe(&session.runtime, &session.host).unwrap();
        let pause_audits = audit_count(&root, "pause");
        let reopen_audits = audit_count(&root, "reopen");
        session.host.pause("product_quit").unwrap();
        drop(session);
        assert_recovery(
            &root,
            &initial,
            initial.world.epoch + 1,
            true,
            pause_audits + 1,
            reopen_audits,
        );

        let (root, mut session) = test_session("legacy-ambiguous-resume");
        session.dispatch("/pause").unwrap();
        session.host.resume(&session.meta.session_id).unwrap();
        let meta = session.meta.clone();
        let fixture = ProductWorldFixture::for_world_id(&meta.world_id).unwrap();
        let world_before = session.runtime.run_epoch();
        let research_before = session.host.head().clone();
        drop(session);
        for _ in 0..2 {
            assert_eq!(
                ProductSession::open(&root, None).err().unwrap().code(),
                "OPEN_BLOCKED"
            );
            let (_, epoch, _) = OpenStore::inspect_product_control(
                root.join(OPEN_DB),
                fixture.open_pack(),
                &meta.branch_id,
            )
            .unwrap();
            assert_eq!(epoch, world_before);
            assert_eq!(
                ResearchStore::inspect_product_control(root.join(RESEARCH_DB))
                    .unwrap()
                    .head,
                research_before
            );
            assert_eq!(replay_session(&root).unwrap()["live_posts"], 0);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn foreign_stale_and_malformed_intents_are_rejected_before_writer_open() {
        let (root, mut session) = test_session("invalid-control-intent");
        let stale = intent_for(&session, Operation::Quit);
        session.dispatch("/say advance-history").unwrap();
        let current = intent_for(&session, Operation::Quit);
        current.persist(&root).unwrap();
        let bytes = fs::read(root.join(INTENT_FILE)).unwrap();
        assert_eq!(
            ProductSession::open(&root, None).err().unwrap().code(),
            "WRITER_NOT_ACTIVE"
        );
        assert_eq!(fs::read(root.join(INTENT_FILE)).unwrap(), bytes);
        let world_before = session.runtime.run_epoch();
        let research_before = session.host.head().clone();
        let meta = session.meta.clone();
        let fixture = ProductWorldFixture::for_world_id(&meta.world_id).unwrap();
        drop(session);

        let mut foreign = current.clone();
        foreign.branch_id.push_str("-foreign");
        for bytes in [
            serde_json::to_vec(&stale).unwrap(),
            serde_json::to_vec(&foreign).unwrap(),
            b"{".to_vec(),
        ] {
            fs::write(root.join(INTENT_FILE), bytes).unwrap();
            for _ in 0..2 {
                assert_eq!(
                    ProductSession::open(&root, None).err().unwrap().code(),
                    "OPEN_BLOCKED"
                );
                let (_, epoch, _) = OpenStore::inspect_product_control(
                    root.join(OPEN_DB),
                    fixture.open_pack(),
                    &meta.branch_id,
                )
                .unwrap();
                assert_eq!(epoch, world_before);
                assert_eq!(
                    ResearchStore::inspect_product_control(root.join(RESEARCH_DB))
                        .unwrap()
                        .head,
                    research_before
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_fences_a_persisted_reconciliation_required_state() {
        let (root, mut session) = test_session("control-reconciliation");
        let intent = intent_for(&session, Operation::Quit);
        intent.persist(&root).unwrap();
        session.host.pause("RECONCILIATION_REQUIRED").unwrap();
        let before = session.host.head().clone();
        drop(session);
        for _ in 0..2 {
            assert_eq!(
                ProductSession::open(&root, None).err().unwrap().code(),
                "RECONCILIATION_REQUIRED"
            );
            let research = ResearchStore::inspect_product_control(root.join(RESEARCH_DB)).unwrap();
            assert_eq!(research.head, before);
            assert_eq!(research.reason.as_deref(), Some("RECONCILIATION_REQUIRED"));
            assert!(root.join(INTENT_FILE).is_file());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
