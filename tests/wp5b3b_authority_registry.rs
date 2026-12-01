use realworld::{
    AUTHORITY_REGISTRY_VERSION, ActivationReceipt, AuthorityBootstrap, AuthorityKey,
    AuthorityRegistry, AuthorityState, DestinationBootstrap, DestinationOffer, DestinationState,
    FencePurpose, ProbeImportReadback, ProbeImportRecord, ProbeStatus, SourcePauseProbe,
    SourceSealReceipt, TransferBinding, TransferEvidence, TransferGrant, TransferPhase,
    TransitionRequest,
};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(label: &str) -> Self {
        let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "realworld-wp5b3b-{label}-{}-{id}",
            std::process::id()
        )))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn key(suffix: &str) -> AuthorityKey {
    AuthorityKey::new(
        format!("device-{suffix}"),
        format!("world-{suffix}"),
        format!("branch-{suffix}"),
    )
    .expect("canonical authority key")
}

fn registry(root: &TempRoot, suffix: &str) -> (AuthorityRegistry, AuthorityKey) {
    let authority_key = key(suffix);
    let registry = AuthorityRegistry::initialize_new_world(
        root.path(),
        authority_key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("new authority registry");
    (registry, authority_key)
}

fn destination_registry(root: &TempRoot, suffix: &str) -> AuthorityRegistry {
    AuthorityRegistry::initialize_destination(
        root.path(),
        key(suffix),
        DestinationBootstrap::default(),
    )
    .expect("new destination registry")
}

fn binding_for(registry: &AuthorityRegistry) -> TransferBinding {
    let control = registry.read_control().expect("control");
    let (source, destination) = if control.state == AuthorityState::Inactive {
        (
            format!("source-{}", registry.key().world_id()),
            registry.key().device_instance_id().to_owned(),
        )
    } else {
        (
            registry.key().device_instance_id().to_owned(),
            format!("destination-{}", registry.key().world_id()),
        )
    };
    TransferBinding::new(
        format!("transfer-{}", registry.key().world_id()),
        source,
        destination,
        registry.key().branch_id(),
        "offer-nonce",
        1,
        1,
    )
    .expect("transfer binding")
}

fn request(
    registry: &AuthorityRegistry,
    operation_id: &str,
    payload: serde_json::Value,
) -> TransitionRequest {
    let control = registry.read_control().expect("control");
    TransitionRequest::new_with_binding(
        operation_id,
        control.writer_generation,
        control.revision,
        binding_for(registry),
        payload,
    )
    .expect("transition request")
}

fn request_with_binding(
    registry: &AuthorityRegistry,
    operation_id: &str,
    binding: TransferBinding,
    payload: serde_json::Value,
) -> TransitionRequest {
    let control = registry.read_control().expect("control");
    TransitionRequest::new_with_binding(
        operation_id,
        control.writer_generation,
        control.revision,
        binding,
        payload,
    )
    .expect("transition request")
}

fn operation_rows(registry: &AuthorityRegistry) -> Vec<(String, String)> {
    let connection = Connection::open(registry.path()).expect("operation database");
    let mut statement = connection
        .prepare("SELECT operation_id, phase FROM transfer_operations ORDER BY operation_id, phase")
        .expect("operation rows");
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("operation rows")
        .map(|row| row.expect("operation row"))
        .collect()
}

fn source_with_persisted_offer(
    root: &TempRoot,
    suffix: &str,
) -> (AuthorityRegistry, TransferBinding, DestinationOffer) {
    let (source, source_key) = registry(root, suffix);
    let destination_key = AuthorityKey::new(
        format!("device-target-{suffix}"),
        source_key.world_id(),
        source_key.branch_id(),
    )
    .expect("destination key");
    let destination = AuthorityRegistry::initialize_destination(
        root.path(),
        destination_key.clone(),
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let offer = DestinationOffer::new(
        format!("transfer-{}", source_key.world_id()),
        source_key.device_instance_id(),
        destination_key.device_instance_id(),
        "offer-nonce",
        source_key.branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    destination
        .create_destination_offer(
            &TransitionRequest::new("destination-offered", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist offer");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        1,
        1,
    )
    .expect("binding");
    (source, binding, offer)
}

fn init_probe_database(path: &Path) {
    let connection = Connection::open(path).expect("probe database");
    connection
        .execute_batch(
            "CREATE TABLE probe_control (
                id INTEGER PRIMARY KEY CHECK(id=0),
                status TEXT NOT NULL,
                run_epoch TEXT NOT NULL,
                head_seq TEXT NOT NULL,
                operation_id TEXT NOT NULL,
                transfer_id TEXT NOT NULL DEFAULT '',
                activation_operation_id TEXT NOT NULL DEFAULT '',
                target_instance_id TEXT NOT NULL DEFAULT '',
                imported_probe_operation_id TEXT NOT NULL DEFAULT '',
                semantic_state_hash TEXT NOT NULL DEFAULT '',
                history_hash TEXT NOT NULL DEFAULT '',
                bundle_digest TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO probe_control(id,status,run_epoch,head_seq,operation_id)
            VALUES (0,'NEW','1','0','none');",
        )
        .expect("probe schema");
}

fn source_seal_from_persisted_pause(
    root: &TempRoot,
    label: &str,
    binding: &TransferBinding,
    source_sealing_operation_id: &str,
) -> SourceSealReceipt {
    let path = root.path().join(format!("pause-probe-{label}.sqlite"));
    init_probe_database(&path);
    let (semantic, history, bundle) = evidence_hashes();
    let probe_operation_id = format!("pause-probe-{label}");
    let connection = Connection::open(&path).expect("probe database");
    connection
        .execute(
            "UPDATE probe_control
             SET status='PAUSED',run_epoch='2',head_seq='42',operation_id=?1,
                 transfer_id=?2,target_instance_id=?3,semantic_state_hash=?4,
                 history_hash=?5,bundle_digest=?6
             WHERE id=0",
            params![
                probe_operation_id,
                binding.transfer_id,
                binding.destination_instance_id,
                semantic,
                history,
                bundle,
            ],
        )
        .expect("pause probe row");
    drop(connection);
    let probe = SourcePauseProbe::read_paused_from_path(
        &path,
        &binding.transfer_id,
        &binding.destination_instance_id,
        &probe_operation_id,
    )
    .expect("pause probe readback");
    SourceSealReceipt::from_pause_probe(&probe, binding, source_sealing_operation_id)
        .expect("source seal receipt from persisted pause")
}

fn imported_readback(
    root: &TempRoot,
    label: &str,
    record: &ProbeImportRecord,
) -> ProbeImportReadback {
    let path = root.path().join(format!("import-probe-{label}.sqlite"));
    init_probe_database(&path);
    ProbeImportRecord::commit_import_to_path(&path, record).expect("commit imported probe row");
    ProbeImportRecord::read_imported_from_path(
        &path,
        &record.transfer_id,
        &record.activation_operation_id,
    )
    .expect("read imported probe row")
}

#[test]
fn committed_pause_probe_readback_is_complete_and_digest_bound() {
    let root = TempRoot::new("pause-probe-readback");
    std::fs::create_dir_all(root.path()).expect("probe root");
    let path = root.path().join("pause-probe.sqlite");
    let connection = Connection::open(&path).expect("probe database");
    connection
        .execute_batch(
            "CREATE TABLE probe_control (
                id INTEGER PRIMARY KEY CHECK(id=0),
                status TEXT NOT NULL,
                run_epoch TEXT NOT NULL,
                head_seq TEXT NOT NULL,
                operation_id TEXT NOT NULL,
                transfer_id TEXT NOT NULL,
                target_instance_id TEXT NOT NULL,
                semantic_state_hash TEXT NOT NULL,
                history_hash TEXT NOT NULL,
                bundle_digest TEXT NOT NULL
            );
            INSERT INTO probe_control(
                id,status,run_epoch,head_seq,operation_id,transfer_id,
                target_instance_id,semantic_state_hash,history_hash,bundle_digest
            ) VALUES (
                0,'PAUSED','2','42','pause-probe-readback','transfer-probe-readback',
                'device-target-probe-readback',
                'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
                'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
                'sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc'
            );",
        )
        .expect("probe schema");
    drop(connection);

    let binding = TransferBinding::new(
        "transfer-probe-readback",
        "device-source-probe-readback",
        "device-target-probe-readback",
        "branch-probe-readback",
        "offer-probe-readback",
        1,
        1,
    )
    .expect("binding")
    .with_sealed_evidence(
        42,
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    )
    .expect("sealed binding");
    let probe = SourcePauseProbe::read_paused_from_path(
        &path,
        &binding.transfer_id,
        &binding.destination_instance_id,
        "pause-probe-readback",
    )
    .expect("complete pause probe readback");
    let receipt = SourceSealReceipt::from_pause_probe(&probe, &binding, "source-sealing-readback")
        .expect("receipt from exact probe row");
    assert_eq!(receipt.pause_probe_operation_id, "pause-probe-readback");
    assert_eq!(receipt.run_epoch, 2);
    assert_eq!(receipt.sealed_head, 42);
    assert_eq!(
        receipt.semantic_state_hash,
        binding.semantic_state_hash.clone().unwrap()
    );
    assert_eq!(receipt.history_hash, binding.history_hash.clone().unwrap());
    assert_eq!(
        receipt.bundle_digest,
        binding.bundle_digest.clone().unwrap()
    );

    let connection = Connection::open(&path).expect("probe database");
    connection
        .execute(
            "UPDATE probe_control SET transfer_id=?1 WHERE id=0",
            params!["transfer-other"],
        )
        .expect("tamper transfer identity");
    drop(connection);
    assert_eq!(
        SourcePauseProbe::read_paused_from_path(
            &path,
            &binding.transfer_id,
            &binding.destination_instance_id,
            "pause-probe-readback",
        )
        .expect_err("tampered transfer identity must fail closed")
        .code(),
        "TRANSFER_MISMATCH"
    );
}

#[test]
fn initializes_exact_per_key_schema_and_binding() {
    let root = TempRoot::new("schema");
    let (registry, authority_key) = registry(&root, "schema");

    assert_eq!(registry.protocol_version(), AUTHORITY_REGISTRY_VERSION);
    assert_eq!(
        registry.path().file_name().and_then(|name| name.to_str()),
        Some(format!("{}.sqlite", registry.key_digest()).as_str())
    );
    let control = registry.read_control().expect("control");
    assert_eq!(control.state, AuthorityState::Active);
    assert_eq!(control.destination_state, DestinationState::Empty);
    assert_eq!(control.writer_generation, 1);
    assert_eq!(control.revision, 0);

    let connection = Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("registry sqlite");
    let mut tables = connection
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .expect("table list");
    let names: Vec<String> = tables
        .query_map([], |row| row.get(0))
        .expect("table rows")
        .collect::<std::result::Result<_, _>>()
        .expect("table names");
    assert_eq!(
        names,
        vec![
            "registry_meta".to_owned(),
            "transfer_operations".to_owned(),
            "writer_control".to_owned(),
        ]
    );

    let version: String = connection
        .query_row("SELECT version FROM registry_meta WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("version");
    assert_eq!(version, AUTHORITY_REGISTRY_VERSION);
    let stored_digest: String = connection
        .query_row(
            "SELECT key_digest FROM registry_meta WHERE id=0",
            [],
            |row| row.get(0),
        )
        .expect("key digest");
    assert_eq!(stored_digest, authority_key.key_digest());
    let stored_key_json: String = connection
        .query_row("SELECT key_json FROM registry_meta WHERE id=0", [], |row| {
            row.get(0)
        })
        .expect("key json");
    assert_eq!(
        stored_key_json,
        String::from_utf8(authority_key.canonical_json().expect("key json bytes"))
            .expect("utf8 key json")
    );

    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(journal_mode.to_ascii_lowercase(), "delete");
    let synchronous: i64 = connection
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .expect("synchronous");
    assert_eq!(synchronous, 2);
}

#[test]
fn open_existing_missing_is_read_only_and_does_not_create_anything() {
    let root = TempRoot::new("missing");
    let authority_key = key("missing");

    let error = AuthorityRegistry::open_existing(root.path(), authority_key)
        .expect_err("missing registry must fail closed");
    assert_eq!(error.code(), "AUTHORITY_MISSING");
    assert!(!root.path().exists());
}

#[test]
fn missing_required_registry_row_returns_authority_missing() {
    let root = TempRoot::new("missing-row");
    let (registry, authority_key) = registry(&root, "missing-row");
    let connection = Connection::open(registry.path()).expect("registry");
    connection
        .execute("DELETE FROM writer_control WHERE id=0", [])
        .expect("remove writer row");
    drop(connection);

    let error = AuthorityRegistry::open_existing(root.path(), authority_key)
        .expect_err("missing writer row must fail as missing authority");
    assert_eq!(error.code(), "AUTHORITY_MISSING");
}

#[test]
fn initialization_refuses_to_overwrite_an_existing_key_file() {
    let root = TempRoot::new("duplicate");
    let authority_key = key("duplicate");
    AuthorityRegistry::initialize_new_world(
        root.path(),
        authority_key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("first initialization");

    let error = AuthorityRegistry::initialize_new_world(
        root.path(),
        authority_key,
        AuthorityBootstrap::default(),
    )
    .expect_err("duplicate initialization must fail");
    assert_eq!(error.code(), "ALREADY_EXISTS");
}

#[test]
fn unknown_version_rejects_before_any_state_write() {
    let root = TempRoot::new("version");
    let (registry, authority_key) = registry(&root, "version");
    let connection = Connection::open(registry.path()).expect("registry");
    connection
        .execute(
            "UPDATE registry_meta SET version=?1 WHERE id=0",
            ["r1.authority-registry/future"],
        )
        .expect("tamper version");
    drop(connection);

    let error = AuthorityRegistry::open_existing(root.path(), authority_key)
        .expect_err("unknown version must fail closed");
    assert_eq!(error.code(), "UNSUPPORTED_VERSION");
}

#[test]
fn corrupt_and_truncated_registry_fail_closed() {
    let root = TempRoot::new("corrupt");
    let (registry, authority_key) = registry(&root, "corrupt");
    std::fs::write(registry.path(), b"not a sqlite database").expect("truncate fixture");

    let error = AuthorityRegistry::open_existing(root.path(), authority_key)
        .expect_err("truncated registry must fail closed");
    assert_eq!(error.code(), "CORRUPT_STATE");
}

#[test]
fn stored_key_mismatch_fails_closed() {
    let root = TempRoot::new("key-mismatch");
    let (registry, authority_key) = registry(&root, "key-mismatch");
    let connection = Connection::open(registry.path()).expect("registry");
    connection
        .execute(
            "UPDATE registry_meta SET key_json=?1 WHERE id=0",
            [r#"{"branch_id":"wrong","device_instance_id":"wrong","world_id":"wrong"}"#],
        )
        .expect("tamper key");
    drop(connection);

    let error = AuthorityRegistry::open_existing(root.path(), authority_key)
        .expect_err("stored key mismatch must fail closed");
    assert_eq!(error.code(), "CORRUPT_STATE");
}

#[test]
fn legal_pre_activation_transitions_are_durable_and_legacy_activation_is_blocked() {
    let root = TempRoot::new("transitions");
    let source_key = AuthorityKey::new("device-source", "world-transitions", "branch-transitions")
        .expect("source key");
    let destination_key =
        AuthorityKey::new("device-target", "world-transitions", "branch-transitions")
            .expect("destination key");
    let source = AuthorityRegistry::initialize_new_world(
        root.path(),
        source_key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let destination = AuthorityRegistry::initialize_destination(
        root.path(),
        destination_key.clone(),
        DestinationBootstrap::default(),
    )
    .expect("destination registry");
    let offer = DestinationOffer::new(
        "transfer-transitions",
        "device-source",
        "device-target",
        "offer-nonce",
        "branch-transitions",
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("destination offer");
    let offered = destination
        .create_destination_offer(
            &TransitionRequest::new("destination-offered", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("persist destination offer");
    let source_binding = TransferBinding::new(
        "transfer-transitions",
        "device-source",
        "device-target",
        "branch-transitions",
        "offer-nonce",
        1,
        1,
    )
    .expect("source binding");

    let sealing = source
        .transition_source_with_offer(
            &request_with_binding(
                &source,
                "source-sealing",
                source_binding.clone(),
                json!({"phase":"sealing"}),
            )
            .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
            .expect("offer evidence"),
        )
        .expect("ACTIVE to SEALING");
    assert_eq!(sealing.phase, TransferPhase::SourceSealing);

    assert_eq!(offered.phase, TransferPhase::DestinationOffered);

    let (semantic, history, bundle) = evidence_hashes();
    let seal =
        source_seal_from_persisted_pause(&root, "transitions", &source_binding, "source-sealing");
    let sealed = source
        .transition_source_sealed(
            &request_with_binding(
                &source,
                "source-sealed",
                source_binding.clone(),
                json!({"head":"42"}),
            )
            .with_evidence(TransferEvidence::SourceSeal(seal))
            .expect("seal evidence"),
        )
        .expect("source sealed");
    assert_eq!(sealed.phase, TransferPhase::SourceSealed);
    let grant = source
        .issue_transfer_grant("source-sealed", offer.clone())
        .expect("transfer grant");
    let staged = destination
        .stage_destination(
            &request_with_binding(
                &destination,
                "destination-staged",
                source_binding.clone(),
                json!({"bundle":"sealed"}),
            )
            .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
            .expect("grant evidence"),
        )
        .expect("destination staged");
    assert_eq!(staged.phase, TransferPhase::DestinationStaged);
    let source_before_blocked = source.read_control().expect("source before blocked calls");
    let destination_before_blocked = destination
        .read_control()
        .expect("destination before blocked calls");
    let source_operations_before = operation_rows(&source);
    let destination_operations_before = operation_rows(&destination);
    let pending_request = request_with_binding(
        &destination,
        "activation-pending",
        source_binding.clone(),
        json!({"phase":"pending"}),
    )
    .with_evidence(TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: "probe-import-1".to_owned(),
    })
    .expect("pending evidence");
    assert_eq!(
        destination
            .record_activation_pending(&pending_request)
            .expect_err("legacy activation pending must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        destination
            .read_control()
            .expect("destination remains staged"),
        destination_before_blocked
    );
    assert_eq!(operation_rows(&destination), destination_operations_before);
    let probe_record = ProbeImportRecord::new(
        "transfer-transitions",
        "activation-pending",
        "device-target",
        ProbeStatus::Imported,
        "probe-import-1",
        semantic,
        history,
        bundle,
    )
    .expect("probe");
    let probe = imported_readback(&root, "transitions", &probe_record);
    let activation = ActivationReceipt::from_probe_import(&probe, &grant).expect("activation");
    let final_request = request_with_binding(
        &destination,
        "activation-pending",
        source_binding.clone(),
        json!({"phase":"active"}),
    )
    .with_evidence(TransferEvidence::Activation(activation.clone()))
    .expect("activation evidence");
    assert_eq!(
        destination
            .transition_destination_from_probe(
                &final_request,
                DestinationState::ActivePaused,
                Some(activation.clone()),
                Some(probe),
            )
            .expect_err("legacy probe finalization must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    let release_request = request_with_binding(
        &source,
        "source-released",
        source_binding,
        json!({"receipt":"activation"}),
    )
    .with_evidence(TransferEvidence::Release(activation))
    .expect("release evidence");
    assert_eq!(
        source
            .release_source(
                &release_request,
                match release_request.evidence.as_ref() {
                    Some(TransferEvidence::Release(receipt)) => receipt.clone(),
                    _ => unreachable!(),
                },
            )
            .expect_err("unverified source release must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        source.read_control().expect("source remains sealed"),
        source_before_blocked
    );
    assert_eq!(operation_rows(&source), source_operations_before);
    assert_eq!(
        destination
            .read_control()
            .expect("final destination control"),
        destination_before_blocked
    );
    assert_eq!(operation_rows(&destination), destination_operations_before);
    assert_eq!(
        source.read_control().expect("source state").state,
        AuthorityState::Sealed
    );
    assert_eq!(
        destination.read_control().expect("destination state").state,
        AuthorityState::Inactive
    );
    assert_eq!(
        destination
            .read_control()
            .expect("destination state")
            .destination_state,
        DestinationState::Staged
    );
    assert_eq!(
        AuthorityRegistry::open_existing(root.path(), source_key)
            .expect("reopen source")
            .read_control()
            .expect("reopened source control")
            .state,
        AuthorityState::Sealed
    );
    let reopened_destination =
        AuthorityRegistry::open_existing(root.path(), destination_key).expect("reopen destination");
    assert_eq!(
        reopened_destination
            .read_control()
            .expect("reopened destination control")
            .destination_state,
        DestinationState::Staged
    );
    assert_eq!(
        operation_rows(&reopened_destination),
        destination_operations_before
    );
}

#[test]
fn illegal_transitions_fail_closed_without_advancing_revision() {
    let root = TempRoot::new("illegal");
    let (registry, _) = registry(&root, "illegal");
    let before = registry.read_control().expect("before");

    let error = registry
        .transition_source(
            &request(&registry, "skip-sealed", json!({})),
            AuthorityState::Sealed,
        )
        .expect_err("ACTIVE to SEALED must fail");
    assert_eq!(error.code(), "REGISTRY_STATE");
    assert_eq!(
        registry.read_control().expect("after").revision,
        before.revision
    );

    let error = registry
        .transition_destination(
            &request(&registry, "skip-active", json!({})),
            DestinationState::ActivePaused,
            None,
        )
        .expect_err("EMPTY to ACTIVE_PAUSED must fail");
    assert_eq!(error.code(), "REGISTRY_STATE");
    assert_eq!(
        registry.read_control().expect("after").revision,
        before.revision
    );
}

#[test]
fn identical_operation_replays_and_changed_input_is_rejected() {
    let root = TempRoot::new("idempotency");
    let (registry, binding, offer) = source_with_persisted_offer(&root, "idempotency");
    let first_request = request_with_binding(
        &registry,
        "same-operation",
        binding.clone(),
        json!({"phase":"sealing","value":1}),
    )
    .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
    .expect("offer evidence");
    let first = registry
        .transition_source(&first_request, AuthorityState::Sealing)
        .expect("first transition");
    let replay = registry
        .transition_source(&first_request, AuthorityState::Sealing)
        .expect("idempotent transition");
    assert_eq!(first, replay);
    assert_eq!(registry.read_control().expect("control").revision, 1);

    let changed = request_with_binding(
        &registry,
        "same-operation",
        binding,
        json!({"phase":"sealing","value":2}),
    )
    .with_evidence(TransferEvidence::DestinationOffer(offer))
    .expect("offer evidence");
    let error = registry
        .transition_source(&changed, AuthorityState::Sealing)
        .expect_err("changed operation input must fail");
    assert_eq!(error.code(), "IDEMPOTENCY_MISMATCH");
    assert_eq!(registry.read_control().expect("control").revision, 1);
}

#[test]
fn stale_generation_and_revision_are_rejected() {
    let root = TempRoot::new("stale");
    let (registry, binding, offer) = source_with_persisted_offer(&root, "stale");
    let stale_generation =
        TransitionRequest::new_with_binding("stale-generation", 2, 0, binding.clone(), json!({}))
            .expect("request")
            .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
            .expect("offer evidence");
    let error = registry
        .transition_source(&stale_generation, AuthorityState::Sealing)
        .expect_err("stale generation");
    assert_eq!(error.code(), "STALE_EPOCH");

    let stale_revision =
        TransitionRequest::new_with_binding("stale-revision", 1, 9, binding, json!({}))
            .expect("request")
            .with_evidence(TransferEvidence::DestinationOffer(offer))
            .expect("offer evidence");
    let error = registry
        .transition_source(&stale_revision, AuthorityState::Sealing)
        .expect_err("stale revision");
    assert_eq!(error.code(), "STALE_REVISION");
}

#[test]
fn uncertain_state_never_authorizes_normal_fence_or_transition() {
    let root = TempRoot::new("uncertain");
    let (registry, _) = registry(&root, "uncertain");
    registry
        .mark_transfer_uncertain(&request(
            &registry,
            "uncertain-1",
            json!({"reason":"contradictory evidence"}),
        ))
        .expect("mark uncertain");
    assert_eq!(
        registry.read_control().expect("control").state,
        AuthorityState::TransferUncertain
    );

    let error = registry
        .transition_source(
            &request(&registry, "after-uncertain", json!({})),
            AuthorityState::Sealing,
        )
        .expect_err("uncertain transition");
    assert_eq!(error.code(), "TRANSFER_UNCERTAIN");

    let error = registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect_err("uncertain fence");
    assert_eq!(error.code(), "TRANSFER_UNCERTAIN");
}

#[test]
fn missing_registry_cannot_adopt_a_copied_world_fixture() {
    let source_root = TempRoot::new("source");
    let target_root = TempRoot::new("copied-world");
    let (source, authority_key) = registry(&source_root, "copied-world");
    assert!(source.path().is_file());

    let error = AuthorityRegistry::open_existing(target_root.path(), authority_key)
        .expect_err("copied world without registry must not adopt");
    assert_eq!(error.code(), "AUTHORITY_MISSING");
}

#[test]
fn fence_authorizes_only_matching_generation_and_purpose() {
    let root = TempRoot::new("fence");
    let (registry, _) = registry(&root, "fence");
    let fence = registry
        .acquire_fence(FencePurpose::OrdinaryCommit)
        .expect("ordinary fence");
    let token = fence
        .authorize(1, FencePurpose::OrdinaryCommit)
        .expect("matching token");
    let _ = token;

    let error = fence
        .authorize(2, FencePurpose::OrdinaryCommit)
        .expect_err("stale generation");
    assert_eq!(error.code(), "STALE_EPOCH");

    let error = fence
        .authorize(1, FencePurpose::SealPause)
        .expect_err("wrong purpose");
    assert_eq!(error.code(), "REGISTRY_STATE");

    fence.release().expect("release fence");
}

fn staged_destination(
    root: &TempRoot,
    suffix: &str,
) -> (AuthorityRegistry, TransferBinding, TransferGrant) {
    let registry = destination_registry(root, suffix);
    let source_id = format!("source-world-{suffix}");
    let source = AuthorityRegistry::initialize_new_world(
        root.path(),
        AuthorityKey::new(
            source_id.clone(),
            format!("world-{suffix}"),
            format!("branch-{suffix}"),
        )
        .expect("source key"),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let offer = DestinationOffer::new(
        format!("transfer-world-{suffix}"),
        source_id.clone(),
        registry.key().device_instance_id(),
        "offer-nonce",
        registry.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offered", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("destination offered");
    let binding = TransferBinding::new(
        offer.transfer_id.clone(),
        offer.source_instance_id.clone(),
        offer.destination_instance_id.clone(),
        offer.branch_id.clone(),
        offer.offer_nonce.clone(),
        1,
        1,
    )
    .expect("binding");
    source
        .transition_source_with_offer(
            &request_with_binding(&source, "source-sealing", binding.clone(), json!({}))
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
        )
        .expect("source sealing");
    let seal = source_seal_from_persisted_pause(root, suffix, &binding, "source-sealing");
    source
        .transition_source_sealed(
            &request_with_binding(&source, "source-sealed", binding.clone(), json!({}))
                .with_evidence(TransferEvidence::SourceSeal(seal))
                .expect("seal evidence"),
        )
        .expect("source sealed");
    let grant = source
        .issue_transfer_grant("source-sealed", offer)
        .expect("grant");
    registry
        .stage_destination(
            &request_with_binding(&registry, "destination-staged", binding.clone(), json!({}))
                .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
                .expect("grant evidence"),
        )
        .expect("destination staged");
    (registry, binding, grant)
}

#[test]
fn destination_states_are_inactive_and_cannot_acquire_ordinary_fence() {
    let root = TempRoot::new("destination-gates");
    let registry = destination_registry(&root, "destination-gates");
    assert_eq!(
        registry.read_control().expect("empty control").state,
        AuthorityState::Inactive
    );
    assert_eq!(
        registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .expect_err("EMPTY destination ordinary fence")
            .code(),
        "REGISTRY_STATE"
    );

    let source_id = "source-world-destination-gates";
    let _source = AuthorityRegistry::initialize_new_world(
        root.path(),
        AuthorityKey::new(
            source_id,
            "world-destination-gates",
            "branch-destination-gates",
        )
        .expect("source key"),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let offer = DestinationOffer::new(
        "transfer-world-destination-gates",
        source_id,
        registry.key().device_instance_id(),
        "offer-nonce",
        registry.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    registry
        .create_destination_offer(
            &TransitionRequest::new("destination-offered", 1, 0, json!({}))
                .expect("offer request")
                .with_evidence(TransferEvidence::DestinationOffer(offer))
                .expect("offer evidence"),
        )
        .expect("destination offered");
    assert_eq!(
        registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .expect_err("OFFERED destination ordinary fence")
            .code(),
        "REGISTRY_STATE"
    );
    let (staged_registry, _, _) = staged_destination(&root, "destination-gates-staged");
    assert_eq!(
        staged_registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .expect_err("STAGED destination ordinary fence")
            .code(),
        "REGISTRY_STATE"
    );
    assert_eq!(
        registry
            .acquire_fence(FencePurpose::Activation)
            .expect_err("activation without operation id")
            .code(),
        "REGISTRY_STATE"
    );
}

#[test]
fn legacy_activation_entrypoints_do_not_promote_owner() {
    let root = TempRoot::new("activation-gate");
    let (registry, binding, grant) = staged_destination(&root, "activation-gate");
    let control_before = registry.read_control().expect("staged control");
    let operations_before = operation_rows(&registry);
    let pending_request = request_with_binding(
        &registry,
        "activation-op",
        binding.clone(),
        json!({"phase":"activation-pending"}),
    )
    .with_evidence(TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: "probe-import-1".to_owned(),
    })
    .expect("pending evidence");
    assert_eq!(
        registry
            .record_activation_pending(&pending_request)
            .expect_err("legacy activation pending must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );

    assert_eq!(
        registry
            .acquire_activation_fence("wrong-operation")
            .expect_err("blocked activation cannot acquire a fence")
            .code(),
        "REGISTRY_STATE"
    );
    assert_eq!(
        registry
            .acquire_activation_fence("activation-op")
            .expect_err("no pending operation means no activation fence")
            .code(),
        "REGISTRY_STATE"
    );

    let (semantic, history, bundle) = evidence_hashes();
    let probe_record = ProbeImportRecord::new(
        grant.binding.transfer_id.clone(),
        "activation-op",
        registry.key().device_instance_id(),
        ProbeStatus::Imported,
        "probe-import-1",
        semantic,
        history,
        bundle,
    )
    .expect("probe import");
    let probe = imported_readback(&root, "activation-gate", &probe_record);
    let receipt = ActivationReceipt::from_probe_import(&probe, &grant).expect("receipt");
    let final_request = request_with_binding(
        &registry,
        "activation-op",
        binding,
        json!({"phase":"activation-final"}),
    )
    .with_evidence(TransferEvidence::Activation(receipt.clone()))
    .expect("activation evidence");
    assert_eq!(
        registry
            .transition_destination(&final_request, DestinationState::ActivePaused, None)
            .expect_err("missing import receipt")
            .code(),
        "REGISTRY_STATE"
    );
    assert_eq!(
        registry
            .transition_destination_from_probe(
                &final_request,
                DestinationState::ActivePaused,
                Some(receipt.clone()),
                Some(probe.clone()),
            )
            .expect_err("legacy probe finalization must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("control unchanged"),
        control_before
    );
    assert_eq!(operation_rows(&registry), operations_before);
    assert_eq!(
        registry.read_control().expect("destination control").state,
        AuthorityState::Inactive
    );
    assert_eq!(
        registry.read_control().expect("after replay").revision,
        control_before.revision
    );
    assert_eq!(
        registry
            .read_control()
            .expect("destination control")
            .destination_state,
        DestinationState::Staged
    );
}

#[test]
fn legacy_activation_pending_replay_is_blocked_without_mutation() {
    let root = TempRoot::new("duplicate-pending");
    let (registry, binding, grant) = staged_destination(&root, "duplicate-pending");
    let control_before = registry.read_control().expect("staged control");
    let operations_before = operation_rows(&registry);
    let first_request = request_with_binding(
        &registry,
        "activation-one",
        binding.clone(),
        json!({"phase":"pending"}),
    )
    .with_evidence(TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: "probe-import-one".to_owned(),
    })
    .expect("pending evidence");
    assert_eq!(
        registry
            .record_activation_pending(&first_request,)
            .expect_err("first legacy activation pending must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("control unchanged"),
        control_before
    );
    assert_eq!(operation_rows(&registry), operations_before);

    let mut changed_request = request_with_binding(
        &registry,
        "activation-one",
        binding,
        json!({"phase":"changed"}),
    );
    changed_request.evidence = first_request.evidence.clone();
    assert_eq!(
        registry
            .record_activation_pending(&changed_request,)
            .expect_err("replayed legacy activation pending must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("control unchanged"),
        control_before
    );
    assert_eq!(operation_rows(&registry), operations_before);
}

#[test]
fn source_phases_keep_one_transfer_binding_and_deny_ordinary_writes() {
    let root = TempRoot::new("source-binding");
    let (registry, binding, offer) = source_with_persisted_offer(&root, "source-binding");
    registry
        .transition_source_with_offer(
            &request_with_binding(
                &registry,
                "source-sealing",
                binding.clone(),
                json!({"phase":"sealing"}),
            )
            .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
            .expect("offer evidence"),
        )
        .expect("source sealing");
    assert_eq!(
        registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .expect_err("SEALING ordinary fence")
            .code(),
        "REGISTRY_STATE"
    );
    let drifted = TransferBinding::new(
        "transfer-other",
        registry.key().device_instance_id(),
        "different-destination",
        registry.key().branch_id(),
        "offer-nonce",
        1,
        1,
    )
    .expect("drifted binding");
    assert_eq!(
        registry
            .transition_source_with_offer(
                &request_with_binding(
                    &registry,
                    "source-sealed-drifted",
                    drifted,
                    json!({"phase":"sealed"}),
                )
                .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
                .expect("offer evidence"),
            )
            .expect_err("different transfer binding")
            .code(),
        "TRANSFER_MISMATCH"
    );
    let seal = source_seal_from_persisted_pause(&root, "sealed-fence", &binding, "source-sealing");
    registry
        .transition_source_sealed(
            &request_with_binding(
                &registry,
                "source-sealed",
                binding.clone(),
                json!({"phase":"sealed"}),
            )
            .with_evidence(TransferEvidence::SourceSeal(seal))
            .expect("seal evidence"),
        )
        .expect("source sealed");
    assert_eq!(
        registry
            .acquire_fence(FencePurpose::OrdinaryCommit)
            .expect_err("SEALED ordinary fence")
            .code(),
        "REGISTRY_STATE"
    );
    registry
        .transition_source(
            &request_with_binding(
                &registry,
                "source-released",
                binding,
                json!({"phase":"released"}),
            ),
            AuthorityState::Released,
        )
        .expect_err("generic source release must be rejected");
    assert_eq!(
        registry.read_control().expect("sealed control").state,
        AuthorityState::Sealed
    );
}

#[test]
fn destination_phases_reject_transfer_identity_drift() {
    let root = TempRoot::new("destination-binding-drift");
    let (registry, binding, grant) = staged_destination(&root, "destination-binding-drift");

    for (label, drifted) in [
        (
            "transfer",
            TransferBinding::new(
                "different-transfer",
                binding.source_instance_id.clone(),
                binding.destination_instance_id.clone(),
                binding.branch_id.clone(),
                binding.offer_nonce.clone(),
                binding.source_generation,
                binding.target_generation,
            )
            .expect("transfer drift"),
        ),
        (
            "peer",
            TransferBinding::new(
                binding.transfer_id.clone(),
                "different-source",
                binding.destination_instance_id.clone(),
                binding.branch_id.clone(),
                binding.offer_nonce.clone(),
                binding.source_generation,
                binding.target_generation,
            )
            .expect("peer drift"),
        ),
        (
            "nonce",
            TransferBinding::new(
                binding.transfer_id.clone(),
                binding.source_instance_id.clone(),
                binding.destination_instance_id.clone(),
                binding.branch_id.clone(),
                "different-nonce",
                binding.source_generation,
                binding.target_generation,
            )
            .expect("nonce drift"),
        ),
    ] {
        let error = registry
            .stage_destination(
                &request_with_binding(
                    &registry,
                    &format!("destination-staged-{label}"),
                    drifted,
                    json!({"phase":"staged"}),
                )
                .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
                .expect("grant evidence"),
            )
            .expect_err("destination binding drift must fail");
        assert_eq!(error.code(), "TRANSFER_MISMATCH", "drift={label}");
        assert_eq!(registry.read_control().expect("control").revision, 2);
    }
}

#[test]
fn legacy_activation_pending_rejects_all_grant_variants_without_mutation() {
    let root = TempRoot::new("activation-grant-continuity");
    let (registry, binding, grant) = staged_destination(&root, "activation-grant-continuity");
    let control_before = registry.read_control().expect("staged control");
    let operations_before = operation_rows(&registry);
    let mut changed_source_seal_operation = grant.clone();
    changed_source_seal_operation.source_seal_operation_id = "different-source-seal".to_owned();
    let mut changed_probe_operation = grant.clone();
    changed_probe_operation
        .source_seal_receipt
        .pause_probe_operation_id = "different-pause-probe".to_owned();
    let mut changed_epoch = grant.clone();
    changed_epoch.source_seal_receipt.run_epoch = 3;
    let mut changed_digest = grant.clone();
    changed_digest.source_seal_receipt.history_hash =
        "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".to_owned();
    for (label, changed_grant) in [
        ("source-seal-operation", changed_source_seal_operation),
        ("pause-probe-operation", changed_probe_operation),
        ("run-epoch", changed_epoch),
        ("receipt-digest", changed_digest),
    ] {
        let request = request_with_binding(
            &registry,
            &format!("target-pending-{label}"),
            binding.clone(),
            json!({}),
        )
        .with_evidence(TransferEvidence::ActivationPending {
            grant: changed_grant,
            expected_probe_operation_id: format!("probe-{label}"),
        })
        .expect("pending evidence");
        assert_eq!(
            registry
                .record_activation_pending(&request)
                .expect_err("legacy pending must be blocked before grant validation")
                .code(),
            "AUTHORITY_OPERATION_UNSUPPORTED",
            "grant drift={label}"
        );
        assert_eq!(
            registry.read_control().expect("control unchanged"),
            control_before
        );
        assert_eq!(operation_rows(&registry), operations_before);
    }

    let mut changed_status = grant.clone();
    changed_status.source_seal_receipt.status = ProbeStatus::Imported;
    let mut malformed_request =
        request_with_binding(&registry, "target-pending-status", binding, json!({}));
    malformed_request.evidence = Some(TransferEvidence::ActivationPending {
        grant: changed_status,
        expected_probe_operation_id: "probe-status".to_owned(),
    });
    assert_eq!(
        registry
            .record_activation_pending(&malformed_request)
            .expect_err("legacy pending must reject malformed grant without validation")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("control unchanged"),
        control_before
    );
    assert_eq!(operation_rows(&registry), operations_before);
}

#[test]
fn activation_without_pending_or_matching_receipt_fails_closed() {
    let root = TempRoot::new("activation-receipt");
    let (registry, binding, grant) = staged_destination(&root, "activation-receipt");
    let request = request_with_binding(
        &registry,
        "activation-op",
        binding,
        json!({"phase":"activation"}),
    )
    .with_evidence(TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: "probe-import-1".to_owned(),
    })
    .expect("pending evidence");
    let (semantic, history, bundle) = evidence_hashes();
    let probe_record = ProbeImportRecord::new(
        grant.binding.transfer_id.clone(),
        "activation-op",
        registry.key().device_instance_id(),
        ProbeStatus::Imported,
        "probe-import-1",
        semantic,
        history,
        bundle,
    )
    .expect("probe");
    let probe = imported_readback(&root, "activation-receipt", &probe_record);
    let receipt = ActivationReceipt::from_probe_import(&probe, &grant).expect("receipt");
    assert_eq!(
        registry
            .transition_destination(&request, DestinationState::ActivePaused, Some(receipt))
            .expect_err("activation without pending")
            .code(),
        "REGISTRY_STATE"
    );
}

#[test]
fn stored_operation_payload_digest_and_revision_tampering_fail_on_reopen() {
    for (label, statement, value) in [
        (
            "payload",
            "UPDATE transfer_operations SET details_json=?1",
            r#"{"tampered":true}"#,
        ),
        (
            "digest",
            "UPDATE transfer_operations SET request_digest=?1",
            "sha256:tampered",
        ),
        (
            "revision",
            "UPDATE transfer_operations SET revision=?1",
            "0",
        ),
    ] {
        let root = TempRoot::new(&format!("operation-tamper-{label}"));
        let suffix = format!("operation-tamper-{label}");
        let (registry, binding, offer) = source_with_persisted_offer(&root, &suffix);
        registry
            .transition_source_with_offer(
                &request_with_binding(&registry, "source-sealing", binding, json!({}))
                    .with_evidence(TransferEvidence::DestinationOffer(offer))
                    .expect("offer evidence"),
            )
            .expect("seed operation");
        let connection = Connection::open(registry.path()).expect("registry");
        connection
            .execute(statement, [value])
            .expect("tamper operation");
        drop(connection);
        let error = AuthorityRegistry::open_existing(root.path(), registry.key().clone())
            .expect_err("operation tampering must fail closed");
        assert_eq!(error.code(), "CORRUPT_STATE", "tamper kind={label}");
    }
}

#[test]
fn same_operation_replay_is_idempotent_after_reopen() {
    let root = TempRoot::new("reopen-replay");
    let (registry, binding, offer) = source_with_persisted_offer(&root, "reopen-replay");
    let request = request_with_binding(&registry, "source-sealing", binding, json!({}))
        .with_evidence(TransferEvidence::DestinationOffer(offer))
        .expect("offer evidence");
    let first = registry
        .transition_source(&request, AuthorityState::Sealing)
        .expect("first transition");
    let reopened = AuthorityRegistry::open_existing(root.path(), registry.key().clone())
        .expect("reopen registry");
    let replay = reopened
        .transition_source(&request, AuthorityState::Sealing)
        .expect("replay transition");
    assert_eq!(replay, first);
    assert_eq!(
        reopened.read_control().expect("reopened control").revision,
        1
    );
}

fn evidence_hashes() -> (&'static str, &'static str, &'static str) {
    (
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    )
}

#[test]
fn complete_typed_transfer_evidence_chain_requires_each_gate() {
    let root = TempRoot::new("typed-chain");
    let source_key = AuthorityKey::new("device-source", "world-typed-chain", "branch-typed-chain")
        .expect("source key");
    let target_key = AuthorityKey::new("device-target", "world-typed-chain", "branch-typed-chain")
        .expect("target key");
    let source = AuthorityRegistry::initialize_new_world(
        root.path(),
        source_key.clone(),
        AuthorityBootstrap::default(),
    )
    .expect("source registry");
    let target = AuthorityRegistry::initialize_destination(
        root.path(),
        target_key.clone(),
        DestinationBootstrap::default(),
    )
    .expect("target registry");
    let offer = DestinationOffer::new(
        "transfer-typed-chain",
        "device-source",
        "device-target",
        "offer-typed-chain",
        "branch-typed-chain",
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("destination offer");
    let offer_request = TransitionRequest::new("target-offer", 1, 0, json!({}))
        .expect("offer request")
        .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
        .expect("offer evidence");
    target
        .create_destination_offer(&offer_request)
        .expect("persist target offer first");

    let binding = TransferBinding::new(
        "transfer-typed-chain",
        "device-source",
        "device-target",
        "branch-typed-chain",
        "offer-typed-chain",
        1,
        1,
    )
    .expect("source binding");
    let sealing_request =
        TransitionRequest::new_with_binding("source-sealing", 1, 0, binding.clone(), json!({}))
            .expect("sealing request")
            .with_evidence(TransferEvidence::DestinationOffer(offer.clone()))
            .expect("sealing offer evidence");
    source
        .transition_source_with_offer(&sealing_request)
        .expect("source binds exact persisted offer");

    let (semantic, history, bundle) = evidence_hashes();
    let seal_receipt =
        source_seal_from_persisted_pause(&root, "typed-chain", &binding, "source-sealing");
    assert_eq!(
        source
            .transition_source(&sealing_request, AuthorityState::Sealed)
            .expect_err("generic sealed transition must be rejected")
            .code(),
        "REGISTRY_STATE"
    );
    let sealed_request =
        TransitionRequest::new_with_binding("source-sealed", 1, 1, binding.clone(), json!({}))
            .expect("sealed request")
            .with_evidence(TransferEvidence::SourceSeal(seal_receipt.clone()))
            .expect("seal evidence");
    source
        .transition_source_sealed(&sealed_request)
        .expect("source seal receipt required and accepted");

    let grant = source
        .issue_transfer_grant("source-sealed", offer.clone())
        .expect("structured transfer grant");
    let stage_request =
        TransitionRequest::new_with_binding("target-staged", 1, 1, binding.clone(), json!({}))
            .expect("stage request")
            .with_evidence(TransferEvidence::TransferGrant(grant.clone()))
            .expect("grant evidence");
    target
        .stage_destination(&stage_request)
        .expect("complete sealed grant required for staged");
    let source_before_blocked = source.read_control().expect("source before blocked calls");
    let target_before_blocked = target.read_control().expect("target before blocked calls");
    let source_operations_before = operation_rows(&source);
    let target_operations_before = operation_rows(&target);

    let pending_request =
        TransitionRequest::new_with_binding("target-activation", 1, 2, binding.clone(), json!({}))
            .expect("pending request")
            .with_evidence(TransferEvidence::ActivationPending {
                grant: grant.clone(),
                expected_probe_operation_id: "probe-import-typed-chain".to_owned(),
            })
            .expect("pending evidence");
    assert_eq!(
        target
            .record_activation_pending(&pending_request)
            .expect_err("legacy activation pending must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        target.read_control().expect("target remains staged"),
        target_before_blocked
    );
    assert_eq!(operation_rows(&target), target_operations_before);
    let probe_record = ProbeImportRecord::new(
        "transfer-typed-chain",
        "target-activation",
        "device-target",
        ProbeStatus::Imported,
        "probe-import-typed-chain",
        semantic,
        history,
        bundle,
    )
    .expect("imported probe record");
    let probe = imported_readback(&root, "typed-chain", &probe_record);
    let paused_probe = ProbeImportRecord::new(
        "transfer-typed-chain",
        "target-activation",
        "device-target",
        ProbeStatus::Paused,
        "probe-import-typed-chain",
        semantic,
        history,
        bundle,
    )
    .expect("paused probe record");
    let paused_path = root.path().join("paused-probe.sqlite");
    init_probe_database(&paused_path);
    assert_eq!(
        ProbeImportRecord::commit_import_to_path(&paused_path, &paused_probe)
            .expect_err("paused probe cannot commit as imported")
            .code(),
        "REGISTRY_STATE"
    );
    let wrong_operation_record = ProbeImportRecord::new(
        "transfer-typed-chain",
        "target-activation",
        "device-target",
        ProbeStatus::Imported,
        "probe-import-wrong",
        semantic,
        history,
        bundle,
    )
    .expect("wrong operation probe record");
    let wrong_operation_probe =
        imported_readback(&root, "typed-wrong-operation", &wrong_operation_record);
    let wrong_operation_receipt =
        ActivationReceipt::from_probe_import(&wrong_operation_probe, &grant)
            .expect("wrong operation receipt is still structurally typed");
    let wrong_operation_request =
        TransitionRequest::new_with_binding("target-activation", 1, 2, binding.clone(), json!({}))
            .expect("wrong operation request")
            .with_evidence(TransferEvidence::Activation(
                wrong_operation_receipt.clone(),
            ))
            .expect("wrong operation evidence");
    assert_eq!(
        target
            .transition_destination_from_probe(
                &wrong_operation_request,
                DestinationState::ActivePaused,
                Some(wrong_operation_receipt),
                Some(wrong_operation_probe),
            )
            .expect_err("legacy probe finalization must be blocked before row validation")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    let wrong_target_record = ProbeImportRecord::new(
        "transfer-typed-chain",
        "target-activation",
        "device-other-target",
        ProbeStatus::Imported,
        "probe-import-typed-chain",
        semantic,
        history,
        bundle,
    )
    .expect("wrong target probe record");
    let wrong_target_probe = imported_readback(&root, "typed-wrong-target", &wrong_target_record);
    assert_eq!(
        ActivationReceipt::from_probe_import(&wrong_target_probe, &grant)
            .expect_err("wrong target probe must fail closed")
            .code(),
        "TRANSFER_MISMATCH"
    );
    let wrong_digest_record = ProbeImportRecord::new(
        "transfer-typed-chain",
        "target-activation",
        "device-target",
        ProbeStatus::Imported,
        "probe-import-typed-chain",
        semantic,
        history,
        "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
    )
    .expect("wrong digest probe record");
    let wrong_digest_probe = imported_readback(&root, "typed-wrong-digest", &wrong_digest_record);
    assert_eq!(
        ActivationReceipt::from_probe_import(&wrong_digest_probe, &grant)
            .expect_err("wrong digest probe must fail closed")
            .code(),
        "TRANSFER_MISMATCH"
    );
    let activation = ActivationReceipt::from_probe_import(&probe, &grant)
        .expect("receipt must be constructed from committed probe row");
    let final_request =
        TransitionRequest::new_with_binding("target-activation", 1, 2, binding.clone(), json!({}))
            .expect("final request")
            .with_evidence(TransferEvidence::Activation(activation.clone()))
            .expect("activation evidence");
    assert_eq!(
        target
            .transition_destination_from_probe(
                &final_request,
                DestinationState::ActivePaused,
                Some(activation.clone()),
                Some(probe),
            )
            .expect_err("legacy probe finalization must be blocked before row validation")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        target.read_control().expect("target remains staged"),
        target_before_blocked
    );
    assert_eq!(operation_rows(&target), target_operations_before);

    let release_binding = binding.clone();
    let missing_release_request = TransitionRequest::new_with_binding(
        "source-release-missing",
        1,
        2,
        release_binding.clone(),
        json!({}),
    )
    .expect("missing receipt request");
    assert_eq!(
        source
            .release_source(&missing_release_request, activation.clone())
            .expect_err("legacy source release must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        source.read_control().expect("sealed control").state,
        AuthorityState::Sealed
    );

    let mut wrong_target = activation.clone();
    wrong_target.destination_instance_id = "device-other-target".to_owned();
    let mut wrong_transfer = activation.clone();
    wrong_transfer.transfer_id = "transfer-other".to_owned();
    let mut wrong_nonce = activation.clone();
    wrong_nonce.offer_nonce = "offer-other".to_owned();
    let mut wrong_source_generation = activation.clone();
    wrong_source_generation.source_generation = 2;
    let mut wrong_target_generation = activation.clone();
    wrong_target_generation.target_generation = 2;
    let mut wrong_head = activation.clone();
    wrong_head.sealed_head = 43;
    let mut wrong_digest = activation.clone();
    wrong_digest.bundle_digest =
        "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".to_owned();
    for (label, wrong_receipt) in [
        ("target", wrong_target),
        ("transfer", wrong_transfer),
        ("nonce", wrong_nonce),
        ("source-generation", wrong_source_generation),
        ("target-generation", wrong_target_generation),
        ("head", wrong_head),
        ("digest", wrong_digest),
    ] {
        let wrong_request = TransitionRequest::new_with_binding(
            format!("source-release-wrong-{label}"),
            1,
            2,
            release_binding.clone(),
            json!({}),
        )
        .expect("wrong receipt request")
        .with_evidence(TransferEvidence::Release(wrong_receipt.clone()))
        .expect("wrong receipt evidence");
        assert_eq!(
            source
                .release_source(&wrong_request, wrong_receipt)
                .expect_err("legacy source release must be blocked for every receipt")
                .code(),
            "AUTHORITY_OPERATION_UNSUPPORTED",
            "mismatch={label}"
        );
    }

    let release_request = TransitionRequest::new_with_binding(
        "source-released",
        1,
        2,
        release_binding.clone(),
        json!({}),
    )
    .expect("release request")
    .with_evidence(TransferEvidence::Release(activation.clone()))
    .expect("release evidence");
    assert_eq!(
        source
            .release_source(&release_request, activation.clone())
            .expect_err("legacy source release must remain blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        source
            .release_source(&release_request, activation.clone())
            .expect_err("legacy source release replay must remain blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        source.read_control().expect("source control").state,
        AuthorityState::Sealed
    );
    let mut changed_receipt = activation;
    changed_receipt.imported_probe_operation_id = "probe-import-changed".to_owned();
    let changed_request =
        TransitionRequest::new_with_binding("source-released", 1, 2, release_binding, json!({}))
            .expect("changed release request")
            .with_evidence(TransferEvidence::Release(changed_receipt.clone()))
            .expect("changed release evidence");
    assert_eq!(
        source
            .release_source(&changed_request, changed_receipt)
            .expect_err("legacy source release must reject changed receipts")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        source.read_control().expect("source remains sealed"),
        source_before_blocked
    );
    assert_eq!(operation_rows(&source), source_operations_before);
    assert_eq!(
        target.read_control().expect("target remains staged"),
        target_before_blocked
    );
    assert_eq!(operation_rows(&target), target_operations_before);
    let reopened_source =
        AuthorityRegistry::open_existing(root.path(), source_key).expect("reopen source");
    let reopened_target =
        AuthorityRegistry::open_existing(root.path(), target_key).expect("reopen target");
    assert_eq!(
        reopened_source
            .read_control()
            .expect("reopened source control")
            .state,
        AuthorityState::Sealed
    );
    assert_eq!(
        reopened_target
            .read_control()
            .expect("reopened target control")
            .destination_state,
        DestinationState::Staged
    );
    assert_eq!(operation_rows(&reopened_source), source_operations_before);
    assert_eq!(operation_rows(&reopened_target), target_operations_before);
}

#[test]
fn activation_requires_committed_probe_readback_and_rejects_bad_rows() {
    let root = TempRoot::new("activation-readback-gates");
    let (registry, binding, grant) = staged_destination(&root, "activation-readback-gates");
    let control_before = registry.read_control().expect("staged control");
    let operations_before = operation_rows(&registry);
    assert_eq!(
        registry
            .record_activation_pending(
                &request_with_binding(
                    &registry,
                    "target-pending",
                    binding.clone(),
                    json!({"phase":"pending"}),
                )
                .with_evidence(TransferEvidence::ActivationPending {
                    grant: grant.clone(),
                    expected_probe_operation_id: "probe-import-1".to_owned(),
                })
                .expect("pending evidence"),
            )
            .expect_err("legacy activation pending must be blocked")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("control unchanged"),
        control_before
    );
    assert_eq!(operation_rows(&registry), operations_before);
    let probe_record = ProbeImportRecord::new(
        grant.binding.transfer_id.clone(),
        "target-pending",
        registry.key().device_instance_id(),
        ProbeStatus::Imported,
        "probe-import-1",
        grant.binding.semantic_state_hash.clone().unwrap(),
        grant.binding.history_hash.clone().unwrap(),
        grant.binding.bundle_digest.clone().unwrap(),
    )
    .expect("valid import record");
    let probe = imported_readback(&root, "activation-readback-valid", &probe_record);
    let receipt = ActivationReceipt::from_probe_import(&probe, &grant).expect("valid receipt");
    let final_request = request_with_binding(
        &registry,
        "target-pending",
        binding.clone(),
        json!({"phase":"active"}),
    )
    .with_evidence(TransferEvidence::Activation(receipt.clone()))
    .expect("activation evidence");

    assert_eq!(
        registry
            .transition_destination(
                &final_request,
                DestinationState::ActivePaused,
                Some(receipt.clone()),
            )
            .expect_err("receipt-only activation must be rejected")
            .code(),
        "REGISTRY_STATE"
    );
    assert_eq!(
        registry
            .transition_destination_from_probe(
                &final_request,
                DestinationState::ActivePaused,
                Some(receipt.clone()),
                None,
            )
            .expect_err("missing probe readback must be rejected")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("control unchanged"),
        control_before
    );
    assert_eq!(operation_rows(&registry), operations_before);

    for (label, status) in [("new", "NEW"), ("paused", "PAUSED")] {
        let expected_code = if status == "PAUSED" {
            "TRANSFER_MISMATCH"
        } else {
            "REGISTRY_STATE"
        };
        let path = root.path().join(format!("activation-{label}.sqlite"));
        init_probe_database(&path);
        let connection = Connection::open(&path).expect("probe database");
        if status == "PAUSED" {
            connection
                .execute(
                    "UPDATE probe_control
                     SET status=?1,run_epoch='2',head_seq='42',operation_id=?2,
                         transfer_id=?3,activation_operation_id=?4,target_instance_id=?5,
                         imported_probe_operation_id=?6,semantic_state_hash=?7,
                         history_hash=?8,bundle_digest=?9
                     WHERE id=0",
                    params![
                        status,
                        probe_record.imported_probe_operation_id,
                        probe_record.transfer_id,
                        probe_record.activation_operation_id,
                        probe_record.target_instance_id,
                        probe_record.imported_probe_operation_id,
                        probe_record.semantic_state_hash,
                        probe_record.history_hash,
                        probe_record.bundle_digest,
                    ],
                )
                .expect("set invalid probe status");
        } else {
            connection
                .execute(
                    "UPDATE probe_control SET status=?1 WHERE id=0",
                    params![status],
                )
                .expect("set invalid probe status");
        }
        drop(connection);
        assert_eq!(
            ProbeImportRecord::read_imported_from_path(
                &path,
                &probe_record.transfer_id,
                &probe_record.activation_operation_id,
            )
            .expect_err("uncommitted probe row must not produce readback")
            .code(),
            expected_code,
            "status={status}"
        );
    }

    let mismatched_record = ProbeImportRecord::new(
        "transfer-other",
        probe_record.activation_operation_id.clone(),
        probe_record.target_instance_id.clone(),
        ProbeStatus::Imported,
        probe_record.imported_probe_operation_id.clone(),
        probe_record.semantic_state_hash.clone(),
        probe_record.history_hash.clone(),
        probe_record.bundle_digest.clone(),
    )
    .expect("mismatched import record");
    let mismatched_probe =
        imported_readback(&root, "activation-readback-mismatch", &mismatched_record);
    assert_eq!(
        ActivationReceipt::from_probe_import(&mismatched_probe, &grant)
            .expect_err("mismatched transfer row must not produce receipt")
            .code(),
        "TRANSFER_MISMATCH"
    );

    let tampered_path = root.path().join("activation-tampered.sqlite");
    init_probe_database(&tampered_path);
    ProbeImportRecord::commit_import_to_path(&tampered_path, &probe_record)
        .expect("commit tamper fixture");
    let connection = Connection::open(&tampered_path).expect("probe database");
    connection
        .execute(
            "UPDATE probe_control SET history_hash=?1 WHERE id=0",
            params!["sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"],
        )
        .expect("tamper probe digest");
    drop(connection);
    let tampered_probe = ProbeImportRecord::read_imported_from_path(
        &tampered_path,
        &probe_record.transfer_id,
        &probe_record.activation_operation_id,
    )
    .expect("read tampered imported row");
    assert_eq!(
        ActivationReceipt::from_probe_import(&tampered_probe, &grant)
            .expect_err("tampered probe row must not produce receipt")
            .code(),
        "TRANSFER_MISMATCH"
    );

    assert_eq!(
        registry
            .transition_destination_from_probe(
                &final_request,
                DestinationState::ActivePaused,
                Some(receipt),
                Some(probe),
            )
            .expect_err("legacy probe finalization must be blocked before readback validation")
            .code(),
        "AUTHORITY_OPERATION_UNSUPPORTED"
    );
    assert_eq!(
        registry.read_control().expect("final control"),
        control_before
    );
    assert_eq!(operation_rows(&registry), operations_before);
    assert_eq!(
        registry.read_control().expect("final control").state,
        AuthorityState::Inactive
    );
    assert_eq!(
        registry
            .read_control()
            .expect("final control")
            .destination_state,
        DestinationState::Staged
    );
}

#[test]
fn source_and_target_identity_and_generation_mismatches_fail_closed() {
    let root = TempRoot::new("typed-mismatch");
    let target = destination_registry(&root, "typed-mismatch");
    let offer = DestinationOffer::new(
        "transfer-typed-mismatch",
        "wrong-source",
        target.key().device_instance_id(),
        "offer-typed-mismatch",
        target.key().branch_id(),
        1,
        AUTHORITY_REGISTRY_VERSION,
    )
    .expect("offer");
    let request = TransitionRequest::new("target-offer", 1, 0, json!({}))
        .expect("request")
        .with_evidence(TransferEvidence::DestinationOffer(offer))
        .expect("evidence");
    assert_eq!(
        target
            .create_destination_offer(&request)
            .expect_err("wrong source instance must fail")
            .code(),
        "TRANSFER_MISMATCH"
    );

    for (label, branch_id, target_generation) in [
        ("branch", "wrong-branch", 1),
        ("target-generation", target.key().branch_id(), 2),
    ] {
        let offer = DestinationOffer::new(
            format!("transfer-typed-mismatch-{label}"),
            "source-instance",
            target.key().device_instance_id(),
            format!("offer-typed-mismatch-{label}"),
            branch_id,
            target_generation,
            AUTHORITY_REGISTRY_VERSION,
        )
        .expect("offer");
        let request = TransitionRequest::new(format!("target-offer-{label}"), 1, 0, json!({}))
            .expect("request")
            .with_evidence(TransferEvidence::DestinationOffer(offer))
            .expect("evidence");
        assert_eq!(
            target
                .create_destination_offer(&request)
                .expect_err("offer identity and generation must match target")
                .code(),
            "TRANSFER_MISMATCH",
            "mismatch={label}"
        );
    }

    let (source, _) = registry(&root, "typed-mismatch-source");
    let wrong_generation = TransferBinding::new(
        "transfer-typed-mismatch-source",
        source.key().device_instance_id(),
        "device-target",
        source.key().branch_id(),
        "offer-typed-mismatch-source",
        9,
        1,
    )
    .expect("binding");
    let bad =
        TransitionRequest::new_with_binding("source-sealing", 1, 0, wrong_generation, json!({}))
            .expect("request")
            .with_evidence(TransferEvidence::DestinationOffer(
                DestinationOffer::new(
                    "transfer-typed-mismatch-source",
                    source.key().device_instance_id(),
                    "device-target",
                    "offer-typed-mismatch-source",
                    source.key().branch_id(),
                    1,
                    AUTHORITY_REGISTRY_VERSION,
                )
                .expect("offer"),
            ))
            .expect("evidence");
    assert_eq!(
        source
            .transition_source_with_offer(&bad)
            .expect_err("source generation must equal local generation")
            .code(),
        "TRANSFER_MISMATCH"
    );
}

#[test]
fn corrupt_huge_revision_is_rejected_before_unbounded_allocation() {
    let root = TempRoot::new("huge-revision");
    let (registry, authority_key) = registry(&root, "huge-revision");
    let connection = Connection::open(registry.path()).expect("registry");
    let mut control = registry.read_control().expect("control");
    control.revision = u64::MAX;
    let json = serde_json::to_string(&control).expect("control json");
    connection
        .execute(
            "UPDATE writer_control SET json=?1, revision=?2 WHERE id=0",
            rusqlite::params![json, u64::MAX.to_string()],
        )
        .expect("corrupt revision");
    drop(connection);
    let error = AuthorityRegistry::open_existing(root.path(), authority_key)
        .expect_err("huge revision must fail closed without allocation");
    assert_eq!(error.code(), "CORRUPT_STATE");
}

#[test]
fn committed_probe_import_is_idempotent_and_digest_bound() {
    let root = TempRoot::new("probe-import-idempotency");
    std::fs::create_dir_all(root.path()).expect("probe root");
    let path = root.path().join("probe.sqlite");
    let connection = Connection::open(&path).expect("probe database");
    connection
        .execute_batch(
            "CREATE TABLE probe_control (
                id INTEGER PRIMARY KEY CHECK(id=0),
                status TEXT NOT NULL,
                run_epoch TEXT NOT NULL DEFAULT '1',
                head_seq TEXT NOT NULL DEFAULT '0',
                operation_id TEXT NOT NULL DEFAULT 'none',
                transfer_id TEXT NOT NULL DEFAULT '',
                activation_operation_id TEXT NOT NULL DEFAULT '',
                target_instance_id TEXT NOT NULL DEFAULT '',
                imported_probe_operation_id TEXT NOT NULL DEFAULT '',
                semantic_state_hash TEXT NOT NULL DEFAULT '',
                history_hash TEXT NOT NULL DEFAULT '',
                bundle_digest TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO probe_control(id,status) VALUES (0,'NEW');",
        )
        .expect("probe schema");
    assert_eq!(
        ProbeImportRecord::read_imported(
            &connection,
            "transfer-probe-idempotent",
            "activation-probe-idempotent",
        )
        .expect_err("missing imported row must fail closed")
        .code(),
        "REGISTRY_STATE"
    );
    let record = ProbeImportRecord::new(
        "transfer-probe-idempotent",
        "activation-probe-idempotent",
        "device-target-probe-idempotent",
        ProbeStatus::Imported,
        "probe-import-idempotent",
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    )
    .expect("probe record");
    assert_eq!(
        ProbeImportRecord::commit_import(&connection, &record).expect("first import"),
        record
    );
    assert_eq!(
        ProbeImportRecord::commit_import(&connection, &record).expect("idempotent import"),
        record
    );
    let changed = ProbeImportRecord::new(
        record.transfer_id.clone(),
        record.activation_operation_id.clone(),
        record.target_instance_id.clone(),
        ProbeStatus::Imported,
        record.imported_probe_operation_id.clone(),
        record.semantic_state_hash.clone(),
        "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
        record.bundle_digest.clone(),
    )
    .expect("changed probe record");
    let paused = ProbeImportRecord::new(
        record.transfer_id.clone(),
        record.activation_operation_id.clone(),
        record.target_instance_id.clone(),
        ProbeStatus::Paused,
        record.imported_probe_operation_id.clone(),
        record.semantic_state_hash.clone(),
        record.history_hash.clone(),
        record.bundle_digest.clone(),
    )
    .expect("paused probe record");
    assert_eq!(
        ProbeImportRecord::commit_import(&connection, &paused)
            .expect_err("non-imported status cannot commit as an import")
            .code(),
        "REGISTRY_STATE"
    );
    assert_eq!(
        ProbeImportRecord::commit_import(&connection, &changed)
            .expect_err("changed digest must fail closed")
            .code(),
        "IDEMPOTENCY_MISMATCH"
    );
    let other_transfer = ProbeImportRecord::new(
        "transfer-other",
        record.activation_operation_id.clone(),
        record.target_instance_id.clone(),
        ProbeStatus::Imported,
        record.imported_probe_operation_id.clone(),
        record.semantic_state_hash.clone(),
        record.history_hash.clone(),
        record.bundle_digest.clone(),
    )
    .expect("other transfer probe record");
    assert_eq!(
        ProbeImportRecord::commit_import(&connection, &other_transfer)
            .expect_err("another transfer cannot consume an import row")
            .code(),
        "TRANSFER_MISMATCH"
    );
    let imported = ProbeImportRecord::read_imported(
        &connection,
        &record.transfer_id,
        &record.activation_operation_id,
    )
    .expect("read committed row");
    assert_eq!(imported.record(), &record);
}
