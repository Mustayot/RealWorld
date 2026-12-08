use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::{
    AuthorityRegistry, AuthorityState, FencePurpose, TransferEvidence, TransferPhase,
    TransitionRequest,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOptions {
    pub source_db: PathBuf,
    pub output_dir: PathBuf,
    pub profile: String,
    pub producer_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub snapshot_id: String,
    pub root_digest: String,
    pub data_portability: String,
    pub resource_closure_status: String,
    pub section_count: usize,
    pub object_count: usize,
    pub publication_durability: String,
}

const WORLD_SCHEMA: &str = "wp3c.protocol/0.1";
const BUNDLE_SCHEMA: &str = "rw.bundle/0.1-draft";
const REGISTRY_SCHEMA: &str = "wp3c.registry/0.1";
const ABSENT_REGISTRY: &str = "ABSENT_ROOT_REGISTRY";
const MANAGED_AUTHORITY_CONTRACT_VERSION: &str = "wp5b3b/managed";
const MANAGED_AUTHORITY_CONTRACT_KEY: &str = "authority_contract_version";
const MANAGED_AUTHORITY_DIGEST_KEY: &str = "authority_key_digest";

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn wait_for_seal_fault_gate(gate: &str) -> Result<(), BundleError> {
    let Ok(selected_gate) = std::env::var("WP5B4C2B_SEAL_FAULT_GATE") else {
        return Ok(());
    };
    if selected_gate != gate {
        return Ok(());
    }
    let ready = std::env::var("WP5B4C2B_SEAL_FAULT_READY")
        .map_err(|_| BundleError::new("FAULT_GATE_CONFIG"))?;
    let release = std::env::var("WP5B4C2B_SEAL_FAULT_RELEASE")
        .map_err(|_| BundleError::new("FAULT_GATE_CONFIG"))?;
    if ready.is_empty() || release.is_empty() {
        return Err(BundleError::new("FAULT_GATE_CONFIG"));
    }
    fs::write(&ready, gate.as_bytes()).map_err(|_| BundleError::new("FAULT_GATE_IO"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !Path::new(&release).is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(BundleError::new("FAULT_GATE_TIMEOUT"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn wait_for_transfer_grant_readback_gate() -> Result<(), BundleError> {
    let Ok(selected_gate) = std::env::var("WP5B4C2C1_GRANT_FAULT_GATE") else {
        return Ok(());
    };
    if selected_gate != "PRE_FINAL_READBACK" {
        return Ok(());
    }
    let ready = std::env::var("WP5B4C2C1_GRANT_FAULT_READY")
        .map_err(|_| BundleError::new("FAULT_GATE_CONFIG"))?;
    let release = std::env::var("WP5B4C2C1_GRANT_FAULT_RELEASE")
        .map_err(|_| BundleError::new("FAULT_GATE_CONFIG"))?;
    if ready.is_empty() || release.is_empty() {
        return Err(BundleError::new("FAULT_GATE_CONFIG"));
    }
    fs::write(&ready, selected_gate.as_bytes()).map_err(|_| BundleError::new("FAULT_GATE_IO"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !Path::new(&release).is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(BundleError::new("FAULT_GATE_TIMEOUT"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

const MAIN_TABLES: &[&str] = &[
    "meta",
    "genesis",
    "control",
    "projection",
    "events",
    "receipts",
    "tasks",
    "mind_jobs",
    "idempotency",
    "outbox",
    "cancelled_tasks",
    "action_workflows",
    "frontier_groups",
    "action_candidates",
    "actor_fairness",
    "config_revisions",
    "config_commands",
    "admin_drafts",
    "admin_audits",
    "checkpoints",
    "branch_registry",
    "branch_operations",
    "branch_provenance",
];

const REGISTRY_TABLES: &[&str] = &["registry_meta", "registry_branches", "registry_operations"];

const MIRROR_TABLES: &[&str] = &[
    "receipts",
    "mind_jobs",
    "tasks",
    "cancelled_tasks",
    "idempotency",
    "outbox",
    "action_workflows",
    "frontier_groups",
    "action_candidates",
    "actor_fairness",
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum FileState {
    Missing,
    Regular { byte_length: u64, sha256: String },
    Symlink,
    NonRegular,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileFamilySnapshot {
    members: [FileState; 4],
}

#[derive(Clone)]
struct JsonRow {
    key: String,
    bytes: Vec<u8>,
    value: Value,
}

#[derive(Clone)]
struct EventRow {
    raw: JsonRow,
    seq: String,
    event_id: String,
    sim_time_ms: String,
    prev_hash: String,
    post_hash: String,
}

#[derive(Clone)]
struct TableDescriptor {
    name: String,
    columns: Vec<ColumnDescriptor>,
}

#[derive(Clone)]
struct ColumnDescriptor {
    ordinal: i64,
    name: String,
    declared_type: String,
    not_null: bool,
    primary_key_ordinal: i64,
}

struct SourceSnapshot {
    source_db_sha256: String,
    source_registry_sha256: Option<String>,
    main_family: FileFamilySnapshot,
    registry_family: FileFamilySnapshot,
    tables: Vec<TableDescriptor>,
    meta: BTreeMap<String, String>,
    genesis: JsonRow,
    projection: JsonRow,
    control: JsonRow,
    events: Vec<EventRow>,
    mirror_rows: BTreeMap<String, Vec<JsonRow>>,
    checkpoints: Vec<JsonRow>,
    config_revision: Option<JsonRow>,
    config_commands: Vec<JsonRow>,
    admin_drafts: Vec<JsonRow>,
    admin_audits: Vec<JsonRow>,
    branch: JsonRow,
    registry_branch: Option<JsonRow>,
    state: crate::domain::WorldState,
    branch_record: crate::BranchRegistryRecord,
    semantic_hash: String,
    history_hash: String,
    head_seq: u64,
}

struct ManagedSourceRequirements<'a> {
    world_id: &'a str,
    branch_id: &'a str,
    authority_key_digest: &'a str,
    writer_generation: u64,
    source_sealing_operation_id: &'a str,
}

enum SourceCollectionMode<'a> {
    Legacy,
    Managed(&'a ManagedSourceRequirements<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleError {
    code: &'static str,
}

impl BundleError {
    pub(crate) const fn new(code: &'static str) -> Self {
        Self { code }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for BundleError {}

pub fn parse_cli(args: &[String]) -> Result<Option<ExportOptions>, BundleError> {
    if args.len() == 1 && args[0] == "--help" {
        return Ok(None);
    }
    if args.iter().any(|arg| arg == "--help") {
        return Err(BundleError::new("ARGUMENT_ERROR"));
    }

    let mut source_db = None;
    let mut output_dir = None;
    let mut profile = None;
    let mut producer_revision = None;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        if index + 1 >= args.len() || args[index + 1].is_empty() {
            return Err(BundleError::new("ARGUMENT_ERROR"));
        }
        let value = args[index + 1].clone();
        match flag {
            "--source-db" if source_db.is_none() => source_db = Some(PathBuf::from(value)),
            "--output-dir" if output_dir.is_none() => output_dir = Some(PathBuf::from(value)),
            "--profile" if profile.is_none() => profile = Some(value),
            "--producer-revision" if producer_revision.is_none() => producer_revision = Some(value),
            _ => return Err(BundleError::new("ARGUMENT_ERROR")),
        }
        index += 2;
    }

    let source_db = source_db.ok_or_else(|| BundleError::new("ARGUMENT_ERROR"))?;
    let output_dir = output_dir.ok_or_else(|| BundleError::new("ARGUMENT_ERROR"))?;
    let profile = profile.ok_or_else(|| BundleError::new("ARGUMENT_ERROR"))?;
    if profile != "WORLD_DATA" {
        return Err(BundleError::new("ARGUMENT_ERROR"));
    }
    let producer_revision = producer_revision.ok_or_else(|| BundleError::new("ARGUMENT_ERROR"))?;
    if producer_revision.len() != 40
        || !producer_revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(BundleError::new("ARGUMENT_ERROR"));
    }
    Ok(Some(ExportOptions {
        source_db,
        output_dir,
        profile,
        producer_revision: producer_revision.to_ascii_lowercase(),
    }))
}

pub fn canonical_digest(value: &Value) -> Result<String, BundleError> {
    let bytes = crate::canonical_json(value).map_err(|error| BundleError::new(error.code()))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

pub fn export(options: ExportOptions) -> Result<ExportReport, BundleError> {
    validate_options(&options)?;
    let source = collect_source(&options)?;
    let bundle = build_bundle(&source, &options)?;
    publish_bundle(&source, &options, bundle)
}

pub fn export_managed_source(
    options: ExportOptions,
    registry: &AuthorityRegistry,
    source_sealing_operation_id: &str,
) -> Result<ExportReport, BundleError> {
    validate_options(&options)?;
    let initial_control = validate_managed_registry(registry, source_sealing_operation_id)?;
    let fence = registry
        .acquire_recovery_fence(source_sealing_operation_id)
        .map_err(map_authority_error)?;
    let result = (|| {
        {
            let _token = fence
                .authorize(initial_control.writer_generation, FencePurpose::Recovery)
                .map_err(map_authority_error)?;
        }
        let control = validate_managed_registry(registry, source_sealing_operation_id)?;
        let authority_key_digest = registry.key_digest();
        let requirements = ManagedSourceRequirements {
            world_id: registry.key().world_id(),
            branch_id: registry.key().branch_id(),
            authority_key_digest: &authority_key_digest,
            writer_generation: control.writer_generation,
            source_sealing_operation_id,
        };
        let source =
            collect_source_with_mode(&options, SourceCollectionMode::Managed(&requirements))?;
        let bundle = build_bundle(&source, &options)?;
        verify_bundle_build(&bundle)?;
        validate_managed_bundle_privacy(&bundle, requirements.authority_key_digest)?;
        publish_bundle(&source, &options, bundle)
    })();

    match result {
        Ok(report) => match fence.release() {
            Ok(()) => Ok(report),
            Err(error) => {
                let _ = fs::remove_dir_all(&options.output_dir);
                Err(map_authority_error(error))
            }
        },
        Err(error) => {
            drop(fence);
            Err(error)
        }
    }
}

/// Finalizes a previously exported Managed WORLD_DATA candidate as the local
/// source's durable `SEALED` operation.
///
/// This is deliberately a host-side proof adapter.  It does not accept a
/// caller-supplied receipt: every receipt field is rebuilt from the persisted
/// source-sealing Registry operation, the committed Managed world, and an
/// exact byte readback of the candidate Bundle.  The Recovery fence is held
/// until the proof is complete and is released before the Registry's own
/// transition transaction to avoid a self-deadlock.
pub fn finalize_managed_source_seal(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    registry: &AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
) -> Result<crate::TransitionReceipt, BundleError> {
    let source_db = source_db.as_ref().to_path_buf();
    let candidate_dir = candidate_dir.as_ref().to_path_buf();
    if source_db.as_os_str().is_empty() || candidate_dir.as_os_str().is_empty() {
        return Err(BundleError::new("ARGUMENT_ERROR"));
    }
    if !valid_local_operation_id(source_sealing_operation_id)
        || !valid_local_operation_id(source_sealed_operation_id)
        || source_sealing_operation_id == source_sealed_operation_id
    {
        return Err(BundleError::new("INVALID_SCHEMA"));
    }

    let initial_control = registry.read_control().map_err(map_authority_error)?;
    if initial_control.state == AuthorityState::Sealed {
        return finalize_sealed_retry(
            &source_db,
            &candidate_dir,
            registry,
            source_sealing_operation_id,
            source_sealed_operation_id,
            initial_control,
        );
    }
    let initial_control = validate_managed_registry(registry, source_sealing_operation_id)?;
    if initial_control.state != AuthorityState::Sealing
        || initial_control.destination_state != crate::DestinationState::Empty
    {
        return Err(BundleError::new("REGISTRY_STATE"));
    }

    let fence = registry
        .acquire_recovery_fence(source_sealing_operation_id)
        .map_err(map_authority_error)?;
    let prepared = (|| {
        let token = fence
            .authorize(initial_control.writer_generation, FencePurpose::Recovery)
            .map_err(map_authority_error)?;
        let control = validate_managed_registry(registry, source_sealing_operation_id)?;
        if control.writer_generation != initial_control.writer_generation
            || control.revision != initial_control.revision
        {
            return Err(BundleError::new("STALE_REVISION"));
        }
        let reader = SourceRegistryReader::public(registry);
        let _sealing_request =
            read_source_sealing_request(&reader, source_sealing_operation_id, &control)?;
        let producer_revision = read_candidate_producer_revision(&candidate_dir)?;
        let authority_key_digest = registry.key_digest();
        let requirements = ManagedSourceRequirements {
            world_id: registry.key().world_id(),
            branch_id: registry.key().branch_id(),
            authority_key_digest: &authority_key_digest,
            writer_generation: control.writer_generation,
            source_sealing_operation_id,
        };
        let source = collect_source_with_mode(
            &ExportOptions {
                source_db: source_db.to_path_buf(),
                output_dir: candidate_dir.to_path_buf(),
                profile: "WORLD_DATA".to_owned(),
                producer_revision: producer_revision.clone(),
            },
            SourceCollectionMode::Managed(&requirements),
        )?;
        let bundle = verify_candidate_bundle(
            &source,
            &source_db,
            &candidate_dir,
            &producer_revision,
            &authority_key_digest,
        )?;
        let seal =
            build_source_seal_receipt(&control, &source, &bundle, source_sealing_operation_id)?;
        ensure_source_snapshot_unchanged(&source_db, &source)?;
        let binding = control
            .transfer_binding
            .clone()
            .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
        let payload = source_seal_payload(
            source_sealing_operation_id,
            source_sealed_operation_id,
            &source,
            &seal,
        );
        let request = TransitionRequest::new_with_binding(
            source_sealed_operation_id.to_owned(),
            control.writer_generation,
            control.revision,
            binding,
            payload,
        )
        .map_err(map_authority_error)?
        .with_evidence(TransferEvidence::SourceSeal(seal.clone()))
        .map_err(map_authority_error)?;
        drop(token);
        Ok(PreparedSourceSeal { request, seal })
    })();

    let prepared = match prepared {
        Ok(prepared) => {
            fence.release().map_err(map_authority_error)?;
            prepared
        }
        Err(error) => {
            drop(fence);
            return Err(error);
        }
    };

    #[cfg(all(feature = "fault-injection", debug_assertions))]
    wait_for_seal_fault_gate("PRE_REGISTRY_COMMIT")?;

    let transition = registry
        .transition_source_sealed(&prepared.request)
        .map_err(map_authority_error)?;
    #[cfg(all(feature = "fault-injection", debug_assertions))]
    wait_for_seal_fault_gate("POST_REGISTRY_COMMIT_PRE_REPLY")?;
    verify_durable_source_sealed(
        registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        &prepared.seal,
        &transition,
    )
}

/// Issues a typed source-side `TransferGrant` only after fresh verification of
/// the already durable SEALED source and Managed WORLD_DATA candidate.
///
/// This adapter is intentionally read-only with respect to the source and
/// Authority Registry.  The accepted SEALED retry verifier proves the current
/// source/candidate state first; the existing Registry API then reconstructs
/// the typed grant from durable evidence; the final readback rejects any
/// Registry drift observed across those read windows.
pub fn issue_managed_transfer_grant_verified(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    registry: &AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    offer: crate::DestinationOffer,
) -> Result<crate::TransferGrant, BundleError> {
    let source_db = source_db.as_ref().to_path_buf();
    let candidate_dir = candidate_dir.as_ref().to_path_buf();
    let connection = Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
    crate::authority_registry::configure_existing(&connection).map_err(map_authority_error)?;
    let reader = SourceRegistryReader {
        registry,
        connection: Some(&connection),
    };
    issue_managed_transfer_grant_verified_core(
        &source_db,
        &candidate_dir,
        registry,
        &reader,
        source_sealing_operation_id,
        source_sealed_operation_id,
        offer,
        || {
            finalize_managed_source_seal(
                &source_db,
                &candidate_dir,
                registry,
                source_sealing_operation_id,
                source_sealed_operation_id,
            )
            .map(|_| ())
        },
    )
}

pub(crate) fn issue_managed_transfer_grant_verified_reserved_source(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    registry: &AuthorityRegistry,
    source_guard: &crate::authority_fence::AdmissionSourceGuard<'_>,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    offer: crate::DestinationOffer,
) -> Result<crate::TransferGrant, BundleError> {
    let source_db = source_db.as_ref().to_path_buf();
    let candidate_dir = candidate_dir.as_ref().to_path_buf();
    let reader = SourceRegistryReader::reserved(registry, source_guard)?;
    issue_managed_transfer_grant_verified_core(
        &source_db,
        &candidate_dir,
        registry,
        &reader,
        source_sealing_operation_id,
        source_sealed_operation_id,
        offer,
        || {
            let control = reader.control()?;
            verify_sealed_retry_proof(
                &source_db,
                &candidate_dir,
                &reader,
                source_sealing_operation_id,
                source_sealed_operation_id,
                &control,
            )
            .map(|_| ())
        },
    )
}

fn issue_managed_transfer_grant_verified_core<F>(
    source_db: &Path,
    candidate_dir: &Path,
    registry: &AuthorityRegistry,
    reader: &SourceRegistryReader<'_, '_>,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    offer: crate::DestinationOffer,
    prove: F,
) -> Result<crate::TransferGrant, BundleError>
where
    F: FnOnce() -> Result<(), BundleError>,
{
    if source_db.as_os_str().is_empty() || candidate_dir.as_os_str().is_empty() {
        return Err(BundleError::new("ARGUMENT_ERROR"));
    }
    if !valid_local_operation_id(source_sealing_operation_id)
        || !valid_local_operation_id(source_sealed_operation_id)
        || source_sealing_operation_id == source_sealed_operation_id
    {
        return Err(BundleError::new("INVALID_SCHEMA"));
    }
    let initial_control = reader.control()?;
    if initial_control.state != AuthorityState::Sealed
        || initial_control.destination_state != crate::DestinationState::Empty
    {
        return Err(BundleError::new("REGISTRY_STATE"));
    }
    let initial_sealing_request = read_source_sealing_request_after_seal(
        reader,
        source_sealing_operation_id,
        &initial_control,
    )?;
    let persisted_offer = match initial_sealing_request.evidence.as_ref() {
        Some(TransferEvidence::DestinationOffer(persisted_offer)) => persisted_offer,
        _ => return Err(BundleError::new("REGISTRY_STATE")),
    };
    if persisted_offer != &offer {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let initial_sealed = read_source_sealed_operation(
        reader,
        source_sealed_operation_id,
        source_sealing_operation_id,
        &initial_control,
    )?;
    let initial_sealing_operation = reader
        .read_operation(source_sealing_operation_id)?
        .ok_or_else(|| BundleError::new("REGISTRY_STATE"))?;

    prove()?;
    let grant = match reader.connection {
        Some(connection) => registry
            .issue_transfer_grant_from_connection(
                connection,
                source_sealed_operation_id,
                offer.clone(),
            )
            .map_err(map_authority_error)?,
        None => registry
            .issue_transfer_grant(source_sealed_operation_id, offer.clone())
            .map_err(map_authority_error)?,
    };

    #[cfg(all(feature = "fault-injection", debug_assertions))]
    wait_for_transfer_grant_readback_gate()?;

    let final_control = reader.control()?;
    if final_control.state != AuthorityState::Sealed
        || final_control.destination_state != crate::DestinationState::Empty
    {
        return Err(BundleError::new("REGISTRY_STATE"));
    }
    let final_sealing_request = read_source_sealing_request_after_seal(
        reader,
        source_sealing_operation_id,
        &final_control,
    )?;
    let final_sealed = read_source_sealed_operation(
        reader,
        source_sealed_operation_id,
        source_sealing_operation_id,
        &final_control,
    )?;
    let final_sealing_operation = reader
        .read_operation(source_sealing_operation_id)?
        .ok_or_else(|| BundleError::new("REGISTRY_STATE"))?;
    verify_transfer_grant_readback(
        &grant,
        &final_control,
        &final_sealed,
        &offer,
        source_sealing_operation_id,
        source_sealed_operation_id,
    )?;
    if final_control != initial_control
        || final_sealing_request != initial_sealing_request
        || final_sealing_operation != initial_sealing_operation
        || final_sealed.operation != initial_sealed.operation
        || final_sealed.request != initial_sealed.request
        || final_sealed.receipt != initial_sealed.receipt
    {
        return Err(BundleError::new("STALE_REVISION"));
    }
    Ok(grant)
}

fn verify_transfer_grant_readback(
    grant: &crate::TransferGrant,
    control: &crate::WriterControl,
    sealed: &PersistedSourceSealed,
    offer: &crate::DestinationOffer,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
) -> Result<(), BundleError> {
    let binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("CORRUPT_STATE"))?;
    let receipt = &sealed.receipt;
    let receipt_binding = crate::TransferBinding::new(
        receipt.transfer_id.clone(),
        receipt.source_instance_id.clone(),
        receipt.destination_instance_id.clone(),
        receipt.branch_id.clone(),
        receipt.offer_nonce.clone(),
        receipt.source_generation,
        receipt.target_generation,
    )
    .map_err(map_authority_error)?
    .with_sealed_evidence(
        receipt.sealed_head,
        receipt.semantic_state_hash.clone(),
        receipt.history_hash.clone(),
        receipt.bundle_digest.clone(),
    )
    .map_err(map_authority_error)?;
    let offer_matches_binding = offer.transfer_id == binding.transfer_id
        && offer.source_instance_id == binding.source_instance_id
        && offer.destination_instance_id == binding.destination_instance_id
        && offer.branch_id == binding.branch_id
        && offer.offer_nonce == binding.offer_nonce
        && offer.target_generation == binding.target_generation;
    if grant.phase != TransferPhase::SourceSealed
        || grant.binding != *binding
        || grant.offer != *offer
        || !offer_matches_binding
        || grant.source_seal_operation_id != source_sealing_operation_id
        || grant.source_seal_receipt != *receipt
        || receipt_binding != *binding
        || receipt.source_sealing_operation_id != source_sealing_operation_id
        || sealed.operation.operation_id != source_sealed_operation_id
        || sealed.operation.phase != TransferPhase::SourceSealed
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct PreparedSourceSeal {
    request: TransitionRequest,
    seal: crate::SourceSealReceipt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidateInventory {
    directories: BTreeSet<String>,
    files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone)]
struct PersistedRegistryOperation {
    phase: String,
    request: TransitionRequest,
    receipt: Option<TransferEvidence>,
}

struct SourceRegistryReader<'registry, 'connection> {
    registry: &'registry AuthorityRegistry,
    connection: Option<&'connection Connection>,
}

impl<'registry, 'connection> SourceRegistryReader<'registry, 'connection> {
    fn public(
        registry: &'registry AuthorityRegistry,
    ) -> SourceRegistryReader<'registry, 'registry> {
        SourceRegistryReader {
            registry,
            connection: None,
        }
    }

    fn reserved(
        registry: &'registry AuthorityRegistry,
        guard: &'connection crate::authority_fence::AdmissionSourceGuard<'connection>,
    ) -> Result<SourceRegistryReader<'registry, 'connection>, BundleError> {
        if guard.key() != registry.key() {
            return Err(BundleError::new("TRANSFER_MISMATCH"));
        }
        Ok(SourceRegistryReader {
            registry,
            connection: Some(guard.connection()),
        })
    }

    fn control(&self) -> Result<crate::WriterControl, BundleError> {
        match self.connection {
            Some(connection) => {
                crate::authority_registry::read_control_connection(connection, self.registry.key())
                    .map_err(map_authority_error)
            }
            None => self.registry.read_control().map_err(map_authority_error),
        }
    }

    fn read_operation(
        &self,
        operation_id: &str,
    ) -> Result<Option<crate::TransferOperationRecord>, BundleError> {
        match self.connection {
            Some(connection) => {
                crate::authority_registry::read_operation_connection(connection, operation_id)
                    .map_err(map_authority_error)
            }
            None => self
                .registry
                .read_operation(operation_id)
                .map_err(map_authority_error),
        }
    }

    fn read_persisted(
        &self,
        operation_id: &str,
    ) -> Result<PersistedRegistryOperation, BundleError> {
        match self.connection {
            Some(connection) => {
                read_persisted_registry_operation_connection(connection, operation_id)
            }
            None => read_persisted_registry_operation(self.registry, operation_id),
        }
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedRequestWire {
    binding: Option<crate::TransferBinding>,
    evidence: Option<TransferEvidence>,
    expected_generation: String,
    expected_revision: String,
    operation_id: String,
    payload: Value,
}

fn finalize_sealed_retry(
    source_db: &Path,
    candidate_dir: &Path,
    registry: &AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    initial_control: crate::WriterControl,
) -> Result<crate::TransitionReceipt, BundleError> {
    let fence = registry
        .acquire_recovery_fence(source_sealed_operation_id)
        .map_err(map_authority_error)?;
    let result = (|| {
        let token = fence
            .authorize(initial_control.writer_generation, FencePurpose::Recovery)
            .map_err(map_authority_error)?;
        let reader = SourceRegistryReader::public(registry);
        let transition = verify_sealed_retry_proof(
            source_db,
            candidate_dir,
            &reader,
            source_sealing_operation_id,
            source_sealed_operation_id,
            &initial_control,
        )?;
        drop(token);
        Ok(transition)
    })();
    match result {
        Ok(transition) => {
            fence.release().map_err(map_authority_error)?;
            Ok(transition)
        }
        Err(error) => {
            drop(fence);
            Err(error)
        }
    }
}

fn verify_sealed_retry_proof(
    source_db: &Path,
    candidate_dir: &Path,
    reader: &SourceRegistryReader<'_, '_>,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    initial_control: &crate::WriterControl,
) -> Result<crate::TransitionReceipt, BundleError> {
    let control = reader.control()?;
    if control.state != AuthorityState::Sealed
        || control.destination_state != crate::DestinationState::Empty
        || control.writer_generation != initial_control.writer_generation
    {
        return Err(BundleError::new("REGISTRY_STATE"));
    }
    let persisted = read_source_sealed_operation(
        reader,
        source_sealed_operation_id,
        source_sealing_operation_id,
        &control,
    )?;
    let producer_revision = read_candidate_producer_revision(candidate_dir)?;
    let authority_key_digest = reader.registry.key_digest();
    let requirements = ManagedSourceRequirements {
        world_id: reader.registry.key().world_id(),
        branch_id: reader.registry.key().branch_id(),
        authority_key_digest: &authority_key_digest,
        writer_generation: control.writer_generation,
        source_sealing_operation_id,
    };
    let source = collect_source_with_mode(
        &ExportOptions {
            source_db: source_db.to_path_buf(),
            output_dir: candidate_dir.to_path_buf(),
            profile: "WORLD_DATA".to_owned(),
            producer_revision,
        },
        SourceCollectionMode::Managed(&requirements),
    )?;
    let bundle = verify_candidate_bundle(
        &source,
        source_db,
        candidate_dir,
        &read_candidate_producer_revision(candidate_dir)?,
        &authority_key_digest,
    )?;
    let expected_seal =
        build_source_seal_receipt(&control, &source, &bundle, source_sealing_operation_id)?;
    if persisted.receipt != expected_seal
        || persisted.request.evidence != Some(TransferEvidence::SourceSeal(expected_seal.clone()))
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let control_binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("CORRUPT_STATE"))?;
    let expected_binding = control_binding
        .clone()
        .with_sealed_evidence(
            expected_seal.sealed_head,
            expected_seal.semantic_state_hash.clone(),
            expected_seal.history_hash.clone(),
            expected_seal.bundle_digest.clone(),
        )
        .map_err(map_authority_error)?;
    if control_binding != &expected_binding {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    ensure_source_snapshot_unchanged(source_db, &source)?;
    Ok(transition_from_operation(
        source_sealed_operation_id,
        &persisted.operation,
    ))
}

fn read_source_sealing_request(
    reader: &SourceRegistryReader<'_, '_>,
    operation_id: &str,
    control: &crate::WriterControl,
) -> Result<TransitionRequest, BundleError> {
    let operation = reader
        .read_operation(operation_id)?
        .ok_or_else(|| BundleError::new("REGISTRY_STATE"))?;
    if operation.phase != TransferPhase::SourceSealing
        || operation.writer_generation != control.writer_generation
        || operation.revision != control.revision
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let persisted = reader.read_persisted(operation_id)?;
    if persisted.phase != "SOURCE_SEALING" || persisted.receipt.is_some() {
        return Err(BundleError::new("CORRUPT_STATE"));
    }
    if persisted.request.operation_id != operation_id
        || persisted.request.expected_generation != control.writer_generation
        || persisted.request.expected_revision.checked_add(1) != Some(operation.revision)
        || persisted
            .request
            .request_digest()
            .map_err(map_authority_error)?
            != operation.request_digest
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let request_binding = persisted
        .request
        .binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    let control_binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    if request_binding != control_binding {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let offer = match persisted.request.evidence.as_ref() {
        Some(TransferEvidence::DestinationOffer(offer)) => offer,
        _ => return Err(BundleError::new("REGISTRY_STATE")),
    };
    if offer.transfer_id != request_binding.transfer_id
        || offer.source_instance_id != request_binding.source_instance_id
        || offer.destination_instance_id != request_binding.destination_instance_id
        || offer.branch_id != request_binding.branch_id
        || offer.offer_nonce != request_binding.offer_nonce
        || offer.target_generation != request_binding.target_generation
        || offer.source_instance_id != reader.registry.key().device_instance_id()
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    Ok(persisted.request)
}

fn read_source_sealing_request_after_seal(
    reader: &SourceRegistryReader<'_, '_>,
    operation_id: &str,
    control: &crate::WriterControl,
) -> Result<TransitionRequest, BundleError> {
    let operation = reader
        .read_operation(operation_id)?
        .ok_or_else(|| BundleError::new("REGISTRY_STATE"))?;
    if operation.phase != TransferPhase::SourceSealing
        || operation.writer_generation != control.writer_generation
        || operation.revision >= control.revision
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let persisted = reader.read_persisted(operation_id)?;
    if persisted.phase != "SOURCE_SEALING" || persisted.receipt.is_some() {
        return Err(BundleError::new("CORRUPT_STATE"));
    }
    if persisted.request.operation_id != operation_id
        || persisted.request.expected_generation != control.writer_generation
        || persisted.request.expected_revision.checked_add(1) != Some(operation.revision)
        || persisted
            .request
            .request_digest()
            .map_err(map_authority_error)?
            != operation.request_digest
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let request_binding = persisted
        .request
        .binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    let control_binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    if !request_binding.same_identity(control_binding) {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let offer = match persisted.request.evidence.as_ref() {
        Some(TransferEvidence::DestinationOffer(offer)) => offer,
        _ => return Err(BundleError::new("REGISTRY_STATE")),
    };
    if offer.transfer_id != request_binding.transfer_id
        || offer.source_instance_id != request_binding.source_instance_id
        || offer.destination_instance_id != request_binding.destination_instance_id
        || offer.branch_id != request_binding.branch_id
        || offer.offer_nonce != request_binding.offer_nonce
        || offer.target_generation != request_binding.target_generation
        || offer.source_instance_id != reader.registry.key().device_instance_id()
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    Ok(persisted.request)
}

fn read_source_sealed_operation(
    reader: &SourceRegistryReader<'_, '_>,
    operation_id: &str,
    source_sealing_operation_id: &str,
    control: &crate::WriterControl,
) -> Result<PersistedSourceSealed, BundleError> {
    let operation = reader
        .read_operation(operation_id)?
        .ok_or_else(|| BundleError::new("REGISTRY_STATE"))?;
    if operation.phase != TransferPhase::SourceSealed
        || operation.writer_generation != control.writer_generation
        || operation.revision != control.revision
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let persisted = reader.read_persisted(operation_id)?;
    let receipt = match persisted.receipt.clone() {
        Some(TransferEvidence::SourceSeal(receipt)) => receipt,
        _ => return Err(BundleError::new("CORRUPT_STATE")),
    };
    let request_receipt = match persisted.request.evidence.clone() {
        Some(TransferEvidence::SourceSeal(receipt)) => receipt,
        _ => return Err(BundleError::new("CORRUPT_STATE")),
    };
    if persisted.phase != "SOURCE_SEALED"
        || persisted.request.operation_id != operation_id
        || persisted.request.expected_generation != control.writer_generation
        || persisted.request.expected_revision.checked_add(1) != Some(operation.revision)
        || persisted
            .request
            .request_digest()
            .map_err(map_authority_error)?
            != operation.request_digest
        || request_receipt != receipt
        || receipt.source_sealing_operation_id != source_sealing_operation_id
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let request_binding = persisted
        .request
        .binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    let control_binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    if !request_binding.same_identity(control_binding) {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    Ok(PersistedSourceSealed {
        operation,
        request: persisted.request,
        receipt,
    })
}

#[derive(Debug, Clone)]
struct PersistedSourceSealed {
    operation: crate::TransferOperationRecord,
    request: TransitionRequest,
    receipt: crate::SourceSealReceipt,
}

fn read_persisted_registry_operation(
    registry: &AuthorityRegistry,
    operation_id: &str,
) -> Result<PersistedRegistryOperation, BundleError> {
    let connection = Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
    read_persisted_registry_operation_connection(&connection, operation_id)
}

fn read_persisted_registry_operation_connection(
    connection: &Connection,
    operation_id: &str,
) -> Result<PersistedRegistryOperation, BundleError> {
    let row: Option<(String, String, String, Option<String>)> = connection
        .query_row(
            "SELECT phase,request_json,operation_id,receipt_json
             FROM transfer_operations WHERE operation_id=?1",
            params![operation_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
    let Some((phase, request_json, stored_operation_id, receipt_json)) = row else {
        return Err(BundleError::new("REGISTRY_STATE"));
    };
    if stored_operation_id != operation_id {
        return Err(BundleError::new("CORRUPT_STATE"));
    }
    let request_value = crate::wire::parse_json_persisted(request_json.as_bytes())
        .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
    let persisted: PersistedRequestWire =
        serde_json::from_value(request_value).map_err(|_| BundleError::new("CORRUPT_STATE"))?;
    let expected_generation = crate::parse_counter(&persisted.expected_generation)
        .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
    let expected_revision = crate::parse_counter(&persisted.expected_revision)
        .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
    let request = match persisted.binding {
        Some(binding) => TransitionRequest::new_with_binding(
            persisted.operation_id,
            expected_generation,
            expected_revision,
            binding,
            persisted.payload,
        ),
        None => TransitionRequest::new(
            persisted.operation_id,
            expected_generation,
            expected_revision,
            persisted.payload,
        ),
    }
    .map_err(map_authority_error)?;
    let request = match persisted.evidence {
        Some(evidence) => request
            .with_evidence(evidence)
            .map_err(map_authority_error)?,
        None => request,
    };
    let canonical_request = request.canonical_json().map_err(map_authority_error)?;
    if canonical_request != request_json.as_bytes() {
        return Err(BundleError::new("CORRUPT_STATE"));
    }
    let receipt = receipt_json
        .as_deref()
        .map(|raw| {
            let value = crate::wire::parse_json_persisted(raw.as_bytes())
                .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
            let receipt: TransferEvidence =
                serde_json::from_value(value).map_err(|_| BundleError::new("CORRUPT_STATE"))?;
            let canonical = crate::canonical_json(
                &serde_json::to_value(&receipt).map_err(|_| BundleError::new("CORRUPT_STATE"))?,
            )
            .map_err(|_| BundleError::new("CORRUPT_STATE"))?;
            if canonical != raw.as_bytes() {
                return Err(BundleError::new("CORRUPT_STATE"));
            }
            Ok(receipt)
        })
        .transpose()?;
    Ok(PersistedRegistryOperation {
        phase,
        request,
        receipt,
    })
}

fn read_candidate_producer_revision(candidate_dir: &Path) -> Result<String, BundleError> {
    let inventory = read_candidate_inventory(candidate_dir)?;
    let manifest = inventory
        .files
        .get("manifest.json")
        .ok_or_else(|| BundleError::new("INPUT_UNAVAILABLE"))?;
    let manifest = crate::wire::parse_json_persisted(manifest)
        .map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    let revision = manifest
        .pointer("/manifest_core/source/producer_revision")
        .and_then(Value::as_str)
        .ok_or_else(|| BundleError::new("UNKNOWN_FIELD"))?;
    if revision.len() != 40 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(BundleError::new("DIGEST_MISMATCH"));
    }
    Ok(revision.to_owned())
}

fn verify_candidate_bundle(
    source: &SourceSnapshot,
    source_db: &Path,
    candidate_dir: &Path,
    producer_revision: &str,
    authority_key_digest: &str,
) -> Result<BundleBuild, BundleError> {
    let bundle = build_bundle(
        source,
        &ExportOptions {
            source_db: source_db.to_path_buf(),
            output_dir: candidate_dir.to_path_buf(),
            profile: "WORLD_DATA".to_owned(),
            producer_revision: producer_revision.to_owned(),
        },
    )?;
    verify_bundle_build(&bundle)?;
    validate_managed_bundle_privacy(&bundle, authority_key_digest)?;
    let expected = expected_candidate_inventory(&bundle);
    let before = read_candidate_inventory(candidate_dir)?;
    compare_candidate_inventory(&before, &expected)?;
    let after = read_candidate_inventory(candidate_dir)?;
    if before != after {
        return Err(BundleError::new("CANDIDATE_CHANGED"));
    }
    compare_candidate_inventory(&after, &expected)?;
    Ok(bundle)
}

fn expected_candidate_inventory(bundle: &BundleBuild) -> CandidateInventory {
    let mut files = BTreeMap::new();
    files.insert("manifest.json".to_owned(), bundle.manifest_bytes.clone());
    for section in &bundle.sections {
        files.insert(section.path.clone(), section.bytes.clone());
    }
    for (hex, bytes) in &bundle.objects.objects {
        files.insert(format!("objects/sha256/{hex}"), bytes.clone());
    }
    CandidateInventory {
        directories: BTreeSet::from([
            "objects".to_owned(),
            "objects/sha256".to_owned(),
            "sections".to_owned(),
        ]),
        files,
    }
}

fn compare_candidate_inventory(
    actual: &CandidateInventory,
    expected: &CandidateInventory,
) -> Result<(), BundleError> {
    if actual.directories != expected.directories {
        return Err(BundleError::new("UNDECLARED_ENTRY"));
    }
    if actual.files.len() != expected.files.len() {
        return Err(BundleError::new("UNDECLARED_ENTRY"));
    }
    for (path, expected_bytes) in &expected.files {
        let actual_bytes = actual
            .files
            .get(path)
            .ok_or_else(|| BundleError::new("INPUT_UNAVAILABLE"))?;
        if actual_bytes != expected_bytes {
            return Err(BundleError::new("DIGEST_MISMATCH"));
        }
    }
    Ok(())
}

fn read_candidate_inventory(candidate_dir: &Path) -> Result<CandidateInventory, BundleError> {
    let metadata =
        fs::symlink_metadata(candidate_dir).map_err(|_| BundleError::new("INPUT_UNAVAILABLE"))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err(BundleError::new("UNSAFE_PATH"));
    }
    let mut inventory = CandidateInventory {
        directories: BTreeSet::new(),
        files: BTreeMap::new(),
    };
    collect_candidate_entries(candidate_dir, candidate_dir, &mut inventory)?;
    Ok(inventory)
}

fn collect_candidate_entries(
    root: &Path,
    current: &Path,
    inventory: &mut CandidateInventory,
) -> Result<(), BundleError> {
    for entry in fs::read_dir(current).map_err(|_| BundleError::new("INPUT_UNAVAILABLE"))? {
        let entry = entry.map_err(|_| BundleError::new("INPUT_UNAVAILABLE"))?;
        let path = entry.path();
        let metadata =
            fs::symlink_metadata(&path).map_err(|_| BundleError::new("INPUT_UNAVAILABLE"))?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| BundleError::new("UNSAFE_PATH"))?;
        if relative
            .components()
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
        {
            return Err(BundleError::new("UNSAFE_PATH"));
        }
        let name = relative.to_string_lossy().replace('\\', "/");
        if name.is_empty() || name.starts_with('/') || name.contains("//") {
            return Err(BundleError::new("UNSAFE_PATH"));
        }
        if metadata.file_type().is_symlink() {
            return Err(BundleError::new("UNSAFE_PATH"));
        }
        if metadata.file_type().is_dir() {
            inventory.directories.insert(name);
            collect_candidate_entries(root, &path, inventory)?;
        } else if metadata.file_type().is_file() {
            let bytes = fs::read(&path).map_err(|_| BundleError::new("INPUT_UNAVAILABLE"))?;
            if inventory.files.insert(name, bytes).is_some() {
                return Err(BundleError::new("UNSAFE_PATH"));
            }
        } else {
            return Err(BundleError::new("UNSAFE_PATH"));
        }
    }
    Ok(())
}

fn build_source_seal_receipt(
    control: &crate::WriterControl,
    source: &SourceSnapshot,
    bundle: &BundleBuild,
    source_sealing_operation_id: &str,
) -> Result<crate::SourceSealReceipt, BundleError> {
    let binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    let source_control: crate::domain::ControlState =
        decode_row(&source.control, "HISTORY_INVALID")?;
    if source_control.run_state != "PAUSED"
        || source_control.last_pause_reason.as_deref()
            != Some(&format!("authority_seal:{source_sealing_operation_id}"))
        || source_control.writer_generation != control.writer_generation
        || semantic_digest(&source.state)? != source.semantic_hash
    {
        return Err(BundleError::new("DIGEST_MISMATCH"));
    }
    crate::SourceSealReceipt::new(
        binding.transfer_id.clone(),
        source_sealing_operation_id,
        binding.source_instance_id.clone(),
        binding.destination_instance_id.clone(),
        binding.branch_id.clone(),
        binding.offer_nonce.clone(),
        binding.source_generation,
        binding.target_generation,
        source_sealing_operation_id,
        source_control.run_epoch,
        source.head_seq,
        digest_ref(&source.semantic_hash),
        digest_ref(&source.history_hash),
        bundle.root_digest.clone(),
        crate::ProbeStatus::Paused,
    )
    .map_err(map_authority_error)
}

fn source_seal_payload(
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    source: &SourceSnapshot,
    seal: &crate::SourceSealReceipt,
) -> Value {
    json!({
        "source_sealed_operation_id": source_sealed_operation_id,
        "source_sealing_operation_id": source_sealing_operation_id,
        "source_db_sha256": source.source_db_sha256,
        "sealed_head": seal.sealed_head.to_string(),
        "run_epoch": seal.run_epoch.to_string(),
        "semantic_state_hash": seal.semantic_state_hash,
        "history_hash": seal.history_hash,
        "bundle_digest": seal.bundle_digest,
    })
}

fn ensure_source_snapshot_unchanged(
    source_db: &Path,
    source: &SourceSnapshot,
) -> Result<(), BundleError> {
    let registry_path = crate::storage::external_registry_path(source_db)
        .map_err(|_| BundleError::new("UNSAFE_PATH"))?;
    if capture_family(source_db, true)? != source.main_family
        || capture_family(&registry_path, false)? != source.registry_family
    {
        return Err(BundleError::new("SOURCE_FILE_FAMILY_CHANGED"));
    }
    Ok(())
}

fn verify_durable_source_sealed(
    registry: &AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    expected_seal: &crate::SourceSealReceipt,
    transition: &crate::TransitionReceipt,
) -> Result<crate::TransitionReceipt, BundleError> {
    let reader = SourceRegistryReader::public(registry);
    let control = reader.control()?;
    if control.state != AuthorityState::Sealed
        || control.destination_state != crate::DestinationState::Empty
    {
        return Err(BundleError::new("REGISTRY_STATE"));
    }
    let persisted = read_source_sealed_operation(
        &reader,
        source_sealed_operation_id,
        source_sealing_operation_id,
        &control,
    )?;
    if persisted.receipt != *expected_seal
        || persisted.request.evidence != Some(TransferEvidence::SourceSeal(expected_seal.clone()))
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("CORRUPT_STATE"))?;
    let expected_binding = binding
        .clone()
        .with_sealed_evidence(
            expected_seal.sealed_head,
            expected_seal.semantic_state_hash.clone(),
            expected_seal.history_hash.clone(),
            expected_seal.bundle_digest.clone(),
        )
        .map_err(map_authority_error)?;
    if binding != &expected_binding
        || transition.operation_id != source_sealed_operation_id
        || transition.request_digest != persisted.operation.request_digest
        || transition.phase != TransferPhase::SourceSealed
        || transition.writer_generation != control.writer_generation
        || transition.revision != control.revision
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    Ok(transition.clone())
}

fn transition_from_operation(
    operation_id: &str,
    operation: &crate::TransferOperationRecord,
) -> crate::TransitionReceipt {
    crate::TransitionReceipt {
        operation_id: operation_id.to_owned(),
        request_digest: operation.request_digest.clone(),
        phase: operation.phase,
        writer_generation: operation.writer_generation,
        revision: operation.revision,
    }
}

fn valid_local_operation_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn map_authority_error(error: crate::Error) -> BundleError {
    BundleError::new(error.code())
}

fn validate_managed_registry(
    registry: &AuthorityRegistry,
    source_sealing_operation_id: &str,
) -> Result<crate::WriterControl, BundleError> {
    let control = registry.read_control().map_err(map_authority_error)?;
    if control.state != AuthorityState::Sealing {
        return Err(BundleError::new("REGISTRY_STATE"));
    }
    let binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| BundleError::new("TRANSFER_MISMATCH"))?;
    if binding.source_instance_id != registry.key().device_instance_id()
        || binding.branch_id != registry.key().branch_id()
        || binding.source_generation != control.writer_generation
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    let operation = registry
        .read_operation(source_sealing_operation_id)
        .map_err(map_authority_error)?
        .ok_or_else(|| BundleError::new("REGISTRY_STATE"))?;
    if operation.phase != TransferPhase::SourceSealing
        || operation.writer_generation != control.writer_generation
        || operation.revision != control.revision
    {
        return Err(BundleError::new("TRANSFER_MISMATCH"));
    }
    Ok(control)
}

fn validate_options(options: &ExportOptions) -> Result<(), BundleError> {
    if options.profile != "WORLD_DATA"
        || options.producer_revision.len() != 40
        || !options
            .producer_revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(BundleError::new("ARGUMENT_ERROR"));
    }
    if options.source_db.as_os_str().is_empty() || options.output_dir.as_os_str().is_empty() {
        return Err(BundleError::new("ARGUMENT_ERROR"));
    }
    if options.output_dir.exists() {
        return Err(BundleError::new("OUTPUT_ALREADY_EXISTS"));
    }
    Ok(())
}

fn collect_source(options: &ExportOptions) -> Result<SourceSnapshot, BundleError> {
    collect_source_with_mode(options, SourceCollectionMode::Legacy)
}

fn collect_source_with_mode(
    options: &ExportOptions,
    mode: SourceCollectionMode<'_>,
) -> Result<SourceSnapshot, BundleError> {
    let registry_path = crate::storage::external_registry_path(&options.source_db)
        .map_err(|_| BundleError::new("UNSAFE_PATH"))?;
    let main_family = capture_family(&options.source_db, true)?;
    let registry_family = capture_family(&registry_path, false)?;
    let registry_present = !matches!(registry_family.members[0], FileState::Missing);

    let main_conn =
        Connection::open_with_flags(&options.source_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
    require_delete_journal(&main_conn)?;
    let registry_conn = if registry_present {
        let conn = Connection::open_with_flags(&registry_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
        require_delete_journal(&conn)?;
        Some(conn)
    } else {
        None
    };

    let snapshot = {
        let main_tx = main_conn
            .unchecked_transaction()
            .map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
        let registry_tx = registry_conn
            .as_ref()
            .map(|conn| {
                conn.unchecked_transaction()
                    .map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))
            })
            .transpose()?;
        collect_source_rows(
            &main_tx,
            registry_tx.as_ref(),
            &options.source_db,
            registry_present,
            &main_family,
            &registry_family,
            &mode,
        )?
    };

    drop(registry_conn);
    drop(main_conn);
    let after_main = capture_family(&options.source_db, true)?;
    let after_registry = capture_family(&registry_path, false)?;
    if after_main != snapshot.main_family || after_registry != snapshot.registry_family {
        return Err(BundleError::new("SOURCE_FILE_FAMILY_CHANGED"));
    }
    Ok(snapshot)
}

fn require_delete_journal(conn: &Connection) -> Result<(), BundleError> {
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
    }
    Ok(())
}

fn collect_source_rows(
    conn: &Connection,
    registry: Option<&rusqlite::Transaction<'_>>,
    source_path: &Path,
    registry_present: bool,
    main_family: &FileFamilySnapshot,
    registry_family: &FileFamilySnapshot,
    mode: &SourceCollectionMode<'_>,
) -> Result<SourceSnapshot, BundleError> {
    let table_names = read_table_names(conn)?;
    if !table_names.contains("meta") {
        return Err(BundleError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }
    let mut meta = read_meta_rows(conn)?;
    let schema = meta
        .get("schema_version")
        .ok_or_else(|| BundleError::new("UNSUPPORTED_SCHEMA_VERSION"))?;
    if schema != WORLD_SCHEMA {
        return Err(BundleError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }
    validate_source_meta(&mut meta, mode)?;
    require_exact_tables(&table_names, MAIN_TABLES)?;
    let tables = read_table_descriptors(conn, &table_names)?;

    let genesis = read_single_json_row(conn, "genesis", "id", "0", "HISTORY_INVALID")?;
    let projection = read_single_json_row(conn, "projection", "id", "0", "HISTORY_INVALID")?;
    let control = read_single_json_row(conn, "control", "id", "0", "HISTORY_INVALID")?;
    let state: crate::domain::WorldState = decode_row(&projection, "HISTORY_INVALID")?;
    let genesis_state: crate::domain::WorldState = decode_row(&genesis, "HISTORY_INVALID")?;
    if genesis_state.world_identity != state.world_identity {
        return Err(BundleError::new("HISTORY_INVALID"));
    }
    let control_state: crate::domain::ControlState = decode_row(&control, "HISTORY_INVALID")?;
    let events = read_event_rows(conn)?;
    let event_records = events
        .iter()
        .map(|event| decode_row(&event.raw, "HISTORY_INVALID"))
        .collect::<Result<Vec<crate::domain::EventRecord>, _>>()?;

    let mut mirror_rows = BTreeMap::new();
    for table in MIRROR_TABLES {
        mirror_rows.insert(
            (*table).to_owned(),
            read_json_rows(conn, table, "id", "MIRROR_MISMATCH")?,
        );
    }
    validate_mirror_bytes(&state, &mirror_rows)?;

    let semantic_hash = crate::storage::read_semantic_hash(conn)
        .map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    let branch_rows = read_json_rows(
        conn,
        "branch_registry",
        "branch_id",
        "UNSUPPORTED_BRANCH_PROFILE",
    )?;
    let branch = branch_rows
        .iter()
        .find(|row| row.key == state.world_identity.branch_id)
        .cloned()
        .ok_or_else(|| BundleError::new("BRANCH_LINEAGE_INCOMPLETE"))?;
    if branch_rows.len() != 1 {
        return Err(BundleError::new("UNSUPPORTED_BRANCH_PROFILE"));
    }
    let branch_record: crate::BranchRegistryRecord =
        decode_row(&branch, "BRANCH_LINEAGE_INCOMPLETE")?;
    validate_root_branch(&branch_record, &state, source_path)?;
    if !read_json_rows(
        conn,
        "branch_provenance",
        "id",
        "UNSUPPORTED_BRANCH_PROFILE",
    )?
    .is_empty()
    {
        return Err(BundleError::new("UNSUPPORTED_BRANCH_PROFILE"));
    }
    if !read_json_rows(conn, "branch_operations", "id", "UNKNOWN_CRITICAL_SECTION")?.is_empty() {
        return Err(BundleError::new("UNKNOWN_CRITICAL_SECTION"));
    }

    let checkpoints = read_json_rows(conn, "checkpoints", "id", "REFERENCE_CLOSURE_FAILED")?;
    let config_revision = read_single_json_row_optional(
        conn,
        "config_revisions",
        "id",
        "0",
        "PRIVACY_SCOPE_VIOLATION",
    )?;
    let config_commands =
        read_json_rows(conn, "config_commands", "id", "REFERENCE_CLOSURE_FAILED")?;
    let admin_drafts = read_json_rows(conn, "admin_drafts", "id", "REFERENCE_CLOSURE_FAILED")?;
    let admin_audits = read_json_rows(conn, "admin_audits", "id", "REFERENCE_CLOSURE_FAILED")?;
    if let Some(config) = config_revision.as_ref() {
        validate_config_privacy(config)?;
    }
    validate_history_and_references(
        &genesis_state,
        &state,
        &control_state,
        &events,
        &event_records,
        &checkpoints,
        &branch_record,
    )?;

    let (checked_state, checked_control) = crate::runtime::load_checked(conn)
        .map_err(|error| map_runtime_error(error.code(), "HISTORY_INVALID"))?;
    if checked_state != state || checked_control != control_state {
        return Err(BundleError::new("HISTORY_INVALID"));
    }
    let (replayed, history_hash, head_seq) = crate::runtime::replay_store(conn)
        .map_err(|error| map_runtime_error(error.code(), "HISTORY_INVALID"))?;
    if replayed != state || head_seq != control_state.head_seq {
        return Err(BundleError::new("HISTORY_INVALID"));
    }
    if control_state.run_state != "PAUSED" {
        return Err(BundleError::new("SOURCE_NOT_PAUSED"));
    }
    if let SourceCollectionMode::Managed(requirements) = mode {
        if state.world_identity.world_id != requirements.world_id
            || state.world_identity.branch_id != requirements.branch_id
        {
            return Err(BundleError::new("AUTHORITY_MISMATCH"));
        }
        if control_state.writer_generation != requirements.writer_generation {
            return Err(BundleError::new("STALE_EPOCH"));
        }
        let expected_marker = format!(
            "authority_seal:{}",
            requirements.source_sealing_operation_id
        );
        if control_state.last_pause_reason.as_deref() != Some(expected_marker.as_str()) {
            return Err(BundleError::new("TRANSFER_MISMATCH"));
        }
    }

    let registry_branch = if let Some(registry) = registry {
        Some(collect_registry_root(
            registry,
            &branch_record,
            source_path,
        )?)
    } else {
        None
    };
    if registry_present != registry_branch.is_some() {
        return Err(BundleError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }

    Ok(SourceSnapshot {
        source_db_sha256: regular_sha256(main_family)?,
        source_registry_sha256: regular_sha256_optional(registry_family),
        main_family: main_family.clone(),
        registry_family: registry_family.clone(),
        tables,
        meta,
        genesis,
        projection,
        control,
        events,
        mirror_rows,
        checkpoints,
        config_revision,
        config_commands,
        admin_drafts,
        admin_audits,
        branch,
        registry_branch,
        state,
        branch_record,
        semantic_hash,
        history_hash,
        head_seq,
    })
}

fn validate_source_meta(
    meta: &mut BTreeMap<String, String>,
    mode: &SourceCollectionMode<'_>,
) -> Result<(), BundleError> {
    match mode {
        SourceCollectionMode::Legacy => {
            if meta.keys().any(|key| key != "schema_version") {
                if meta.contains_key("wp3c_stage_seal") {
                    return Err(BundleError::new("UNSUPPORTED_BRANCH_PROFILE"));
                }
                return Err(BundleError::new("UNKNOWN_CRITICAL_SECTION"));
            }
        }
        SourceCollectionMode::Managed(requirements) => {
            let expected = BTreeSet::from([
                "schema_version".to_owned(),
                MANAGED_AUTHORITY_CONTRACT_KEY.to_owned(),
                MANAGED_AUTHORITY_DIGEST_KEY.to_owned(),
            ]);
            if meta.keys().cloned().collect::<BTreeSet<_>>() != expected {
                return Err(BundleError::new("UNKNOWN_CRITICAL_SECTION"));
            }
            if meta.get(MANAGED_AUTHORITY_CONTRACT_KEY).map(String::as_str)
                != Some(MANAGED_AUTHORITY_CONTRACT_VERSION)
                || meta.get(MANAGED_AUTHORITY_DIGEST_KEY).map(String::as_str)
                    != Some(requirements.authority_key_digest)
            {
                return Err(BundleError::new("AUTHORITY_MISMATCH"));
            }
            meta.retain(|key, _| key == "schema_version");
        }
    }
    Ok(())
}

fn validate_config_privacy(row: &JsonRow) -> Result<(), BundleError> {
    let config: crate::ConfigRevision = decode_row(row, "PRIVACY_SCOPE_VIOLATION")?;
    if !config.credential_ref_only {
        return Err(BundleError::new("SECRET_OR_CREDENTIAL_VALUE_DETECTED"));
    }
    if contains_secret_like_value(&row.value) {
        return Err(BundleError::new("SECRET_OR_CREDENTIAL_VALUE_DETECTED"));
    }
    Ok(())
}

fn contains_secret_like_value(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.iter().any(|(key, child)| {
            let key = key.to_ascii_lowercase();
            let key_is_sensitive = [
                "api_key",
                "apikey",
                "access_token",
                "bearer",
                "password",
                "private_key",
                "secret",
                "secret_key",
            ]
            .iter()
            .any(|marker| key.contains(marker));
            key_is_sensitive || contains_secret_like_value(child)
        }),
        Value::Array(items) => items.iter().any(contains_secret_like_value),
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            lower.contains("secret_sentinel")
                || lower.contains("private_sentinel")
                || lower.contains("-----begin ")
                || lower.starts_with("bearer ")
                || lower.starts_with("sk-")
                || lower.contains("password=")
                || lower.contains("api_key=")
        }
        _ => false,
    }
}

fn validate_history_and_references(
    genesis: &crate::domain::WorldState,
    state: &crate::domain::WorldState,
    control: &crate::domain::ControlState,
    rows: &[EventRow],
    events: &[crate::domain::EventRecord],
    checkpoint_rows: &[JsonRow],
    branch: &crate::BranchRegistryRecord,
) -> Result<(), BundleError> {
    if rows.len() != events.len() {
        return Err(BundleError::new("HISTORY_INVALID"));
    }
    if genesis.world_identity != state.world_identity
        || branch.world_id != state.world_identity.world_id
        || branch.branch_id != state.world_identity.branch_id
    {
        return Err(BundleError::new("BRANCH_LINEAGE_INCOMPLETE"));
    }

    let mut checkpoint_ids = BTreeSet::new();
    let mut checkpoints = Vec::new();
    for row in checkpoint_rows {
        let checkpoint: crate::CheckpointRecord = decode_row(row, "REFERENCE_CLOSURE_FAILED")?;
        if !checkpoint_ids.insert(checkpoint.checkpoint_id.clone()) {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
        checkpoints.push(checkpoint);
    }

    let mut known_events = BTreeSet::from([genesis.world_identity.genesis_event_id.clone()]);
    let mut event_by_seq = BTreeMap::new();
    let mut historical_task_ids = task_ids_for_state(genesis);
    let mut previous_hash = digest_serializable(genesis)?;
    let mut expected_seq = 1_u64;
    for (row, event) in rows.iter().zip(events) {
        let row_seq =
            crate::parse_counter(&row.seq).map_err(|_| BundleError::new("HISTORY_INVALID"))?;
        let row_time = crate::parse_counter(&row.sim_time_ms)
            .map_err(|_| BundleError::new("HISTORY_INVALID"))?;
        if row_seq != event.seq
            || row.event_id != event.event_id
            || row_time != event.sim_time_ms
            || row.prev_hash != event.prev_hash
            || row.post_hash != event.post_hash
            || event.seq != expected_seq
            || event.branch_id != state.world_identity.branch_id
            || event.sim_time_ms < genesis.sim_time_ms
            || event.applied_effects.sim_time_ms != event.sim_time_ms
            || event.prev_hash != previous_hash
            || event.post_hash != independent_event_digest(event)?
            || known_events.contains(&event.event_id)
        {
            return Err(BundleError::new("HISTORY_INVALID"));
        }
        if event
            .causal_parents
            .iter()
            .any(|parent| !known_events.contains(parent))
            || event.causal_parents.len()
                != event.causal_parents.iter().collect::<BTreeSet<_>>().len()
        {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
        known_events.insert(event.event_id.clone());
        event_by_seq.insert(event.seq, event.event_id.clone());
        historical_task_ids.extend(task_ids_for_state(&event.applied_effects));
        validate_state_references(
            &event.applied_effects,
            &known_events,
            &event_by_seq,
            &historical_task_ids,
            &checkpoint_ids,
        )?;
        previous_hash = event.post_hash.clone();
        expected_seq = expected_seq
            .checked_add(1)
            .ok_or_else(|| BundleError::new("HISTORY_INVALID"))?;
    }
    if control.head_seq != expected_seq.saturating_sub(1)
        || control.sim_time_ms != state.sim_time_ms
    {
        return Err(BundleError::new("HISTORY_INVALID"));
    }
    historical_task_ids.extend(task_ids_for_state(state));
    validate_state_references(
        state,
        &known_events,
        &event_by_seq,
        &historical_task_ids,
        &checkpoint_ids,
    )?;
    validate_state_references(
        genesis,
        &BTreeSet::from([genesis.world_identity.genesis_event_id.clone()]),
        &BTreeMap::new(),
        &historical_task_ids,
        &checkpoint_ids,
    )?;

    for checkpoint in checkpoints {
        if checkpoint.world_id != state.world_identity.world_id
            || checkpoint.branch_id != state.world_identity.branch_id
            || checkpoint.head_seq > control.head_seq
        {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
        let snapshot: crate::domain::WorldState =
            serde_json::from_value(checkpoint.state_snapshot.clone())
                .map_err(|_| BundleError::new("REFERENCE_CLOSURE_FAILED"))?;
        if snapshot.world_identity.world_id != checkpoint.world_id
            || snapshot.world_identity.branch_id != checkpoint.branch_id
            || snapshot.sim_time_ms != checkpoint.sim_time_ms
            || digest_serializable(&snapshot)? != checkpoint.source_state_digest
            || semantic_digest(&snapshot)? != checkpoint.semantic_hash
        {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
        let prefix_events = event_by_seq
            .iter()
            .filter(|(seq, _)| **seq <= checkpoint.head_seq)
            .map(|(_, id)| id.clone())
            .chain(std::iter::once(
                genesis.world_identity.genesis_event_id.clone(),
            ))
            .collect::<BTreeSet<_>>();
        let prefix_by_seq = event_by_seq
            .iter()
            .filter(|(seq, _)| **seq <= checkpoint.head_seq)
            .map(|(seq, id)| (*seq, id.clone()))
            .collect::<BTreeMap<_, _>>();
        validate_state_references(
            &snapshot,
            &prefix_events,
            &prefix_by_seq,
            &historical_task_ids,
            &checkpoint_ids,
        )?;
        let expected_history = if checkpoint.head_seq == 0 {
            digest_serializable(genesis)?
        } else {
            event_by_seq
                .get(&checkpoint.head_seq)
                .and_then(|id| events.iter().find(|event| &event.event_id == id))
                .map(|event| event.post_hash.clone())
                .ok_or_else(|| BundleError::new("REFERENCE_CLOSURE_FAILED"))?
        };
        if checkpoint.history_hash != expected_history {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
    }
    Ok(())
}

fn digest_serializable<T: Serialize>(value: &T) -> Result<String, BundleError> {
    let value = serde_json::to_value(value).map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    let bytes = crate::canonical_json(&value).map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    Ok(format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn semantic_digest(state: &crate::domain::WorldState) -> Result<String, BundleError> {
    let mut value = serde_json::to_value(state).map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    value["world_identity"]
        .as_object_mut()
        .ok_or_else(|| BundleError::new("DIGEST_MISMATCH"))?
        .remove("branch_id");
    let bytes = crate::canonical_json(&value).map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    Ok(format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn independent_event_digest(event: &crate::domain::EventRecord) -> Result<String, BundleError> {
    let mut copy = event.clone();
    copy.post_hash.clear();
    digest_serializable(&copy)
}

fn task_ids_for_state(state: &crate::domain::WorldState) -> BTreeSet<String> {
    state
        .scheduled_tasks
        .iter()
        .flat_map(|(key, task)| [key.clone(), task.task_id.clone()])
        .collect()
}

fn validate_state_references(
    state: &crate::domain::WorldState,
    event_ids: &BTreeSet<String>,
    event_by_seq: &BTreeMap<u64, String>,
    historical_task_ids: &BTreeSet<String>,
    checkpoint_ids: &BTreeSet<String>,
) -> Result<(), BundleError> {
    let receipt_ids = state
        .perception_receipts
        .iter()
        .flat_map(|(key, receipt)| [key.clone(), receipt.receipt_id.clone()])
        .collect::<BTreeSet<_>>();
    let summary_ids = state
        .summaries
        .iter()
        .flat_map(|(key, summary)| [key.clone(), summary.summary_id.clone()])
        .collect::<BTreeSet<_>>();
    let mut task_ids = task_ids_for_state(state);
    task_ids.extend(historical_task_ids.iter().cloned());
    let goal_ids = state
        .goals
        .iter()
        .flat_map(|(key, goal)| [key.clone(), goal.goal_id.clone()])
        .collect::<BTreeSet<_>>();
    let workflow_ids = state
        .action_workflows
        .iter()
        .flat_map(|(key, workflow)| [key.clone(), workflow.intent_id.clone()])
        .collect::<BTreeSet<_>>();
    let candidate_ids = state
        .frontier_admissions
        .iter()
        .flat_map(|(key, admission)| [key.clone(), admission.candidate_id.clone()])
        .collect::<BTreeSet<_>>();
    let frontier_ids = state
        .frontier_groups
        .iter()
        .flat_map(|(key, group)| [key.clone(), group.group_id.clone()])
        .collect::<BTreeSet<_>>();
    let opportunity_ids = state
        .decision_opportunities
        .iter()
        .flat_map(|(key, opportunity)| [key.clone(), opportunity.opportunity_id.clone()])
        .collect::<BTreeSet<_>>();
    let plan_ids = state
        .goal_plans
        .iter()
        .flat_map(|(key, plan)| [key.clone(), plan.plan_id.clone()])
        .collect::<BTreeSet<_>>();
    let belief_ids = state
        .beliefs
        .iter()
        .flat_map(|(key, belief)| [key.clone(), belief.record_id.clone()])
        .collect::<BTreeSet<_>>();
    let strategy_ids = state
        .strategies
        .iter()
        .flat_map(|(key, strategy)| [key.clone(), strategy.record_id.clone()])
        .collect::<BTreeSet<_>>();
    let observation_ids = state
        .observations
        .iter()
        .flat_map(|(key, observation)| [key.clone(), observation.observation_id.clone()])
        .collect::<BTreeSet<_>>();
    let action_step_ids = state
        .action_workflows
        .values()
        .flat_map(|workflow| {
            workflow
                .intent
                .steps
                .iter()
                .map(|step| step.step_id.clone())
        })
        .collect::<BTreeSet<_>>();
    let actor_ids = state
        .physical_state
        .actors
        .keys()
        .cloned()
        .chain(state.principals.keys().cloned())
        .chain(
            state
                .principals
                .values()
                .map(|principal| principal.actor_id.clone()),
        )
        .collect::<BTreeSet<_>>();

    for receipt in state.perception_receipts.values() {
        require_ref(event_ids, &receipt.source_event_ref)?;
    }
    for memory in state.memories.values() {
        for receipt_id in &memory.evidence_receipts {
            require_ref(&receipt_ids, receipt_id)?;
        }
    }
    for summary in state.summaries.values() {
        require_ref(event_ids, &summary.created_event_ref)?;
        for receipt_id in &summary.evidence_receipts {
            require_ref(&receipt_ids, receipt_id)?;
        }
        for summary_id in &summary.supersedes {
            require_ref(&summary_ids, summary_id)?;
        }
    }
    for belief in state.beliefs.values() {
        for receipt_id in &belief.evidence_receipts {
            require_ref(&receipt_ids, receipt_id)?;
        }
        for record_id in &belief.supersedes {
            require_ref(&belief_ids, record_id)?;
        }
    }
    for strategy in state.strategies.values() {
        for receipt_id in &strategy.evidence_receipts {
            require_ref(&receipt_ids, receipt_id)?;
        }
        for record_id in &strategy.supersedes {
            require_ref(&strategy_ids, record_id)?;
        }
    }
    for audit in state.interpretations.values() {
        require_ref(event_ids, &audit.event_id)?;
        for receipt_id in &audit.evidence_receipts {
            require_ref(&receipt_ids, receipt_id)?;
        }
    }
    for job in state.mind_obligations.values() {
        for receipt_id in &job.trigger_receipts {
            require_ref(&receipt_ids, receipt_id)?;
        }
        if let Some(event_id) = job.accepted_event_ref.as_ref() {
            require_ref(event_ids, event_id)?;
        }
        if let Some(event_id) = job.cancellation_event_ref.as_ref() {
            require_ref(event_ids, event_id)?;
        }
    }
    for task in state.scheduled_tasks.values() {
        if let Some(goal_id) = task.goal_id.as_ref() {
            require_ref(&goal_ids, goal_id)?;
        }
        for dependency_id in &task.dependency_ids {
            require_ref(&task_ids, dependency_id)?;
        }
        if let Some(intent_id) = task.action_intent_id.as_ref() {
            require_ref(&workflow_ids, intent_id)?;
        }
        if let Some(step_id) = task.action_step_id.as_ref() {
            require_ref(&action_step_ids, step_id)?;
        }
    }
    for cancellation in state.cancelled_tasks.values() {
        require_ref(&task_ids, &cancellation.cause_task_id)?;
        require_ref(event_ids, &cancellation.cancellation_event_ref)?;
    }
    for action in state.inflight_actions.values() {
        require_ref(&task_ids, &action.task_id)?;
        require_ref(event_ids, &action.start_event_id)?;
    }
    for observation in state.observations.values() {
        if !observation.observer_id.is_empty() {
            require_ref(&actor_ids, &observation.observer_id)?;
        }
        for receipt_id in &observation.source_receipts {
            let receipt = state
                .perception_receipts
                .get(receipt_id)
                .ok_or_else(|| BundleError::new("REFERENCE_CLOSURE_FAILED"))?;
            if receipt.observer_id != observation.observer_id {
                return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
            }
        }
        for event_id in &observation.source_event_refs {
            require_ref(event_ids, event_id)?;
        }
    }
    for barrier in state.response_barriers.values() {
        if !barrier.observation_id.is_empty() {
            require_ref(&observation_ids, &barrier.observation_id)?;
        }
        if !barrier.blocked_task_id.is_empty() {
            require_ref(&task_ids, &barrier.blocked_task_id)?;
        }
        if !barrier.created_event_ref.is_empty() {
            require_ref(event_ids, &barrier.created_event_ref)?;
        }
        if let Some(event_id) = barrier.resolved_event_ref.as_ref() {
            require_ref(event_ids, event_id)?;
        }
    }
    for result in state.accepted_command_results.values() {
        let event_id = event_by_seq
            .get(&result.event_seq)
            .ok_or_else(|| BundleError::new("REFERENCE_CLOSURE_FAILED"))?;
        if event_id != &result.event_id {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
        require_ref(event_ids, &result.event_id)?;
        if let Some(task_id) = result.task_id.as_ref() {
            require_ref(&task_ids, task_id)?;
        }
    }
    for workflow in state.action_workflows.values() {
        if let Some(task_id) = workflow.pending_task_id.as_ref() {
            require_ref(&task_ids, task_id)?;
        }
        if let Some(candidate_id) = workflow.pending_candidate_id.as_ref() {
            require_ref(&candidate_ids, candidate_id)?;
        }
        let step_ids = workflow
            .intent
            .steps
            .iter()
            .map(|step| step.step_id.clone())
            .collect::<BTreeSet<_>>();
        if step_ids.len() != workflow.intent.steps.len() {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
        for step in &workflow.intent.steps {
            for dependency in &step.depends_on {
                require_ref(&step_ids, dependency)?;
            }
        }
    }
    for admission in state.frontier_admissions.values() {
        if let Some(task_id) = admission.task_id.as_ref() {
            require_ref(&task_ids, task_id)?;
        }
        if let Some(workflow_id) = admission.workflow_id.as_ref() {
            require_ref(&workflow_ids, workflow_id)?;
        }
        if let Some(step_id) = admission.action_step_id.as_ref() {
            require_ref(&action_step_ids, step_id)?;
        }
        if let Some(frontier_id) = admission.frontier_id.as_ref() {
            require_ref(&frontier_ids, frontier_id)?;
        }
        if let Some(event_id) = admission.settled_event_id.as_ref() {
            require_ref(event_ids, event_id)?;
        }
    }
    for group in state.frontier_groups.values() {
        let mut members = BTreeSet::new();
        for candidate_id in &group.member_candidate_ids {
            if !members.insert(candidate_id.clone()) {
                return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
            }
            require_ref(&candidate_ids, candidate_id)?;
        }
        for candidate_id in &group.ordered_candidate_ids {
            require_ref(&members, candidate_id)?;
        }
        for event_id in group.event_ids.values() {
            require_ref(event_ids, event_id)?;
        }
    }
    for fairness in state.actor_fairness.values() {
        require_ref(&actor_ids, &fairness.actor_id)?;
    }
    for progress in state.goal_progress.values() {
        require_ref(&goal_ids, &progress.goal_id)?;
        for event_id in &progress.evidence_event_ids {
            require_ref(event_ids, event_id)?;
        }
    }
    for opportunity in state.decision_opportunities.values() {
        require_ref(&goal_ids, &opportunity.goal_id)?;
        for trigger in &opportunity.trigger_refs {
            require_any_ref(event_ids, &receipt_ids, trigger)?;
        }
        if !opportunity.created_event_ref.is_empty() {
            require_ref(event_ids, &opportunity.created_event_ref)?;
        }
    }
    for plan in state.goal_plans.values() {
        require_ref(&goal_ids, &plan.goal_id)?;
        require_ref(&opportunity_ids, &plan.source_opportunity)?;
        if let Some(event_id) = plan.failure_event_ref.as_ref() {
            require_ref(event_ids, event_id)?;
        }
        if let Some(plan_id) = plan.supersedes_plan_id.as_ref() {
            require_ref(&plan_ids, plan_id)?;
        }
        for step_id in &plan.steps {
            require_any_ref(&task_ids, &action_step_ids, step_id)?;
        }
    }
    for audit in state.replan_audits.values() {
        require_ref(&plan_ids, &audit.old_plan_id)?;
        require_any_ref(event_ids, &receipt_ids, &audit.trigger_ref)?;
        for receipt_id in &audit.observed_by_actor_receipt_ids {
            require_ref(&receipt_ids, receipt_id)?;
        }
        for step_id in &audit.invalidated_step_ids {
            require_any_ref(&task_ids, &action_step_ids, step_id)?;
        }
        if let Some(plan_id) = audit.proposed_plan_id.as_ref() {
            require_ref(&plan_ids, plan_id)?;
        }
    }
    for origin in state.experiment_fork_origins.values() {
        require_ref(checkpoint_ids, &origin.checkpoint_id)?;
        if origin.source_world != state.world_identity.world_id
            || origin.source_branch != state.world_identity.branch_id
            || origin.branch_id != state.world_identity.branch_id
        {
            return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
        }
    }
    Ok(())
}

fn require_ref(set: &BTreeSet<String>, value: &str) -> Result<(), BundleError> {
    if value.is_empty() || !set.contains(value) {
        return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
    }
    Ok(())
}

fn require_any_ref(
    left: &BTreeSet<String>,
    right: &BTreeSet<String>,
    value: &str,
) -> Result<(), BundleError> {
    if value.is_empty() || (!left.contains(value) && !right.contains(value)) {
        return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
    }
    Ok(())
}

struct ObjectStore {
    objects: BTreeMap<String, Vec<u8>>,
}

impl ObjectStore {
    fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
        }
    }

    fn add(&mut self, bytes: &[u8]) -> Result<String, BundleError> {
        let hex = format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)));
        if let Some(existing) = self.objects.get(&hex) {
            if existing.as_slice() != bytes {
                return Err(BundleError::new("DIGEST_MISMATCH"));
            }
        } else {
            self.objects.insert(hex.clone(), bytes.to_vec());
        }
        Ok(format!("sha256:{hex}"))
    }
}

struct SectionOutput {
    path: String,
    role: String,
    privacy: String,
    bytes: Vec<u8>,
    digest: String,
}

impl SectionOutput {
    fn descriptor(&self) -> Value {
        json!({
            "path": self.path,
            "role": self.role,
            "schema_version": BUNDLE_SCHEMA,
            "encoding": "canonical-json",
            "critical": true,
            "privacy": self.privacy,
            "byte_length": self.bytes.len().to_string(),
            "digest": self.digest,
        })
    }
}

struct BundleBuild {
    objects: ObjectStore,
    sections: Vec<SectionOutput>,
    manifest_bytes: Vec<u8>,
    snapshot_id: String,
    root_digest: String,
    data_portability: String,
    resource_closure_status: String,
}

fn build_bundle(
    source: &SourceSnapshot,
    options: &ExportOptions,
) -> Result<BundleBuild, BundleError> {
    let mut objects = ObjectStore::new();
    let genesis_object = objects.add(&source.genesis.bytes)?;
    let projection_object = objects.add(&source.projection.bytes)?;
    let control_object = objects.add(&source.control.bytes)?;
    let main_branch = sanitized_branch(&source.branch_record);
    let branch_object = objects.add(&canonical_value_bytes(&main_branch)?)?;
    let registry_branch = source
        .registry_branch
        .as_ref()
        .map(|row| sanitized_branch_value(&row.value));
    let registry_object = registry_branch
        .as_ref()
        .map(|value| objects.add(&canonical_value_bytes(value)?))
        .transpose()?;

    let event_objects = source
        .events
        .iter()
        .map(|event| objects.add(&event.raw.bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let checkpoint_objects = source
        .checkpoints
        .iter()
        .map(|row| objects.add(&row.bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let config_object = source
        .config_revision
        .as_ref()
        .map(|row| objects.add(&row.bytes))
        .transpose()?;
    // Preserve the caller's idempotency key as well as the exact durable JSON.
    // The record digest is not a substitute for config_commands.id.
    let config_command_objects = source
        .config_commands
        .iter()
        .map(|row| {
            if row.key.is_empty() || !row.key.is_ascii() || row.key.len() > 128 {
                return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
            }
            if contains_secret_like_value(&Value::String(row.key.clone())) {
                return Err(BundleError::new("SECRET_OR_CREDENTIAL_VALUE_DETECTED"));
            }
            let record_json = std::str::from_utf8(&row.bytes)
                .map_err(|_| BundleError::new("REFERENCE_CLOSURE_FAILED"))?;
            objects.add(&canonical_value_bytes(&json!({
                "kind": "config-command-keyed-v1",
                "command_id": row.key,
                "record_json": record_json,
            }))?)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let admin_draft_objects = source
        .admin_drafts
        .iter()
        .map(|row| objects.add(&row.bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let admin_audit_objects = source
        .admin_audits
        .iter()
        .map(|row| objects.add(&row.bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let mut mirror_objects = BTreeMap::new();
    for (table, rows) in &source.mirror_rows {
        mirror_objects.insert(
            table.clone(),
            rows.iter()
                .map(|row| objects.add(&row.bytes))
                .collect::<Result<Vec<_>, _>>()?,
        );
    }

    validate_resource_paths(&source.state, &options.source_db)?;
    let resource_closure_status = if source.state.resource_manifest.is_empty() {
        "EMPTY_CLOSED"
    } else {
        "UNRESOLVED"
    }
    .to_owned();
    let data_portability = if source.state.resource_manifest.is_empty() {
        "DATA_PORTABLE_CANDIDATE"
    } else {
        "NOT_FULL_PORTABLE"
    }
    .to_owned();

    let versions = serde_json::to_value(&source.state.versions)
        .map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
    let snapshot_input = json!({
        "world_id": source.state.world_identity.world_id,
        "branch_id": source.state.world_identity.branch_id,
        "event_head_seq": source.head_seq.to_string(),
        "event_head_digest": digest_ref(&source.history_hash),
        "source_db_sha256": source.source_db_sha256,
        "source_registry_sha256": source
            .source_registry_sha256
            .clone()
            .unwrap_or_else(|| ABSENT_REGISTRY.to_owned()),
    });
    let snapshot_id = canonical_digest(&snapshot_input)?;

    let minds_references = typed_references(
        &source.projection.value,
        &projection_object,
        None,
        &source.control.value,
        &[
            ("memories", "projection", "/memories"),
            ("summaries", "projection", "/summaries"),
            ("beliefs", "projection", "/beliefs"),
            ("relationships", "projection", "/relationships"),
            ("affect", "projection", "/affect"),
            ("personality", "projection", "/personality"),
            ("interpretations", "projection", "/interpretations"),
            ("goals", "projection", "/goals"),
            ("plans", "projection", "/plans"),
            ("strategies", "projection", "/strategies"),
        ],
    )?;
    let mind_jobs_references = typed_references(
        &source.projection.value,
        &projection_object,
        Some(&control_object),
        &source.control.value,
        &[
            ("mind_obligations", "projection", "/mind_obligations"),
            ("mind_attempts", "control", "/mind_attempts"),
            ("mind_rejection_counts", "control", "/mind_rejection_counts"),
            ("next_mind_attempt_seq", "control", "/next_mind_attempt_seq"),
        ],
    )?;
    let observations_references = typed_references(
        &source.projection.value,
        &projection_object,
        None,
        &source.control.value,
        &[
            ("perception_receipts", "projection", "/perception_receipts"),
            ("observations", "projection", "/observations"),
            ("response_barriers", "projection", "/response_barriers"),
        ],
    )?;
    let scheduler_references = typed_references(
        &source.projection.value,
        &projection_object,
        Some(&control_object),
        &source.control.value,
        &[
            ("scheduled_tasks", "projection", "/scheduled_tasks"),
            ("cancelled_tasks", "projection", "/cancelled_tasks"),
            ("action_workflows", "projection", "/action_workflows"),
            ("inflight_actions", "projection", "/inflight_actions"),
            ("a3_admissions", "projection", "/a3_admissions"),
            ("a3_frontier_groups", "projection", "/a3_frontier_groups"),
            ("a3_actor_fairness", "projection", "/a3_actor_fairness"),
            ("a3_progress_budget", "projection", "/a3_progress_budget"),
            ("b_goal_progress", "projection", "/b_goal_progress"),
            ("b_opportunities", "projection", "/b_opportunities"),
            ("b_goal_plans", "projection", "/b_goal_plans"),
            ("b_replan_audits", "projection", "/b_replan_audits"),
            ("b_fork_origins", "projection", "/b_fork_origins"),
            ("control_attempts", "control", "/attempts"),
        ],
    )?;
    let resources_references = typed_references(
        &source.projection.value,
        &projection_object,
        None,
        &source.control.value,
        &[
            ("physical_items", "projection", "/physical_state/items"),
            ("resource_manifest", "projection", "/resource_manifest"),
        ],
    )?;
    let recovery_references = typed_references(
        &source.projection.value,
        &projection_object,
        Some(&control_object),
        &source.control.value,
        &[
            ("rng_state", "projection", "/rng_state"),
            (
                "accepted_command_results",
                "projection",
                "/accepted_command_results",
            ),
            ("outbox_obligations", "projection", "/outbox_obligations"),
            ("run_epoch", "control", "/run_epoch"),
            ("writer_generation", "control", "/writer_generation"),
            ("run_state", "control", "/run_state"),
            ("writer_state", "control", "/writer_state"),
            ("head_seq", "control", "/head_seq"),
            ("sim_time_ms", "control", "/sim_time_ms"),
            ("attempts", "control", "/attempts"),
        ],
    )?;

    let mut sections = Vec::new();
    sections.push(make_section(
        "sections/01_identity.json",
        "identity",
        "R",
        json!({
            "section": "01_identity",
            "identity": {
                "world_id": source.state.world_identity.world_id,
                "branch_id": source.state.world_identity.branch_id,
                "genesis_event_id": source.state.world_identity.genesis_event_id,
                "schema_version": source.meta["schema_version"],
            },
            "versions": versions,
            "genesis_object": genesis_object,
            "projection_object": projection_object,
            "source": {
                "producer_revision": options.producer_revision,
                "producer_kind": "realworld-r1-wp3c",
                "source_db_sha256": source.source_db_sha256,
                "source_registry_sha256": source.source_registry_sha256,
            },
            "capture": {
                "snapshot_id": snapshot_id,
                "head_seq": source.head_seq.to_string(),
                "sim_time_ms": source.state.sim_time_ms.to_string(),
            },
        }),
    )?);

    let event_headers = source
        .events
        .iter()
        .zip(event_objects.iter())
        .map(|(event, object)| {
            json!({
                "seq": event.seq,
                "event_id": event.event_id,
                "sim_time_ms": event.sim_time_ms,
                "prev_hash": digest_ref(&event.prev_hash),
                "post_hash": digest_ref(&event.post_hash),
                "object": object,
            })
        })
        .collect::<Vec<_>>();
    sections.push(make_section(
        "sections/02_history.json",
        "history",
        "R",
        json!({
            "section": "02_history",
            "genesis_object": genesis_object,
            "projection_object": projection_object,
            "physical_state_pointers": pointer_map(&[
                ("actors", "/physical_state/actors"),
                ("locations", "/physical_state/locations"),
                ("archive_door_locked", "/physical_state/archive_door_locked"),
            ]),
            "world_state_pointers": pointer_map(&[
                ("world_facts", "/world_facts"),
                ("principals", "/principals"),
            ]),
            "events": event_headers,
            "checkpoints": checkpoint_objects,
            "replay": {
                "history_hash": digest_ref(&source.history_hash),
                "head_seq": source.head_seq.to_string(),
            },
        }),
    )?);

    let registry_version = if source.registry_branch.is_some() {
        REGISTRY_SCHEMA.to_owned()
    } else {
        ABSENT_REGISTRY.to_owned()
    };
    sections.push(make_section(
        "sections/03_lineage.json",
        "lineage",
        "R",
        json!({
            "section": "03_lineage",
            "main_branch_object": branch_object,
            "main_branch": main_branch,
            "source_raw_sha256": raw_digest_ref(&source.branch.bytes),
            "source_raw_retained": false,
            "transform": "branch_path_to_logical_ref",
            "external_registry": match (&registry_object, &registry_branch, &source.registry_branch) {
                (Some(object), Some(branch), Some(row)) => json!({
                    "registry_version": REGISTRY_SCHEMA,
                    "branch_object": object,
                    "branch": branch,
                    "source_raw_sha256": raw_digest_ref(&row.bytes),
                    "source_raw_retained": false,
                    "transform": "branch_path_to_logical_ref",
                }),
                _ => json!({
                    "registry_version": ABSENT_REGISTRY,
                    "branch_object": Value::Null,
                    "branch": Value::Null,
                }),
            },
            "config_revision_object": config_object,
            "config_command_objects": config_command_objects,
            "admin_draft_objects": admin_draft_objects,
            "admin_audit_objects": admin_audit_objects,
            "branch_ref": format!("branch://{}", source.state.world_identity.branch_id),
        }),
    )?);

    sections.push(make_section(
        "sections/04_minds.json",
        "minds",
        "N",
        json!({
            "section": "04_minds",
            "projection_object": projection_object,
            "references": minds_references,
            "scope": "restricted-npc-private-preserved",
        }),
    )?);
    sections.push(make_section(
        "sections/05_mind_jobs.json",
        "mind_jobs",
        "N",
        json!({
            "section": "05_mind_jobs",
            "projection_object": projection_object,
            "control_object": control_object,
            "references": mind_jobs_references,
            "mirror_objects": mirror_objects.get("mind_jobs").cloned().unwrap_or_default(),
        }),
    )?);
    sections.push(make_section(
        "sections/06_observations.json",
        "observations",
        "N",
        json!({
            "section": "06_observations",
            "projection_object": projection_object,
            "references": observations_references,
            "mirror_objects": mirror_objects.get("receipts").cloned().unwrap_or_default(),
        }),
    )?);
    sections.push(make_section(
        "sections/07_scheduler.json",
        "scheduler",
        "R",
        json!({
            "section": "07_scheduler",
            "projection_object": projection_object,
            "control_object": control_object,
            "references": scheduler_references,
            "mirror_objects": {
                "tasks": mirror_objects.get("tasks").cloned().unwrap_or_default(),
                "cancelled_tasks": mirror_objects.get("cancelled_tasks").cloned().unwrap_or_default(),
                "action_workflows": mirror_objects.get("action_workflows").cloned().unwrap_or_default(),
                "action_candidates": mirror_objects.get("action_candidates").cloned().unwrap_or_default(),
                "frontier_groups": mirror_objects.get("frontier_groups").cloned().unwrap_or_default(),
                "actor_fairness": mirror_objects.get("actor_fairness").cloned().unwrap_or_default(),
            },
        }),
    )?);

    let resources = source
        .state
        .resource_manifest
        .iter()
        .map(|(key, entry)| {
            json!({
                "key": key,
                "resource_id": entry.resource_id,
                "kind": entry.kind,
                "path_scope": entry.path_scope,
                "license_status": entry.license_status,
            })
        })
        .collect::<Vec<_>>();
    sections.push(make_section(
        "sections/08_resources.json",
        "resources",
        "R",
        json!({
            "section": "08_resources",
            "projection_object": projection_object,
            "references": resources_references,
            "resource_manifest": resources,
            "resource_closure_status": resource_closure_status,
            "data_portability": data_portability,
        }),
    )?);
    sections.push(make_section(
        "sections/09_recovery.json",
        "recovery",
        "R",
        json!({
            "section": "09_recovery",
            "projection_object": projection_object,
            "control_object": control_object,
            "references": recovery_references,
            "mirror_objects": {
                "idempotency": mirror_objects.get("idempotency").cloned().unwrap_or_default(),
                "outbox": mirror_objects.get("outbox").cloned().unwrap_or_default(),
            },
            "process_resumability": "NOT_CLAIMED",
            "writer_ownership": "NOT_GRANTED",
        }),
    )?);

    let schema_inventory = source
        .tables
        .iter()
        .map(|table| {
            json!({
                "name": table.name,
                "columns": table.columns.iter().map(|column| json!({
                    "ordinal": column.ordinal.to_string(),
                    "name": column.name,
                    "declared_type": column.declared_type,
                    "not_null": column.not_null,
                    "primary_key_ordinal": column.primary_key_ordinal.to_string(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    sections.push(make_section(
        "sections/10_integrity.json",
        "integrity",
        "R",
        json!({
            "section": "10_integrity",
            "schema_inventory": schema_inventory,
            "source": {
                "producer_revision": options.producer_revision,
                "source_db_sha256": source.source_db_sha256,
                "source_registry_sha256": source.source_registry_sha256,
                "main_file_family": family_value(&source.main_family),
                "registry_file_family": family_value(&source.registry_family),
            },
            "digests": {
                "genesis": genesis_object,
                "projection": projection_object,
                "control": control_object,
                "semantic_hash": digest_ref(&source.semantic_hash),
                "history_hash": digest_ref(&source.history_hash),
            },
            "verification": {
                "load_checked": "PASS",
                "replay_store": "PASS",
                "mirrors": "PASS",
                "reference_closure": "PASS",
                "source_paused": true,
            },
            "capabilities_required": capabilities(),
        }),
    )?);

    let section_descriptors = sections
        .iter()
        .map(SectionOutput::descriptor)
        .collect::<Vec<_>>();
    let manifest_core = json!({
        "format_version": BUNDLE_SCHEMA,
        "profile": options.profile,
        "world_id": source.state.world_identity.world_id,
        "branch_id": source.state.world_identity.branch_id,
        "snapshot_id": snapshot_id,
        "pause_fence_id": Value::Null,
        "source": {
            "producer_revision": options.producer_revision,
            "producer_kind": "realworld-r1-wp3c",
            "source_db_sha256": source.source_db_sha256,
            "source_registry_sha256": source.source_registry_sha256,
        },
        "versions": {
            "world_schema": WORLD_SCHEMA,
            "bundle_schema": BUNDLE_SCHEMA,
            "registry_version": registry_version,
            "ownership_protocol": "rw.transfer/0.1-draft",
        },
        "capabilities_required": capabilities(),
        "closure": {
            "event_head_seq": source.head_seq.to_string(),
            "event_head_digest": digest_ref(&source.history_hash),
            "snapshot_sim_time_ms": source.state.sim_time_ms.to_string(),
        },
        "data_portability": data_portability,
        "process_resumability": "NOT_CLAIMED",
        "writer_ownership": "NOT_GRANTED",
        "sections": section_descriptors,
    });
    let root_digest = canonical_digest(&manifest_core)?;
    let manifest = json!({
        "manifest_core": manifest_core,
        "root_digest": root_digest,
    });
    let manifest_bytes =
        crate::canonical_json(&manifest).map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    Ok(BundleBuild {
        objects,
        sections,
        manifest_bytes,
        snapshot_id,
        root_digest,
        data_portability,
        resource_closure_status,
    })
}

fn verify_bundle_build(bundle: &BundleBuild) -> Result<(), BundleError> {
    let manifest: Value = serde_json::from_slice(&bundle.manifest_bytes)
        .map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    let manifest_core = manifest
        .get("manifest_core")
        .ok_or_else(|| BundleError::new("DIGEST_MISMATCH"))?;
    let root_digest = manifest
        .get("root_digest")
        .and_then(Value::as_str)
        .ok_or_else(|| BundleError::new("DIGEST_MISMATCH"))?;
    if canonical_digest(manifest_core)? != root_digest || root_digest != bundle.root_digest {
        return Err(BundleError::new("DIGEST_MISMATCH"));
    }
    for (hex, bytes) in &bundle.objects.objects {
        if format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))) != *hex {
            return Err(BundleError::new("DIGEST_MISMATCH"));
        }
    }
    for section in &bundle.sections {
        if format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(&section.bytes))
        ) != section.digest
        {
            return Err(BundleError::new("DIGEST_MISMATCH"));
        }
    }
    Ok(())
}

fn validate_managed_bundle_privacy(
    bundle: &BundleBuild,
    authority_key_digest: &str,
) -> Result<(), BundleError> {
    let forbidden = [
        MANAGED_AUTHORITY_CONTRACT_KEY,
        MANAGED_AUTHORITY_DIGEST_KEY,
        authority_key_digest,
    ];
    let contains_forbidden = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        forbidden.iter().any(|value| text.contains(value))
    };
    if contains_forbidden(&bundle.manifest_bytes)
        || bundle
            .sections
            .iter()
            .any(|section| contains_forbidden(&section.bytes))
        || bundle
            .objects
            .objects
            .values()
            .any(|bytes| contains_forbidden(bytes))
    {
        return Err(BundleError::new("AUTHORITY_METADATA_LEAK"));
    }
    Ok(())
}

fn make_section(
    path: &str,
    role: &str,
    privacy: &str,
    value: Value,
) -> Result<SectionOutput, BundleError> {
    let bytes = crate::canonical_json(&value).map_err(|_| BundleError::new("DIGEST_MISMATCH"))?;
    let digest = format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes)));
    Ok(SectionOutput {
        path: path.to_owned(),
        role: role.to_owned(),
        privacy: privacy.to_owned(),
        bytes,
        digest,
    })
}

fn pointer_map(values: &[(&str, &str)]) -> BTreeMap<String, String> {
    values
        .iter()
        .map(|(key, pointer)| ((*key).to_owned(), (*pointer).to_owned()))
        .collect()
}

fn typed_references(
    projection: &Value,
    projection_object: &str,
    control_object: Option<&str>,
    control: &Value,
    specs: &[(&str, &str, &str)],
) -> Result<Vec<Value>, BundleError> {
    let mut references = Vec::with_capacity(specs.len());
    for (field, source, pointer) in specs {
        let (object, value) = match *source {
            "projection" => (projection_object, projection),
            "control" => (
                control_object.ok_or_else(|| BundleError::new("REFERENCE_CLOSURE_FAILED"))?,
                control,
            ),
            _ => return Err(BundleError::new("REFERENCE_CLOSURE_FAILED")),
        };
        let mut reference = json!({
            "field": field,
            "source": source,
            "object": object,
        });
        match json_pointer_get(value, pointer)? {
            Some(_) => {
                reference["pointer"] = Value::String((*pointer).to_owned());
                reference["presence"] = Value::String("PRESENT".to_owned());
            }
            None => {
                let default_semantics = optional_reference_default(field)
                    .ok_or_else(|| BundleError::new("REFERENCE_CLOSURE_FAILED"))?;
                reference["pointer"] = Value::Null;
                reference["presence"] = Value::String("ABSENT_OPTIONAL".to_owned());
                reference["default_semantics"] = Value::String(default_semantics.to_owned());
            }
        }
        references.push(reference);
    }
    references.sort_by(|left, right| left["field"].as_str().cmp(&right["field"].as_str()));
    Ok(references)
}

fn optional_reference_default(field: &str) -> Option<&'static str> {
    match field {
        "summaries" | "cancelled_tasks" | "action_workflows" | "a3_admissions"
        | "a3_frontier_groups" | "a3_actor_fairness" | "b_goal_progress" | "b_opportunities"
        | "b_goal_plans" | "b_replan_audits" | "b_fork_origins" => Some("EMPTY_MAP"),
        "a3_progress_budget" => Some("NONE"),
        _ => None,
    }
}

fn json_pointer_get<'a>(root: &'a Value, pointer: &str) -> Result<Option<&'a Value>, BundleError> {
    if pointer.is_empty() {
        return Ok(Some(root));
    }
    if !pointer.starts_with('/') {
        return Err(BundleError::new("REFERENCE_CLOSURE_FAILED"));
    }
    let mut current = root;
    for raw_token in pointer[1..].split('/') {
        let mut token = String::with_capacity(raw_token.len());
        let mut chars = raw_token.chars();
        while let Some(character) = chars.next() {
            if character != '~' {
                token.push(character);
                continue;
            }
            match chars.next() {
                Some('0') => token.push('~'),
                Some('1') => token.push('/'),
                _ => return Err(BundleError::new("REFERENCE_CLOSURE_FAILED")),
            }
        }
        current = match current {
            Value::Object(object) => match object.get(&token) {
                Some(value) => value,
                None => return Ok(None),
            },
            Value::Array(array) => {
                let index = token
                    .parse::<usize>()
                    .map_err(|_| BundleError::new("REFERENCE_CLOSURE_FAILED"))?;
                match array.get(index) {
                    Some(value) => value,
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
    }
    Ok(Some(current))
}

fn capabilities() -> Vec<String> {
    [
        "branch.lineage.verify",
        "history.read",
        "mind.private.preserve",
        "resource.manifest.read",
        "source.schema.wp3c",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn digest_ref(value: &str) -> String {
    if value.starts_with("sha256:") {
        value.to_owned()
    } else {
        format!("sha256:{value}")
    }
}

fn raw_digest_ref(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn canonical_value_bytes(value: &Value) -> Result<Vec<u8>, BundleError> {
    crate::canonical_json(value).map_err(|_| BundleError::new("DIGEST_MISMATCH"))
}

fn sanitized_branch(record: &crate::BranchRegistryRecord) -> Value {
    json!({
        "branch_id": record.branch_id,
        "world_id": record.world_id,
        "parent_branch_id": record.parent_branch_id,
        "checkpoint_id": record.checkpoint_id,
        "status": record.status,
        "branch_ref": format!("branch://{}", record.branch_id),
        "writer_generation": record.writer_generation.to_string(),
        "run_epoch": record.run_epoch.to_string(),
        "operation_id": record.operation_id,
        "provenance_digest": record.provenance_digest,
    })
}

fn sanitized_branch_value(value: &Value) -> Value {
    let branch_id = value["branch_id"].as_str().unwrap_or_default();
    json!({
        "branch_id": branch_id,
        "world_id": value["world_id"],
        "parent_branch_id": value["parent_branch_id"],
        "checkpoint_id": value["checkpoint_id"],
        "status": value["status"],
        "branch_ref": format!("branch://{branch_id}"),
        "writer_generation": value["writer_generation"],
        "run_epoch": value["run_epoch"],
        "operation_id": value["operation_id"],
        "provenance_digest": value["provenance_digest"],
    })
}

fn validate_resource_paths(
    state: &crate::domain::WorldState,
    source_db: &Path,
) -> Result<(), BundleError> {
    let source_stem = source_db
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    for entry in state.resource_manifest.values() {
        let scope = entry.path_scope.as_str();
        let path = Path::new(scope);
        if path.is_absolute()
            || scope.starts_with('/')
            || scope.starts_with('\\')
            || scope.contains(':')
            || scope.split(['/', '\\']).any(|part| part == "..")
            || (!source_stem.is_empty() && scope.to_ascii_lowercase().contains(&source_stem))
        {
            return Err(BundleError::new("UNSAFE_PATH"));
        }
    }
    Ok(())
}

fn family_value(family: &FileFamilySnapshot) -> Value {
    let names = ["main", "wal", "shm", "journal"];
    let members = names
        .iter()
        .zip(family.members.iter())
        .map(|(name, state)| {
            let value = match state {
                FileState::Missing => json!({"status": "missing"}),
                FileState::Regular {
                    byte_length,
                    sha256,
                } => json!({
                    "status": "regular",
                    "byte_length": byte_length.to_string(),
                    "sha256": sha256,
                }),
                FileState::Symlink => json!({"status": "symlink"}),
                FileState::NonRegular => json!({"status": "non_regular"}),
            };
            ((*name).to_owned(), value)
        })
        .collect::<BTreeMap<_, _>>();
    Value::Object(members.into_iter().collect())
}

fn publish_bundle(
    source: &SourceSnapshot,
    options: &ExportOptions,
    bundle: BundleBuild,
) -> Result<ExportReport, BundleError> {
    let stage = create_stage(&options.output_dir)?;
    let result = publish_bundle_inner(source, options, &bundle, &stage);
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

fn create_stage(output_dir: &Path) -> Result<PathBuf, BundleError> {
    let parent = output_dir.parent().unwrap_or_else(|| Path::new("."));
    let name = output_dir
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| BundleError::new("UNSAFE_PATH"))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| BundleError::new("OUTPUT_WRITE_FAILED"))?
        .as_nanos();
    for attempt in 0..16_u32 {
        let candidate = parent.join(format!(".{name}.wp5b2a-stage-{nonce}-{attempt}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(BundleError::new("OUTPUT_WRITE_FAILED")),
        }
    }
    Err(BundleError::new("OUTPUT_WRITE_FAILED"))
}

fn publish_bundle_inner(
    source: &SourceSnapshot,
    options: &ExportOptions,
    bundle: &BundleBuild,
    stage: &Path,
) -> Result<ExportReport, BundleError> {
    fs::create_dir(stage.join("sections")).map_err(|_| BundleError::new("OUTPUT_WRITE_FAILED"))?;
    fs::create_dir_all(stage.join("objects").join("sha256"))
        .map_err(|_| BundleError::new("OUTPUT_WRITE_FAILED"))?;

    let fail_after = std::env::var("WP5B2A_FAIL_AFTER_OBJECTS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok());
    for (index, (hex, bytes)) in bundle.objects.objects.iter().enumerate() {
        let path = stage.join("objects").join("sha256").join(hex);
        write_new_file(&path, bytes)?;
        if fail_after.is_some_and(|limit| index + 1 >= limit) {
            return Err(BundleError::new("INJECTED_FAILURE"));
        }
    }
    for section in &bundle.sections {
        write_new_file(&stage.join(&section.path), &section.bytes)?;
    }
    if capture_family(&options.source_db, true)? != source.main_family {
        return Err(BundleError::new("SOURCE_FILE_FAMILY_CHANGED"));
    }
    let registry_path = crate::storage::external_registry_path(&options.source_db)
        .map_err(|_| BundleError::new("UNSAFE_PATH"))?;
    if capture_family(&registry_path, false)? != source.registry_family {
        return Err(BundleError::new("SOURCE_FILE_FAMILY_CHANGED"));
    }
    if options.output_dir.exists() {
        return Err(BundleError::new("OUTPUT_ALREADY_EXISTS"));
    }
    write_new_file(&stage.join("manifest.json"), &bundle.manifest_bytes)?;
    fs::rename(stage, &options.output_dir).map_err(|_| BundleError::new("OUTPUT_WRITE_FAILED"))?;
    Ok(ExportReport {
        snapshot_id: bundle.snapshot_id.clone(),
        root_digest: bundle.root_digest.clone(),
        data_portability: bundle.data_portability.clone(),
        resource_closure_status: bundle.resource_closure_status.clone(),
        section_count: bundle.sections.len(),
        object_count: bundle.objects.objects.len(),
        publication_durability: "ATOMIC_RENAME_ONLY".to_owned(),
    })
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), BundleError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| BundleError::new("OUTPUT_WRITE_FAILED"))?;
    file.write_all(bytes)
        .map_err(|_| BundleError::new("OUTPUT_WRITE_FAILED"))?;
    file.sync_all()
        .map_err(|_| BundleError::new("OUTPUT_WRITE_FAILED"))?;
    Ok(())
}

fn map_runtime_error(code: &str, corrupt: &'static str) -> BundleError {
    match code {
        "UNSUPPORTED_VERSION" => BundleError::new("UNSUPPORTED_SCHEMA_VERSION"),
        "CORRUPT_STATE" => BundleError::new(corrupt),
        _ => BundleError::new("UNKNOWN_CRITICAL_SECTION"),
    }
}

fn validate_root_branch(
    record: &crate::BranchRegistryRecord,
    state: &crate::domain::WorldState,
    source_path: &Path,
) -> Result<(), BundleError> {
    if record.world_id != state.world_identity.world_id
        || record.branch_id != state.world_identity.branch_id
    {
        return Err(BundleError::new("BRANCH_LINEAGE_INCOMPLETE"));
    }
    if record.status != "PUBLISHED" {
        return Err(BundleError::new("BRANCH_NOT_PUBLISHED"));
    }
    if record.parent_branch_id.is_some() || record.operation_id != "genesis" {
        return Err(BundleError::new("UNSUPPORTED_BRANCH_PROFILE"));
    }
    if normalized_path(&record.branch_path) != normalized_path(source_path) {
        return Err(BundleError::new("BRANCH_LINEAGE_INCOMPLETE"));
    }
    Ok(())
}

fn collect_registry_root(
    conn: &Connection,
    main_record: &crate::BranchRegistryRecord,
    source_path: &Path,
) -> Result<JsonRow, BundleError> {
    let tables = read_table_names(conn)?;
    require_exact_tables(&tables, REGISTRY_TABLES)?;
    let version: Option<String> = conn
        .query_row(
            "SELECT version FROM registry_meta WHERE id = 0",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| BundleError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    if version.as_deref() != Some(REGISTRY_SCHEMA) {
        return Err(BundleError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    let rows = read_registry_branch_rows(conn)?;
    let root = rows
        .iter()
        .find(|row| row.key == main_record.branch_id)
        .cloned()
        .ok_or_else(|| BundleError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    if rows.len() != 1 {
        return Err(BundleError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    let record: crate::BranchRegistryRecord =
        decode_row(&root.raw, "SOURCE_REGISTRY_INCONSISTENT")?;
    if record.branch_id != main_record.branch_id
        || record.world_id != main_record.world_id
        || record.parent_branch_id != main_record.parent_branch_id
        || record.checkpoint_id != main_record.checkpoint_id
        || record.status != main_record.status
        || record.writer_generation != main_record.writer_generation
        || record.run_epoch != main_record.run_epoch
        || record.operation_id != main_record.operation_id
        || record.provenance_digest != main_record.provenance_digest
        || normalized_path(&record.branch_path) != normalized_path(&main_record.branch_path)
        || normalized_path(&record.branch_path) != normalized_path(source_path)
        || !read_registry_operations(conn)?.is_empty()
    {
        return Err(BundleError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    Ok(root.raw)
}

fn capture_family(path: &Path, required: bool) -> Result<FileFamilySnapshot, BundleError> {
    let main = capture_file_state(path)?;
    match main {
        FileState::Missing if required => {
            return Err(BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
        }
        FileState::Symlink | FileState::NonRegular => {
            return Err(BundleError::new("UNSAFE_PATH"));
        }
        _ => {}
    }
    for sidecar in family_paths(path).into_iter().skip(1) {
        match capture_file_state(&sidecar)? {
            FileState::Missing => {}
            FileState::Symlink | FileState::NonRegular => {
                return Err(BundleError::new("UNSAFE_PATH"));
            }
            FileState::Regular { .. } => {
                return Err(BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
            }
        }
    }
    if let FileState::Regular { .. } = main {
        validate_sqlite_header(path)?;
    }
    Ok(FileFamilySnapshot {
        members: [
            main,
            capture_file_state(&family_paths(path)[1])?,
            capture_file_state(&family_paths(path)[2])?,
            capture_file_state(&family_paths(path)[3])?,
        ],
    })
}

fn family_paths(path: &Path) -> [PathBuf; 4] {
    [
        path.to_path_buf(),
        PathBuf::from(format!("{}-wal", path.display())),
        PathBuf::from(format!("{}-shm", path.display())),
        PathBuf::from(format!("{}-journal", path.display())),
    ]
}

fn capture_file_state(path: &Path) -> Result<FileState, BundleError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FileState::Missing);
        }
        Err(_) => return Err(BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
    };
    if metadata.file_type().is_symlink() {
        return Ok(FileState::Symlink);
    }
    if !metadata.file_type().is_file() {
        return Ok(FileState::NonRegular);
    }
    Ok(FileState::Regular {
        byte_length: metadata.len(),
        sha256: hash_file(path)?,
    })
}

fn validate_sqlite_header(path: &Path) -> Result<(), BundleError> {
    let mut file =
        File::open(path).map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
    let mut header = [0_u8; 100];
    file.read_exact(&mut header)
        .map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err(BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
    }
    if header[18] == 2 && header[19] == 2 {
        return Err(BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"));
    }
    Ok(())
}

fn hash_file(path: &Path) -> Result<String, BundleError> {
    let mut file =
        File::open(path).map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|_| BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN"))?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&digest.finalize())
    ))
}

fn regular_sha256(family: &FileFamilySnapshot) -> Result<String, BundleError> {
    match &family.members[0] {
        FileState::Regular { sha256, .. } => Ok(sha256.clone()),
        _ => Err(BundleError::new("SOURCE_FILE_FAMILY_UNCERTAIN")),
    }
}

fn regular_sha256_optional(family: &FileFamilySnapshot) -> Option<String> {
    match &family.members[0] {
        FileState::Regular { sha256, .. } => Some(sha256.clone()),
        FileState::Missing => None,
        _ => None,
    }
}

fn normalized_path(value: impl AsRef<Path>) -> String {
    let path = value.as_ref();
    let normalized = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut text = normalized.to_string_lossy().replace('/', "\\");
    if cfg!(windows) {
        text = text.to_ascii_lowercase();
    }
    text
}

fn read_table_names(conn: &Connection) -> Result<BTreeSet<String>, BundleError> {
    let mut statement = conn
        .prepare("SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name")
        .map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
    let mut tables = BTreeSet::new();
    for row in rows {
        let (kind, name) = row.map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
        if kind == "index" {
            continue;
        }
        if kind != "table" {
            return Err(BundleError::new("UNKNOWN_CRITICAL_SECTION"));
        }
        tables.insert(name);
    }
    Ok(tables)
}

fn require_exact_tables(actual: &BTreeSet<String>, expected: &[&str]) -> Result<(), BundleError> {
    let expected = expected
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<BTreeSet<_>>();
    if actual != &expected {
        return Err(BundleError::new("UNKNOWN_CRITICAL_SECTION"));
    }
    Ok(())
}

fn read_table_descriptors(
    conn: &Connection,
    table_names: &BTreeSet<String>,
) -> Result<Vec<TableDescriptor>, BundleError> {
    let mut descriptors = Vec::new();
    for table in table_names {
        let sql = format!("PRAGMA table_info({table})");
        let mut statement = conn
            .prepare(&sql)
            .map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
        let rows = statement
            .query_map([], |row| {
                Ok(ColumnDescriptor {
                    ordinal: row.get(0)?,
                    name: row.get(1)?,
                    declared_type: row.get(2)?,
                    not_null: row.get::<_, i64>(3)? != 0,
                    primary_key_ordinal: row.get(5)?,
                })
            })
            .map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
        let columns = rows
            .map(|row| row.map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION")))
            .collect::<Result<Vec<_>, _>>()?;
        descriptors.push(TableDescriptor {
            name: table.clone(),
            columns,
        });
    }
    Ok(descriptors)
}

fn read_meta_rows(conn: &Connection) -> Result<BTreeMap<String, String>, BundleError> {
    let mut statement = conn
        .prepare("SELECT key, value FROM meta ORDER BY key")
        .map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION"))?;
    rows.map(|row| row.map_err(|_| BundleError::new("UNKNOWN_CRITICAL_SECTION")))
        .collect()
}

fn read_json_rows(
    conn: &Connection,
    table: &str,
    key_column: &str,
    error_code: &'static str,
) -> Result<Vec<JsonRow>, BundleError> {
    let sql = format!(
        "SELECT CAST({key_column} AS TEXT), json FROM {table} ORDER BY CAST({key_column} AS TEXT)"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|_| BundleError::new(error_code))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| BundleError::new(error_code))?;
    let mut output = Vec::new();
    for row in rows {
        let (key, text) = row.map_err(|_| BundleError::new(error_code))?;
        let bytes = text.into_bytes();
        let value = parse_persisted(&bytes, error_code)?;
        output.push(JsonRow { key, bytes, value });
    }
    Ok(output)
}

fn read_single_json_row(
    conn: &Connection,
    table: &str,
    key_column: &str,
    key: &str,
    error_code: &'static str,
) -> Result<JsonRow, BundleError> {
    read_single_json_row_optional(conn, table, key_column, key, error_code)?
        .ok_or_else(|| BundleError::new(error_code))
}

fn read_single_json_row_optional(
    conn: &Connection,
    table: &str,
    key_column: &str,
    key: &str,
    error_code: &'static str,
) -> Result<Option<JsonRow>, BundleError> {
    let sql = format!(
        "SELECT CAST({key_column} AS TEXT), json FROM {table} WHERE CAST({key_column} AS TEXT) = ?1"
    );
    let result: Option<(String, String)> = conn
        .query_row(&sql, params![key], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()
        .map_err(|_| BundleError::new(error_code))?;
    result
        .map(|(key, text)| {
            let bytes = text.into_bytes();
            let value = parse_persisted(&bytes, error_code)?;
            Ok(JsonRow { key, bytes, value })
        })
        .transpose()
}

fn parse_persisted(bytes: &[u8], error_code: &'static str) -> Result<Value, BundleError> {
    crate::wire::parse_json_persisted(bytes).map_err(|_| BundleError::new(error_code))
}

fn decode_row<T: DeserializeOwned>(
    row: &JsonRow,
    error_code: &'static str,
) -> Result<T, BundleError> {
    serde_json::from_value(row.value.clone()).map_err(|_| BundleError::new(error_code))
}

fn read_event_rows(conn: &Connection) -> Result<Vec<EventRow>, BundleError> {
    let mut statement = conn
        .prepare("SELECT seq, event_id, sim_time_ms, prev_hash, post_hash, json FROM events ORDER BY length(seq), seq")
        .map_err(|_| BundleError::new("HISTORY_INVALID"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(|_| BundleError::new("HISTORY_INVALID"))?;
    let mut output = Vec::new();
    for row in rows {
        let (seq, event_id, sim_time_ms, prev_hash, post_hash, text) =
            row.map_err(|_| BundleError::new("HISTORY_INVALID"))?;
        let bytes = text.into_bytes();
        let value = parse_persisted(&bytes, "HISTORY_INVALID")?;
        output.push(EventRow {
            raw: JsonRow {
                key: seq.clone(),
                bytes,
                value,
            },
            seq,
            event_id,
            sim_time_ms,
            prev_hash,
            post_hash,
        });
    }
    Ok(output)
}

fn read_registry_branch_rows(conn: &Connection) -> Result<Vec<RegistryBranchRow>, BundleError> {
    let mut statement = conn
        .prepare("SELECT branch_id, world_id, branch_path, status, json FROM registry_branches ORDER BY branch_id")
        .map_err(|_| BundleError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|_| BundleError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    let mut output = Vec::new();
    for row in rows {
        let (branch_id, world_id, branch_path, status, text) =
            row.map_err(|_| BundleError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
        let bytes = text.into_bytes();
        let value = parse_persisted(&bytes, "SOURCE_REGISTRY_INCONSISTENT")?;
        let raw = JsonRow {
            key: branch_id.clone(),
            bytes,
            value,
        };
        if world_id != raw.value["world_id"].as_str().unwrap_or_default()
            || normalized_path(&branch_path)
                != normalized_path(raw.value["branch_path"].as_str().unwrap_or_default())
            || status != raw.value["status"].as_str().unwrap_or_default()
        {
            return Err(BundleError::new("SOURCE_REGISTRY_INCONSISTENT"));
        }
        output.push(RegistryBranchRow {
            key: branch_id,
            raw,
        });
    }
    Ok(output)
}

#[derive(Clone)]
struct RegistryBranchRow {
    key: String,
    raw: JsonRow,
}

fn read_registry_operations(conn: &Connection) -> Result<Vec<JsonRow>, BundleError> {
    read_json_rows(
        conn,
        "registry_operations",
        "operation_id",
        "UNKNOWN_CRITICAL_SECTION",
    )
}

fn validate_mirror_bytes(
    state: &crate::domain::WorldState,
    rows: &BTreeMap<String, Vec<JsonRow>>,
) -> Result<(), BundleError> {
    let expected = BTreeMap::from([
        ("receipts", serialized_map(&state.perception_receipts)?),
        ("mind_jobs", serialized_map(&state.mind_obligations)?),
        ("tasks", serialized_map(&state.scheduled_tasks)?),
        ("cancelled_tasks", serialized_map(&state.cancelled_tasks)?),
        (
            "idempotency",
            serialized_map(&state.accepted_command_results)?,
        ),
        ("outbox", serialized_map(&state.outbox_obligations)?),
        ("action_workflows", serialized_map(&state.action_workflows)?),
        ("frontier_groups", serialized_map(&state.frontier_groups)?),
        (
            "action_candidates",
            serialized_map(&state.frontier_admissions)?,
        ),
        ("actor_fairness", serialized_map(&state.actor_fairness)?),
    ]);
    for (table, expected_rows) in expected {
        let actual = rows
            .get(table)
            .ok_or_else(|| BundleError::new("MIRROR_MISMATCH"))?;
        if actual.len() != expected_rows.len()
            || actual
                .iter()
                .zip(expected_rows.iter())
                .any(|(actual, expected)| {
                    actual.key != expected.0 || String::from_utf8_lossy(&actual.bytes) != expected.1
                })
        {
            return Err(BundleError::new("MIRROR_MISMATCH"));
        }
    }
    Ok(())
}

fn serialized_map<T: serde::Serialize>(
    map: &BTreeMap<String, T>,
) -> Result<Vec<(String, String)>, BundleError> {
    map.iter()
        .map(|(key, value)| {
            serde_json::to_string(value)
                .map(|json| (key.clone(), json))
                .map_err(|_| BundleError::new("MIRROR_MISMATCH"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_object_store_deduplicates_exact_bytes() {
        let mut store = ObjectStore::new();
        let first = store.add(b"same-json").expect("first object");
        let second = store.add(b"same-json").expect("duplicate object");
        assert_eq!(first, second);
        assert_eq!(store.objects.len(), 1);
    }

    #[test]
    fn collect_source_reads_a_real_published_root_without_writing() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let source = std::env::temp_dir().join(format!("wp5b2a-source-unit-{nonce}.sqlite"));
        let registry = crate::storage::external_registry_path(&source).expect("registry path");
        let _ = std::fs::remove_file(&source);
        let _ = std::fs::remove_file(&registry);
        let runtime = crate::Runtime::create_administration_scenario(
            &source,
            0,
            crate::MockScenario::default(),
        )
        .expect("create root");
        drop(runtime);
        let before = hash_file(&source).expect("source digest");
        let snapshot = collect_source(&ExportOptions {
            source_db: source.clone(),
            output_dir: source.with_extension("bundle"),
            profile: "WORLD_DATA".into(),
            producer_revision: "0123456789abcdef0123456789abcdef01234567".into(),
        })
        .expect("collect root");
        assert_eq!(snapshot.head_seq, 0);
        assert!(snapshot.registry_branch.is_some());
        assert_eq!(snapshot.source_db_sha256, before);
        assert!(!snapshot.genesis.bytes.is_empty());
        assert_eq!(hash_file(&source).expect("source digest"), before);
        let _ = std::fs::remove_file(&source);
        let _ = std::fs::remove_file(&registry);
    }
}
