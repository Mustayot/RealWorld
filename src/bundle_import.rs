#[cfg(unix)]
use rusqlite::ffi;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const ACTIVATION_PROBE_DDL: &str = "CREATE TABLE probe_control (\n    id INTEGER PRIMARY KEY CHECK (id = 0),\n    transfer_id TEXT NOT NULL,\n    activation_operation_id TEXT NOT NULL,\n    target_instance_id TEXT NOT NULL,\n    status TEXT NOT NULL,\n    imported_probe_operation_id TEXT NOT NULL,\n    semantic_state_hash TEXT NOT NULL,\n    history_hash TEXT NOT NULL,\n    bundle_digest TEXT NOT NULL\n);";

const ACTIVATION_PROBE_INITIAL_ROW: &str = "INSERT INTO probe_control
 (id,transfer_id,activation_operation_id,target_instance_id,status,
  imported_probe_operation_id,semantic_state_hash,history_hash,bundle_digest)
VALUES (0,'','','','NEW','','','','');";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOptions {
    pub bundle_dir: PathBuf,
    pub target_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub root_digest: String,
    pub stage_db_file: String,
    pub registry_db_file: Option<String>,
    pub receipt_file: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedDestinationPrepareReport {
    pub prepare_operation_id: String,
    pub transfer_id: String,
    pub bundle_digest: String,
    pub stage_db_file: String,
    pub registry_db_file: Option<String>,
    pub receipt_file: String,
    pub authority_stage_transition: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedDestinationStageReport {
    pub stage_operation_id: String,
    pub prepare_operation_id: String,
    pub transfer_id: String,
    pub destination_revision: u64,
    pub stage_request_digest: String,
    pub stage_tree_sha256: String,
    pub destination_stage: String,
    pub writer_ownership: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedActivationAdmissionReport {
    pub activation_operation_id: String,
    pub request_digest: String,
    pub pending_revision: u64,
    pub transfer_id: String,
    pub stage_operation_id: String,
    pub stage_request_digest: String,
    pub stage_tree_sha256: String,
    pub destination_state: String,
    pub writer_ownership: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedTargetActivationReport {
    pub activation_operation_id: String,
    pub transfer_id: String,
    pub published_dir: PathBuf,
    pub world_db: PathBuf,
    pub destination_revision: u64,
    pub destination_state: String,
    pub world_run_state: String,
    pub writer_ownership: String,
    pub source_state: String,
    pub activation_receipt: crate::ActivationReceipt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedSourceReleaseReport {
    pub release_operation_id: String,
    pub transfer_id: String,
    pub source_revision: u64,
    pub source_state: String,
    pub destination_state: String,
    pub activation_receipt: crate::ActivationReceipt,
}

struct ManagedPreflight {
    source_db: PathBuf,
    candidate_dir: PathBuf,
    target_dir: PathBuf,
    target_parent: PathBuf,
    source_control: crate::WriterControl,
    destination_control: crate::WriterControl,
    verified: VerifiedBundle,
    decoded: DecodedBundle,
    stage_db_file: String,
    registry_db_file: Option<String>,
    source_db_path_sha256: String,
    candidate_path_sha256: String,
    target_path_sha256: String,
    grant_sha256: String,
    source_authority_family_sha256: String,
    destination_authority_family_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagedPrepareReceipt {
    format_version: String,
    prepare_operation_id: String,
    transfer_id: String,
    offer_nonce: String,
    source_instance_id: String,
    destination_instance_id: String,
    world_id: String,
    branch_id: String,
    #[serde(rename = "source_sealing_operation_id")]
    source_sealing_operation_id: String,
    source_sealed_operation_id: String,
    source_generation: String,
    target_generation: String,
    sealed_head: String,
    semantic_state_hash: String,
    history_hash: String,
    bundle_digest: String,
    grant_sha256: String,
    source_db_path_sha256: String,
    candidate_path_sha256: String,
    target_path_sha256: String,
    stage_db_file: String,
    stage_db_sha256: String,
    wp3c_registry_db_file: Option<String>,
    wp3c_registry_db_sha256: Option<String>,
    stage_receipt_file: String,
    stage_receipt_sha256: String,
    source_state_at_prepare: String,
    source_destination_state_at_prepare: String,
    destination_state_at_prepare: String,
    destination_authority_state_at_prepare: String,
    destination_revision_at_prepare: String,
    run_state: String,
    writer_state: String,
    authority_stage_transition: String,
    activation: String,
    source_release: String,
    publication_durability: String,
    writer_ownership: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StageBindingPayload {
    schema: String,
    stage_operation_id: String,
    prepare_operation_id: String,
    destination_offered_operation_id: String,
    destination_offered_request_digest: String,
    destination_revision_at_prepare: String,
    target_authority_root_path_sha256: String,
    target_dir_path_sha256: String,
    grant_sha256: String,
    managed_prepare_receipt_sha256: String,
    stage_receipt_sha256: String,
    stage_db_file: String,
    stage_db_sha256: String,
    wp3c_registry_db_file: Option<String>,
    wp3c_registry_db_sha256: Option<String>,
    stage_tree_sha256: String,
    bundle_digest: String,
    source_sealing_operation_id: String,
    source_sealed_operation_id: String,
    transfer_id: String,
    world_id: String,
    branch_id: String,
    source_instance_id: String,
    destination_instance_id: String,
    target_generation: String,
    writer_ownership: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct StageTreeEntry {
    name: String,
    size_bytes: String,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
struct RegistryOperationSnapshot {
    record: crate::TransferOperationRecord,
    request: crate::TransitionRequest,
    receipt: Option<crate::TransferEvidence>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedTransitionRequest {
    binding: Option<crate::TransferBinding>,
    evidence: Option<crate::TransferEvidence>,
    expected_generation: String,
    expected_revision: String,
    operation_id: String,
    payload: Value,
}

struct StageBindingScan {
    payload: StageBindingPayload,
    source_control: crate::WriterControl,
    destination_control: crate::WriterControl,
    offered_operation: RegistryOperationSnapshot,
    source_authority_family_sha256: String,
    destination_authority_family_sha256: String,
}

struct VerifiedManagedStage {
    report: ManagedDestinationStageReport,
    scan: StageBindingScan,
}

struct RegistrySnapshot {
    control: crate::WriterControl,
    operations: Vec<RegistryOperationSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StageReceipt {
    activation: String,
    branch_id: String,
    format_version: String,
    process_resumability: String,
    publication_durability: String,
    registry_db_file: Option<String>,
    run_state: String,
    source_bundle_root_digest: String,
    source_history_head_digest: String,
    source_history_head_seq: String,
    source_snapshot_id: String,
    stage_db_file: String,
    stage_status: String,
    target_db_verification: String,
    verified_projection_semantic_hash: String,
    world_id: String,
    writer_ownership: String,
    writer_state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleImportError {
    code: &'static str,
}

impl BundleImportError {
    pub(crate) const fn new(code: &'static str) -> Self {
        Self { code }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl std::fmt::Display for BundleImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for BundleImportError {}

pub fn parse_cli(args: &[String]) -> Result<Option<ImportOptions>, BundleImportError> {
    if args.len() == 1 && args[0] == "--help" {
        return Ok(None);
    }
    if args.iter().any(|arg| arg == "--help") {
        return Err(BundleImportError::new("ARGUMENT_ERROR"));
    }

    let mut bundle_dir = None;
    let mut target_dir = None;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        if index + 1 >= args.len() || args[index + 1].is_empty() {
            return Err(BundleImportError::new("ARGUMENT_ERROR"));
        }
        let value = PathBuf::from(&args[index + 1]);
        match flag {
            "--bundle-dir" if bundle_dir.is_none() => bundle_dir = Some(value),
            "--target-dir" if target_dir.is_none() => target_dir = Some(value),
            _ => return Err(BundleImportError::new("ARGUMENT_ERROR")),
        }
        index += 2;
    }

    Ok(Some(ImportOptions {
        bundle_dir: bundle_dir.ok_or_else(|| BundleImportError::new("ARGUMENT_ERROR"))?,
        target_dir: target_dir.ok_or_else(|| BundleImportError::new("ARGUMENT_ERROR"))?,
    }))
}

pub fn import(options: ImportOptions) -> Result<ImportReport, BundleImportError> {
    if options.bundle_dir.as_os_str().is_empty() || options.target_dir.as_os_str().is_empty() {
        return Err(BundleImportError::new("ARGUMENT_ERROR"));
    }
    if path_is_present(&options.target_dir) {
        return Err(BundleImportError::new("OUTPUT_ALREADY_EXISTS"));
    }
    let verified = validate_bundle(&options.bundle_dir)?;
    let decoded = decode_bundle(&verified)?;
    let target_dir = absolute_path(&options.target_dir)?;
    let parent = target_dir
        .parent()
        .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
        .to_path_buf();
    fs::create_dir_all(&parent).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    require_real_directory(&parent).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    if path_is_present(&target_dir) {
        return Err(BundleImportError::new("OUTPUT_ALREADY_EXISTS"));
    }

    let stage_db_file = stage_db_filename(&verified.root_digest)?;
    let staging_dir = create_staging_dir(&parent, &target_dir)?;
    let result = (|| {
        let final_stage_db = target_dir.join(&stage_db_file);
        let staging_stage_db = staging_dir.join(&stage_db_file);
        let registry_db_file = if decoded.external_branch.is_some() {
            Some(
                crate::storage::external_registry_path(&final_stage_db)
                    .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
                    .to_owned(),
            )
        } else {
            None
        };
        materialize_stage(
            &verified,
            &decoded,
            &staging_stage_db,
            &final_stage_db,
            &staging_dir,
            registry_db_file.as_deref(),
        )?;
        verify_stage(
            &verified,
            &decoded,
            &staging_stage_db,
            &final_stage_db,
            &staging_dir,
            registry_db_file.as_deref(),
        )?;
        ensure_bundle_unchanged(&options.bundle_dir, &verified.files)?;
        write_stage_receipt(
            &verified,
            &decoded,
            &staging_dir,
            &stage_db_file,
            registry_db_file.as_deref(),
        )?;
        fs::rename(&staging_dir, &target_dir)
            .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
        Ok(ImportReport {
            root_digest: verified.root_digest.clone(),
            stage_db_file,
            registry_db_file,
            receipt_file: "stage_receipt.json".to_owned(),
        })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    result
}

pub fn prepare_managed_destination_verified(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
) -> Result<ManagedDestinationPrepareReport, BundleImportError> {
    let target = absolute_path(target_dir.as_ref())?;
    if path_is_present(&target) {
        return match verify_managed_destination_prepared(
            source_db,
            candidate_dir,
            source_registry,
            destination_registry,
            source_sealing_operation_id,
            source_sealed_operation_id,
            grant,
            prepare_operation_id,
            target,
        ) {
            Err(error) if error.code() == "MANAGED_PREPARE_INVALID" => {
                Err(BundleImportError::new("PREPARE_CONFLICT"))
            }
            result => result,
        };
    }
    let preflight = managed_preflight(
        source_db.as_ref(),
        candidate_dir.as_ref(),
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &target,
        false,
    )?;
    prepare_managed_from_preflight(
        preflight,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
    )
}

pub fn verify_managed_destination_prepared(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
) -> Result<ManagedDestinationPrepareReport, BundleImportError> {
    let target = absolute_path(target_dir.as_ref())?;
    let preflight = managed_preflight(
        source_db.as_ref(),
        candidate_dir.as_ref(),
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &target,
        true,
    )?;
    verify_managed_from_preflight(
        preflight,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
    )
}

pub fn bind_managed_destination_stage_verified(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
    stage_operation_id: &str,
) -> Result<ManagedDestinationStageReport, BundleImportError> {
    reject_raw_parent_component(target_dir.as_ref())?;
    let target = absolute_path(target_dir.as_ref())?;
    validate_stage_binding_inputs(
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
    )?;
    canonical_authority_root(source_registry)?;
    canonical_authority_root(destination_registry)?;
    let destination_control = read_registry_snapshot(destination_registry)?.control;
    if destination_control.destination_state == crate::DestinationState::Staged {
        return verify_managed_destination_staged(
            source_db,
            candidate_dir,
            source_registry,
            destination_registry,
            source_sealing_operation_id,
            source_sealed_operation_id,
            grant,
            prepare_operation_id,
            target,
            stage_operation_id,
        );
    }
    if destination_control.state != crate::AuthorityState::Inactive
        || destination_control.destination_state != crate::DestinationState::Offered
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    verify_managed_destination_prepared(
        source_db.as_ref(),
        candidate_dir.as_ref(),
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &target,
    )?;
    let scan = scan_prepared_stage_for_binding(
        source_db.as_ref(),
        candidate_dir.as_ref(),
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &target,
        stage_operation_id,
    )?;
    stage_fault_gate("AFTER_FINAL_PRECOMMIT_PROOF")?;
    let payload = serde_json::to_value(&scan.payload)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let request = crate::TransitionRequest::new_with_binding(
        stage_operation_id.to_owned(),
        scan.destination_control.writer_generation,
        scan.offered_operation.record.revision,
        grant.binding.clone(),
        payload,
    )
    .map_err(|error| BundleImportError::new(error.code()))?
    .with_evidence(crate::TransferEvidence::TransferGrant(grant.clone()))
    .map_err(|error| BundleImportError::new(error.code()))?;
    destination_registry
        .stage_destination(&request)
        .map_err(|error| BundleImportError::new(error.code()))?;
    stage_fault_gate("AFTER_REGISTRY_COMMIT_BEFORE_READBACK")?;
    verify_managed_destination_staged(
        source_db,
        candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target,
        stage_operation_id,
    )
}

pub fn verify_managed_destination_staged(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
    stage_operation_id: &str,
) -> Result<ManagedDestinationStageReport, BundleImportError> {
    verify_managed_destination_staged_core(
        source_db,
        candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target_dir,
        stage_operation_id,
        &StagedSnapshotSource::Fresh,
        None,
        public_stage_grant_proof,
    )
    .map(|verified| verified.report)
}

fn public_stage_grant_proof(
    source_db: &Path,
    candidate_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    _destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    offer: &crate::DestinationOffer,
) -> Result<crate::TransferGrant, BundleImportError> {
    crate::bundle::issue_managed_transfer_grant_verified(
        source_db,
        candidate_dir,
        source_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        offer.clone(),
    )
    .map_err(|error| BundleImportError::new(error.code()))
}

fn verify_managed_destination_staged_core<F>(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
    stage_operation_id: &str,
    snapshots: &StagedSnapshotSource<'_>,
    family_reader: Option<&ReservedFamilyReader<'_>>,
    grant_proof: F,
) -> Result<VerifiedManagedStage, BundleImportError>
where
    F: FnOnce(
        &Path,
        &Path,
        &crate::AuthorityRegistry,
        &crate::AuthorityRegistry,
        &str,
        &str,
        &crate::DestinationOffer,
    ) -> Result<crate::TransferGrant, BundleImportError>,
{
    reject_raw_parent_component(target_dir.as_ref())?;
    let target = canonical_target_path(target_dir.as_ref(), true)?;
    validate_stage_binding_inputs(
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
    )?;
    require_real_directory(&target).map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    canonical_authority_root(source_registry)?;
    canonical_authority_root(destination_registry)?;
    let source_snapshot = snapshots.source_snapshot(source_registry)?;
    let destination_snapshot = snapshots.destination_snapshot(destination_registry)?;
    let destination_control = destination_snapshot.control.clone();
    if destination_control.state != crate::AuthorityState::Inactive
        || destination_control.destination_state != crate::DestinationState::Staged
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    let scan = scan_staged_stage_binding(
        source_db.as_ref(),
        candidate_dir.as_ref(),
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &target,
        stage_operation_id,
        &destination_control,
        &source_snapshot.control,
        &destination_snapshot.operations,
        family_reader,
        grant_proof,
    )?;
    let staged_operation = destination_snapshot
        .operations
        .iter()
        .find(|operation| {
            operation.record.phase == crate::TransferPhase::DestinationStaged
                && operation.record.operation_id == stage_operation_id
        })
        .cloned()
        .ok_or_else(|| BundleImportError::new("STAGE_BINDING_CONFLICT"))?;
    let expected_request = crate::TransitionRequest::new_with_binding(
        stage_operation_id.to_owned(),
        destination_control.writer_generation,
        scan.offered_operation.record.revision,
        grant.binding.clone(),
        serde_json::to_value(&scan.payload)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
    )
    .map_err(|error| BundleImportError::new(error.code()))?
    .with_evidence(crate::TransferEvidence::TransferGrant(grant.clone()))
    .map_err(|error| BundleImportError::new(error.code()))?;
    let expected_digest = expected_request
        .request_digest()
        .map_err(|error| BundleImportError::new(error.code()))?;
    if staged_operation.record.request_digest != expected_digest
        || staged_operation.request != expected_request
        || staged_operation.record.details != expected_request.payload
        || staged_operation.receipt != Some(crate::TransferEvidence::TransferGrant(grant.clone()))
        || staged_operation.record.writer_generation != destination_control.writer_generation
        || staged_operation.record.revision != destination_control.revision
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    if destination_control.revision != scan.offered_operation.record.revision + 1 {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let final_source_snapshot = snapshots.source_snapshot(source_registry)?;
    let final_destination_snapshot = snapshots.destination_snapshot(destination_registry)?;
    let final_offered_operation = final_destination_snapshot
        .operations
        .iter()
        .find(|operation| {
            operation.record.phase == crate::TransferPhase::DestinationOffered
                && operation.record.operation_id == scan.offered_operation.record.operation_id
        })
        .ok_or_else(|| BundleImportError::new("STALE_REVISION"))?;
    let final_staged_operation = final_destination_snapshot
        .operations
        .iter()
        .find(|operation| {
            operation.record.phase == crate::TransferPhase::DestinationStaged
                && operation.record.operation_id == stage_operation_id
        })
        .ok_or_else(|| BundleImportError::new("STALE_REVISION"))?;
    if final_offered_operation != &scan.offered_operation
        || final_staged_operation != &staged_operation
        || final_source_snapshot.operations != source_snapshot.operations
        || final_destination_snapshot.operations != destination_snapshot.operations
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    let final_stage_tree_sha256 = stage_tree_sha256(
        &target,
        &scan.payload.stage_db_file,
        scan.payload.wp3c_registry_db_file.as_deref(),
    )
    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if final_stage_tree_sha256 != scan.payload.stage_tree_sha256 {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    if final_source_snapshot.control != scan.source_control {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    let source_family = registry_file_family_sha256_with(source_registry.path(), family_reader)?;
    let destination_family =
        registry_file_family_sha256_with(destination_registry.path(), family_reader)?;
    if source_family != scan.source_authority_family_sha256
        || destination_family != scan.destination_authority_family_sha256
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    if final_destination_snapshot.control != destination_control {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    Ok(VerifiedManagedStage {
        report: ManagedDestinationStageReport {
            stage_operation_id: stage_operation_id.to_owned(),
            prepare_operation_id: prepare_operation_id.to_owned(),
            transfer_id: grant.binding.transfer_id.clone(),
            destination_revision: destination_control.revision,
            stage_request_digest: expected_digest,
            stage_tree_sha256: scan.payload.stage_tree_sha256.clone(),
            destination_stage: "STAGED".to_owned(),
            writer_ownership: "NOT_GRANTED".to_owned(),
        },
        scan,
    })
}

fn verify_managed_destination_staged_reserved(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_guard: &crate::authority_fence::AdmissionSourceGuard<'_>,
    destination_connection: &Connection,
    family_reader: &ReservedFamilyReader<'_>,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
    stage_operation_id: &str,
) -> Result<VerifiedManagedStage, BundleImportError> {
    if source_guard.key() != source_registry.key() {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    let snapshots = StagedSnapshotSource::Reserved {
        source: source_guard.connection(),
        destination: destination_connection,
    };
    verify_managed_destination_staged_core(
        source_db,
        candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target_dir,
        stage_operation_id,
        &snapshots,
        Some(family_reader),
        |source_db,
         candidate_dir,
         source_registry,
         _destination_registry,
         source_sealing_operation_id,
         source_sealed_operation_id,
         offer| {
            crate::bundle::issue_managed_transfer_grant_verified_reserved_source(
                source_db,
                candidate_dir,
                source_registry,
                source_guard,
                source_sealing_operation_id,
                source_sealed_operation_id,
                offer.clone(),
            )
            .map_err(|error| BundleImportError::new(error.code()))
        },
    )
}

pub fn admit_managed_destination_activation_verified(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
) -> Result<ManagedActivationAdmissionReport, BundleImportError> {
    let source_db = source_db.as_ref().to_path_buf();
    let candidate_dir = candidate_dir.as_ref().to_path_buf();
    let target_dir = target_dir.as_ref().to_path_buf();
    reject_raw_parent_component(&target_dir)?;
    let target = canonical_target_path(&target_dir, true)?;
    validate_stage_binding_inputs(
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
    )?;
    validate_admission_operation_ids(&[
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
    ])?;
    require_regular_file(&absolute_path(&source_db)?)?;
    require_real_directory(&absolute_path(&candidate_dir)?)?;
    require_real_directory(&target).map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let source_root = admission_canonical_authority_root(source_registry)?;
    let destination_root = admission_canonical_authority_root(destination_registry)?;
    if source_root != destination_root {
        return Err(BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    if source_registry.key() == destination_registry.key() {
        return Err(BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    if source_registry.key().world_id() != destination_registry.key().world_id()
        || source_registry.key().branch_id() != destination_registry.key().branch_id()
    {
        return Err(BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    if grant.binding.source_instance_id != source_registry.key().device_instance_id()
        || grant.binding.destination_instance_id != destination_registry.key().device_instance_id()
        || grant.binding.branch_id != source_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }

    admission_fault_gate("BEFORE_PAIR_LOCKS")?;
    let locks = crate::authority_fence::ActivationAdmissionLocks::acquire(
        source_registry,
        destination_registry,
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    admission_fault_gate("AFTER_PAIR_LOCKS_BEFORE_VERIFY")?;

    let source_control = crate::authority_registry::read_control_connection(
        locks.source_connection(),
        source_registry.key(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    let destination_control = crate::authority_registry::read_control_connection(
        locks.destination_connection(),
        destination_registry.key(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    if source_control.state == crate::AuthorityState::TransferUncertain
        || destination_control.state == crate::AuthorityState::TransferUncertain
    {
        return Err(BundleImportError::new("TRANSFER_UNCERTAIN"));
    }
    if source_control.state != crate::AuthorityState::Sealed
        || source_control.destination_state != crate::DestinationState::Empty
        || destination_control.state != crate::AuthorityState::Inactive
        || destination_control.destination_state != crate::DestinationState::Staged
        || destination_control.destination_offer.as_ref() != Some(&grant.offer)
        || source_control.writer_generation != grant.binding.source_generation
        || destination_control.writer_generation != grant.binding.target_generation
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    let locked_operations = read_registry_operations_connection(locks.destination_connection())?;
    if locked_operations.iter().any(|operation| {
        operation.record.operation_id == activation_operation_id
            && operation.record.phase != crate::TransferPhase::ActivationPending
    }) {
        return Err(BundleImportError::new("IDEMPOTENCY_MISMATCH"));
    }
    if let Some(pending) = locked_operations
        .iter()
        .find(|operation| operation.record.phase == crate::TransferPhase::ActivationPending)
    {
        if pending.record.operation_id == activation_operation_id {
            return Err(BundleImportError::new("REGISTRY_STATE"));
        }
        return Err(BundleImportError::new("WRITER_CONFLICT"));
    }

    let source_guard = locks.source_guard();
    // The reserved verifier must never open a descriptor on an authority store:
    // POSIX advisory locks belong to the process, so closing any descriptor for
    // those inodes would release the admission lock this verifier is proving.
    // It reads the exact family bytes through the SQLite connections that
    // already hold the locks instead.
    let authority_family_reader = ReservedFamilyReader::new(
        source_registry,
        source_guard.connection(),
        destination_registry,
        locks.destination_connection(),
    );
    let verified = verify_managed_destination_staged_reserved(
        &source_db,
        &candidate_dir,
        source_registry,
        destination_registry,
        &source_guard,
        locks.destination_connection(),
        &authority_family_reader,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &target,
        stage_operation_id,
    )?;
    if verified.report.destination_revision != destination_control.revision
        || verified.scan.source_control != source_control
        || verified.scan.destination_control != destination_control
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }

    let stage_tree = stage_tree_sha256(
        &target,
        &verified.scan.payload.stage_db_file,
        verified.scan.payload.wp3c_registry_db_file.as_deref(),
    )?;
    if stage_tree != verified.report.stage_tree_sha256 {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let latest_operations = read_registry_operations_connection(locks.destination_connection())?;
    let stage_operation = latest_operations
        .iter()
        .find(|operation| {
            operation.record.phase == crate::TransferPhase::DestinationStaged
                && operation.record.operation_id == stage_operation_id
        })
        .ok_or_else(|| BundleImportError::new("STALE_REVISION"))?;
    if stage_operation.record.request_digest != verified.report.stage_request_digest {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    let offered_operation_id = verified.scan.offered_operation.record.operation_id.as_str();
    if activation_operation_id == offered_operation_id
        || expected_probe_operation_id == offered_operation_id
    {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    let pending_payload = serde_json::json!({
        "schema": "rw.managed-activation-admission/0.1",
        "activation_operation_id": activation_operation_id,
        "expected_probe_operation_id": expected_probe_operation_id,
        "source_sealing_operation_id": source_sealing_operation_id,
        "source_sealed_operation_id": source_sealed_operation_id,
        "prepare_operation_id": prepare_operation_id,
        "stage_operation_id": stage_operation_id,
        "stage_request_digest": verified.report.stage_request_digest,
        "stage_tree_sha256": verified.report.stage_tree_sha256,
        "target_dir_path_sha256": canonical_path_digest(&target)?,
        "source_authority_key_digest": source_registry.key_digest(),
        "destination_authority_key_digest": destination_registry.key_digest(),
        "transfer_id": grant.binding.transfer_id,
    });
    let pending_request = crate::TransitionRequest::new_with_binding(
        activation_operation_id.to_owned(),
        destination_control.writer_generation,
        destination_control.revision,
        grant.binding.clone(),
        pending_payload,
    )
    .map_err(|error| BundleImportError::new(error.code()))?
    .with_evidence(crate::TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: expected_probe_operation_id.to_owned(),
    })
    .map_err(|error| BundleImportError::new(error.code()))?;
    let transition = destination_registry
        .record_activation_pending_in_transaction(locks.destination_connection(), &pending_request)
        .map_err(|error| BundleImportError::new(error.code()))?;
    admission_fault_gate("AFTER_DESTINATION_INSERT_BEFORE_COMMIT")?;
    locks
        .commit_destination()
        .map_err(|error| BundleImportError::new(error.code()))?;
    admission_fault_gate("AFTER_DESTINATION_COMMIT_BEFORE_READBACK")?;

    let final_source = read_registry_snapshot(source_registry)?;
    let final_destination = read_registry_snapshot(destination_registry)?;
    let pending = final_destination
        .operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::ActivationPending)
        .collect::<Vec<_>>();
    if pending.len() != 1
        || pending[0].record.operation_id != activation_operation_id
        || pending[0].request != pending_request
        || pending[0].record.request_digest != transition.request_digest
        || pending[0].record.revision != transition.revision
        || final_destination.control.state != crate::AuthorityState::Inactive
        || final_destination.control.destination_state != crate::DestinationState::Staged
        || final_destination.control.revision != transition.revision
        || final_source.control.state != crate::AuthorityState::Sealed
        || final_source.control.destination_state != crate::DestinationState::Empty
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    Ok(ManagedActivationAdmissionReport {
        activation_operation_id: activation_operation_id.to_owned(),
        request_digest: transition.request_digest,
        pending_revision: transition.revision,
        transfer_id: grant.binding.transfer_id.clone(),
        stage_operation_id: stage_operation_id.to_owned(),
        stage_request_digest: verified.report.stage_request_digest.clone(),
        stage_tree_sha256: verified.report.stage_tree_sha256.clone(),
        destination_state: "STAGED".to_owned(),
        writer_ownership: "NOT_GRANTED".to_owned(),
    })
}

pub fn publish_managed_destination_activation_verified(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
) -> Result<ManagedTargetActivationReport, BundleImportError> {
    ensure_atomic_publish_available()?;
    let source_db = absolute_path(source_db.as_ref())?;
    let candidate_dir = absolute_path(candidate_dir.as_ref())?;
    let target = canonical_target_path(target_dir.as_ref(), true)?;
    reject_raw_parent_component(&target)?;
    validate_stage_binding_inputs(
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
    )?;
    validate_admission_operation_ids(&[
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
    ])?;
    require_regular_file(&source_db)?;
    require_real_directory(&candidate_dir)?;
    require_real_directory(&target).map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let source_root = admission_canonical_authority_root(source_registry)?;
    let destination_root = admission_canonical_authority_root(destination_registry)?;
    if source_root != destination_root {
        return Err(BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    if source_registry.key() == destination_registry.key()
        || source_registry.key().world_id() != destination_registry.key().world_id()
        || source_registry.key().branch_id() != destination_registry.key().branch_id()
    {
        return Err(BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    if grant.binding.source_instance_id != source_registry.key().device_instance_id()
        || grant.binding.destination_instance_id != destination_registry.key().device_instance_id()
        || grant.binding.branch_id != source_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }

    let published_dir = activation_published_dir(&target, activation_operation_id)?;
    activation_fault_gate("BEFORE_PAIR_LOCKS")?;
    let locks = crate::authority_fence::ActivationAdmissionLocks::acquire(
        source_registry,
        destination_registry,
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    activation_fault_gate("AFTER_PAIR_LOCKS_BEFORE_VERIFY")?;
    let source_control = crate::authority_registry::read_control_connection(
        locks.source_connection(),
        source_registry.key(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    let destination_control = crate::authority_registry::read_control_connection(
        locks.destination_connection(),
        destination_registry.key(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    if source_control.state == crate::AuthorityState::TransferUncertain
        || destination_control.state == crate::AuthorityState::TransferUncertain
    {
        return Err(BundleImportError::new("TRANSFER_UNCERTAIN"));
    }

    let operations = read_registry_operations_connection(locks.destination_connection())?;
    let final_operation = operations.iter().find(|operation| {
        operation.record.operation_id == activation_operation_id
            && operation.record.phase == crate::TransferPhase::DestinationActivePaused
    });
    if final_operation.is_some()
        || (destination_control.state == crate::AuthorityState::Active
            && destination_control.destination_state == crate::DestinationState::ActivePaused)
    {
        let Some(final_operation) = final_operation else {
            return Err(BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"));
        };
        let Some(pending_operation) = operations.iter().find(|operation| {
            operation.record.phase == crate::TransferPhase::ActivationPending
                && operation.record.operation_id == activation_operation_id
        }) else {
            return Err(BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"));
        };
        let Some(staged_operation) = operations.iter().find(|operation| {
            operation.record.phase == crate::TransferPhase::DestinationStaged
                && operation.record.operation_id == stage_operation_id
        }) else {
            return Err(BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"));
        };
        validate_final_retry_inputs(
            final_operation,
            pending_operation,
            staged_operation,
            &destination_control,
            grant,
            source_registry,
            destination_registry,
            source_sealing_operation_id,
            source_sealed_operation_id,
            prepare_operation_id,
            stage_operation_id,
            activation_operation_id,
            expected_probe_operation_id,
            &target,
        )?;
        if source_control.state != crate::AuthorityState::Sealed
            || source_control.destination_state != crate::DestinationState::Empty
        {
            return Err(BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"));
        }
        let artifact = read_published_activation(
            &published_dir,
            destination_registry,
            grant,
            activation_operation_id,
            expected_probe_operation_id,
            None,
            destination_control.writer_generation,
        )
        .map_err(|error| {
            if error.code() == "ACTIVATION_RECOVERY_UNCERTAIN" {
                error
            } else {
                BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN")
            }
        })?;
        if destination_control.revision != final_operation.record.revision
            || final_operation.receipt.as_ref()
                != Some(&crate::TransferEvidence::Activation(
                    artifact.activation_receipt.clone(),
                ))
        {
            return Err(BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"));
        }
        locks
            .commit_destination()
            .map_err(|error| BundleImportError::new(error.code()))?;
        activation_fault_gate("AFTER_FINAL_REGISTRY_COMMIT_BEFORE_RESPONSE")?;
        return Ok(ManagedTargetActivationReport {
            activation_operation_id: activation_operation_id.to_owned(),
            transfer_id: grant.binding.transfer_id.clone(),
            published_dir,
            world_db: artifact.world_db,
            destination_revision: destination_control.revision,
            destination_state: "ACTIVE_PAUSED".to_owned(),
            world_run_state: artifact.proof.run_state,
            writer_ownership: "TARGET_ONLY".to_owned(),
            source_state: "SEALED".to_owned(),
            activation_receipt: artifact.activation_receipt,
        });
    }
    if source_control.state != crate::AuthorityState::Sealed
        || source_control.destination_state != crate::DestinationState::Empty
        || destination_control.state != crate::AuthorityState::Inactive
        || destination_control.destination_state != crate::DestinationState::Staged
        || destination_control.destination_offer.as_ref() != Some(&grant.offer)
        || source_control.writer_generation != grant.binding.source_generation
        || destination_control.writer_generation != grant.binding.target_generation
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    if operations.iter().any(|operation| {
        operation.record.operation_id == activation_operation_id
            && operation.record.phase != crate::TransferPhase::ActivationPending
    }) {
        return Err(BundleImportError::new("IDEMPOTENCY_MISMATCH"));
    }
    if let Some(other_pending) = operations
        .iter()
        .find(|operation| operation.record.phase == crate::TransferPhase::ActivationPending)
    {
        if other_pending.record.operation_id != activation_operation_id {
            return Err(BundleImportError::new("WRITER_CONFLICT"));
        }
    }

    let source_guard = locks.source_guard();
    // Publication holds the same pair reservation as the admission and inherits
    // its constraint: on POSIX, closing any descriptor for a locked inode
    // releases every `fcntl` lock this process holds on it. Every authority
    // family byte read in this window therefore comes from the connections that
    // already own the locks.
    let authority_family_reader = ReservedFamilyReader::new(
        source_registry,
        source_guard.connection(),
        destination_registry,
        locks.destination_connection(),
    );
    let verified = verify_pending_activation(
        &source_db,
        &candidate_dir,
        source_registry,
        destination_registry,
        &source_guard,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &target,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
        &source_control,
        &destination_control,
        &operations,
        &authority_family_reader,
    )?;
    let pending = verified.pending.clone();
    let stage_tree = stage_tree_sha256(
        &target,
        &verified.verified.scan.payload.stage_db_file,
        verified
            .verified
            .scan
            .payload
            .wp3c_registry_db_file
            .as_deref(),
    )?;
    if stage_tree != verified.verified.report.stage_tree_sha256 {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }

    let artifact = if path_is_present(&published_dir) {
        read_published_activation(
            &published_dir,
            destination_registry,
            grant,
            activation_operation_id,
            expected_probe_operation_id,
            Some(
                verified
                    .verified
                    .scan
                    .payload
                    .wp3c_registry_db_file
                    .is_some(),
            ),
            destination_control.writer_generation,
        )?
    } else {
        let attempt_dir = create_activation_attempt_dir(
            &target
                .parent()
                .ok_or_else(|| BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT"))?,
            activation_operation_id,
        )?;
        prepare_private_activation_artifact(
            &attempt_dir,
            &published_dir,
            &target,
            &verified.verified.scan,
            destination_registry,
            grant,
            activation_operation_id,
            expected_probe_operation_id,
            &destination_control,
        )?;
        activation_fault_gate("AFTER_WORLD_COMMIT_BEFORE_PUBLISH")?;
        activation_fault_gate("BEFORE_DIRECTORY_RENAME")?;
        publish_no_replace(&attempt_dir, &published_dir).map_err(|error| {
            if error.code() == "PREPARE_CONFLICT" {
                BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT")
            } else {
                error
            }
        })?;
        sync_directory(
            published_dir
                .parent()
                .ok_or_else(|| BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT"))?,
        )?;
        activation_fault_gate("AFTER_DIRECTORY_RENAME_BEFORE_FINAL_REGISTRY")?;
        read_published_activation(
            &published_dir,
            destination_registry,
            grant,
            activation_operation_id,
            expected_probe_operation_id,
            Some(
                verified
                    .verified
                    .scan
                    .payload
                    .wp3c_registry_db_file
                    .is_some(),
            ),
            destination_control.writer_generation,
        )?
    };
    if artifact.proof.semantic_state_hash
        != grant
            .binding
            .semantic_state_hash
            .clone()
            .unwrap_or_default()
        || artifact.proof.history_hash != grant.binding.history_hash.clone().unwrap_or_default()
        || artifact.proof.bundle_digest != grant.binding.bundle_digest.clone().unwrap_or_default()
    {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    if stage_tree_sha256(
        &target,
        &verified.verified.scan.payload.stage_db_file,
        verified
            .verified
            .scan
            .payload
            .wp3c_registry_db_file
            .as_deref(),
    )? != verified.verified.report.stage_tree_sha256
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }

    let current_source = crate::authority_registry::read_control_connection(
        locks.source_connection(),
        source_registry.key(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    if current_source != source_control
        || current_source.state != crate::AuthorityState::Sealed
        || current_source.destination_state != crate::DestinationState::Empty
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    let final_pending = read_registry_operations_connection(locks.destination_connection())?
        .into_iter()
        .find(|operation| {
            operation.record.phase == crate::TransferPhase::ActivationPending
                && operation.record.operation_id == activation_operation_id
        })
        .ok_or_else(|| BundleImportError::new("REGISTRY_STATE"))?;
    if final_pending != pending {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    let transition = destination_registry
        .finalize_activation_verified_in_transaction(
            locks.destination_connection(),
            &final_pending.request,
            &final_pending.record.request_digest,
            &artifact.activation_receipt,
            &artifact.probe,
            &artifact.proof,
        )
        .map_err(|error| BundleImportError::new(error.code()))?;
    activation_fault_gate("BEFORE_FINAL_REGISTRY_COMMIT")?;
    if transition.phase != crate::TransferPhase::DestinationActivePaused {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    locks
        .commit_destination()
        .map_err(|error| BundleImportError::new(error.code()))?;
    activation_fault_gate("AFTER_FINAL_REGISTRY_COMMIT_BEFORE_RESPONSE")?;

    let final_source = read_registry_snapshot(source_registry)?;
    let final_destination = read_registry_snapshot(destination_registry)?;
    let final_operation = final_destination
        .operations
        .iter()
        .find(|operation| {
            operation.record.phase == crate::TransferPhase::DestinationActivePaused
                && operation.record.operation_id == activation_operation_id
        })
        .ok_or_else(|| BundleImportError::new("STALE_REVISION"))?;
    if final_source.control.state != crate::AuthorityState::Sealed
        || final_source.control.destination_state != crate::DestinationState::Empty
        || final_destination.control.state != crate::AuthorityState::Active
        || final_destination.control.destination_state != crate::DestinationState::ActivePaused
        || final_destination.control.revision != final_operation.record.revision
        || final_operation.record.request_digest != final_pending.record.request_digest
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    let final_artifact = read_published_activation(
        &published_dir,
        destination_registry,
        grant,
        activation_operation_id,
        expected_probe_operation_id,
        Some(
            verified
                .verified
                .scan
                .payload
                .wp3c_registry_db_file
                .is_some(),
        ),
        final_destination.control.writer_generation,
    )?;
    Ok(ManagedTargetActivationReport {
        activation_operation_id: activation_operation_id.to_owned(),
        transfer_id: grant.binding.transfer_id.clone(),
        published_dir,
        world_db: final_artifact.world_db,
        destination_revision: final_destination.control.revision,
        destination_state: "ACTIVE_PAUSED".to_owned(),
        world_run_state: final_artifact.proof.run_state,
        writer_ownership: "TARGET_ONLY".to_owned(),
        source_state: "SEALED".to_owned(),
        activation_receipt: final_artifact.activation_receipt,
    })
}

pub fn release_managed_source_verified(
    source_db: impl AsRef<Path>,
    candidate_dir: impl AsRef<Path>,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: impl AsRef<Path>,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
    release_operation_id: &str,
) -> Result<ManagedSourceReleaseReport, BundleImportError> {
    ensure_atomic_publish_available()?;
    let source_db = absolute_path(source_db.as_ref())?;
    let candidate_dir = absolute_path(candidate_dir.as_ref())?;
    reject_raw_parent_component(&source_db)?;
    reject_raw_parent_component(&candidate_dir)?;
    reject_raw_parent_component(target_dir.as_ref())?;
    let target = canonical_target_path(target_dir.as_ref(), true)?;
    require_real_directory(&target).map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    validate_stage_binding_inputs(
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
    )?;
    validate_admission_operation_ids(&[
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
        release_operation_id,
    ])?;
    if [
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
    ]
    .contains(&release_operation_id)
    {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    let source_root = admission_canonical_authority_root(source_registry)?;
    let destination_root = admission_canonical_authority_root(destination_registry)?;
    if source_root != destination_root
        || source_registry.key() == destination_registry.key()
        || source_registry.key().world_id() != destination_registry.key().world_id()
        || source_registry.key().branch_id() != destination_registry.key().branch_id()
    {
        return Err(BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    if grant.binding.source_instance_id != source_registry.key().device_instance_id()
        || grant.binding.destination_instance_id != destination_registry.key().device_instance_id()
        || grant.binding.branch_id != source_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }

    let published_dir = activation_published_dir(&target, activation_operation_id)?;
    source_release_fault_gate("BEFORE_PAIR_LOCKS")?;
    let locks = crate::authority_fence::ActivationAdmissionLocks::acquire(
        source_registry,
        destination_registry,
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    source_release_fault_gate("AFTER_PAIR_LOCKS_BEFORE_PROOF")?;
    let source_control = crate::authority_registry::read_control_connection(
        locks.source_connection(),
        source_registry.key(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    let destination_control = crate::authority_registry::read_control_connection(
        locks.destination_connection(),
        destination_registry.key(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    if source_control.state == crate::AuthorityState::TransferUncertain
        || destination_control.state == crate::AuthorityState::TransferUncertain
    {
        return Err(BundleImportError::new("TRANSFER_UNCERTAIN"));
    }
    let source_operations = read_registry_operations_connection(locks.source_connection())?;
    let destination_operations =
        read_registry_operations_connection(locks.destination_connection())?;
    let destination_proof = verify_destination_release_registry(
        &target,
        source_registry,
        destination_registry,
        &destination_control,
        &destination_operations,
        grant,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
    )?;

    if source_control.state == crate::AuthorityState::Released {
        let report = verify_source_release_retry(
            &source_control,
            &source_operations,
            release_operation_id,
            grant,
            &destination_proof,
            destination_registry.key_digest().as_str(),
        )?;
        locks
            .commit_source()
            .map_err(|error| BundleImportError::new(error.code()))?;
        return Ok(report);
    }
    if source_control.state != crate::AuthorityState::Sealed
        || source_control.destination_state != crate::DestinationState::Empty
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    if source_operations
        .iter()
        .chain(destination_operations.iter())
        .any(|operation| operation.record.operation_id == release_operation_id)
    {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    require_regular_file(&source_db)?;
    require_real_directory(&candidate_dir)?;
    let source_guard = locks.source_guard();
    let fresh_grant = crate::bundle::issue_managed_transfer_grant_verified_reserved_source(
        &source_db,
        &candidate_dir,
        source_registry,
        &source_guard,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant.offer.clone(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    if fresh_grant != *grant {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }

    let stage_tree = verify_release_stage_files(&target, &destination_proof.stage_payload)?;
    if stage_tree != destination_proof.stage_payload.stage_tree_sha256 {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let artifact = read_published_activation(
        &published_dir,
        destination_registry,
        grant,
        activation_operation_id,
        expected_probe_operation_id,
        Some(
            destination_proof
                .stage_payload
                .wp3c_registry_db_file
                .is_some(),
        ),
        destination_control.writer_generation,
    )
    .map_err(|_| BundleImportError::new("SOURCE_RELEASE_REQUIRES_PRISTINE_TARGET"))?;
    if destination_proof.final_operation.receipt.as_ref()
        != Some(&crate::TransferEvidence::Activation(
            artifact.activation_receipt.clone(),
        ))
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    source_release_fault_gate("AFTER_TARGET_PROOF_BEFORE_SOURCE_RELEASE")?;

    let release_request = build_source_release_request(
        release_operation_id,
        &source_control,
        grant,
        &artifact.activation_receipt,
        &destination_proof.final_operation.record.request_digest,
        destination_registry.key_digest().as_str(),
    )?;
    let release_digest = release_request
        .request_digest()
        .map_err(|error| BundleImportError::new(error.code()))?;
    let transition = source_registry
        .release_source_verified_in_transaction(
            locks.source_connection(),
            &release_request,
            &release_digest,
            &grant.binding,
            &artifact.activation_receipt,
            &artifact.proof,
        )
        .map_err(|error| BundleImportError::new(error.code()))?;
    if transition.phase != crate::TransferPhase::SourceReleased {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    source_release_fault_gate("AFTER_SOURCE_RELEASE_INSERT_BEFORE_COMMIT")?;
    locks
        .commit_source()
        .map_err(|error| BundleImportError::new(error.code()))?;
    source_release_fault_gate("AFTER_SOURCE_COMMIT_BEFORE_RESPONSE")?;

    let final_source = read_registry_snapshot(source_registry)?;
    let final_destination = read_registry_snapshot(destination_registry)?;
    if final_destination.control != destination_control
        || final_destination.operations != destination_operations
        || final_source.control.state != crate::AuthorityState::Released
        || final_source.control.destination_state != crate::DestinationState::Empty
        || final_source.operations.len() != source_operations.len() + 1
        || stage_tree_sha256(
            &target,
            &destination_proof.stage_payload.stage_db_file,
            destination_proof
                .stage_payload
                .wp3c_registry_db_file
                .as_deref(),
        )? != destination_proof.stage_payload.stage_tree_sha256
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    let release_operation = final_source
        .operations
        .iter()
        .find(|operation| operation.record.operation_id == release_operation_id)
        .ok_or_else(|| BundleImportError::new("STALE_REVISION"))?;
    if release_operation.record.phase != crate::TransferPhase::SourceReleased
        || release_operation.record.request_digest != release_digest
        || release_operation.request != release_request
        || release_operation.receipt.as_ref()
            != Some(&crate::TransferEvidence::Release(
                artifact.activation_receipt.clone(),
            ))
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    Ok(ManagedSourceReleaseReport {
        release_operation_id: release_operation_id.to_owned(),
        transfer_id: grant.binding.transfer_id.clone(),
        source_revision: final_source.control.revision,
        source_state: "RELEASED".to_owned(),
        destination_state: "ACTIVE_PAUSED".to_owned(),
        activation_receipt: artifact.activation_receipt,
    })
}

struct VerifiedReleaseDestination {
    final_operation: RegistryOperationSnapshot,
    stage_payload: StageBindingPayload,
    activation_receipt: crate::ActivationReceipt,
}

fn verify_destination_release_registry(
    target_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    destination_control: &crate::WriterControl,
    operations: &[RegistryOperationSnapshot],
    grant: &crate::TransferGrant,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    prepare_operation_id: &str,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
) -> Result<VerifiedReleaseDestination, BundleImportError> {
    if destination_control.state != crate::AuthorityState::Active
        || destination_control.destination_state != crate::DestinationState::ActivePaused
        || operations.len() != 4
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    let offered = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::DestinationOffered)
        .cloned()
        .collect::<Vec<_>>();
    let staged = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::DestinationStaged)
        .cloned()
        .collect::<Vec<_>>();
    let pending = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::ActivationPending)
        .cloned()
        .collect::<Vec<_>>();
    let finals = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::DestinationActivePaused)
        .cloned()
        .collect::<Vec<_>>();
    if offered.len() != 1 || staged.len() != 1 || pending.len() != 1 || finals.len() != 1 {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    let offered = offered.into_iter().next().expect("one offered operation");
    let staged = staged.into_iter().next().expect("one staged operation");
    let pending = pending.into_iter().next().expect("one pending operation");
    let final_operation = finals.into_iter().next().expect("one final operation");
    if offered.request.binding.is_some()
        || offered.request.evidence
            != Some(crate::TransferEvidence::DestinationOffer(
                grant.offer.clone(),
            ))
        || offered.receipt.is_some()
        || destination_control.destination_offer.as_ref() != Some(&grant.offer)
        || staged.record.operation_id != stage_operation_id
        || staged.request.operation_id != stage_operation_id
        || staged.request.binding.as_ref() != Some(&grant.binding)
        || staged.request.evidence != Some(crate::TransferEvidence::TransferGrant(grant.clone()))
        || staged.receipt.as_ref() != Some(&crate::TransferEvidence::TransferGrant(grant.clone()))
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    validate_final_retry_inputs(
        &final_operation,
        &pending,
        &staged,
        destination_control,
        grant,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        activation_operation_id,
        expected_probe_operation_id,
        target_dir,
    )
    .or_else(|error| {
        if error.code() == "ACTIVATION_RECOVERY_UNCERTAIN" {
            Err(error)
        } else {
            Err(BundleImportError::new("TRANSFER_MISMATCH"))
        }
    })?;
    let stage_payload: StageBindingPayload = serde_json::from_value(staged.request.payload.clone())
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if stage_payload.schema != "rw.managed-registry-stage/0.1"
        || stage_payload.stage_operation_id != stage_operation_id
        || stage_payload.prepare_operation_id != prepare_operation_id
        || stage_payload.destination_offered_operation_id != offered.record.operation_id
        || stage_payload.destination_offered_request_digest != offered.record.request_digest
        || stage_payload.destination_revision_at_prepare != offered.record.revision.to_string()
        || stage_payload.target_dir_path_sha256 != canonical_path_digest(target_dir)?
        || stage_payload.target_authority_root_path_sha256
            != canonical_path_digest(&canonical_authority_root(destination_registry)?)?
        || stage_payload.grant_sha256 != grant_digest(grant)?
        || stage_payload.bundle_digest != grant.binding.bundle_digest.clone().unwrap_or_default()
        || stage_payload.source_sealing_operation_id != source_sealing_operation_id
        || stage_payload.source_sealed_operation_id != source_sealed_operation_id
        || stage_payload.transfer_id != grant.binding.transfer_id
        || stage_payload.world_id != source_registry.key().world_id()
        || stage_payload.branch_id != grant.binding.branch_id
        || stage_payload.source_instance_id != grant.binding.source_instance_id
        || stage_payload.destination_instance_id != grant.binding.destination_instance_id
        || stage_payload.target_generation != grant.binding.target_generation.to_string()
        || stage_payload.writer_ownership != "NOT_GRANTED"
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let activation_receipt = match final_operation.receipt.as_ref() {
        Some(crate::TransferEvidence::Activation(receipt)) => receipt.clone(),
        _ => return Err(BundleImportError::new("TRANSFER_MISMATCH")),
    };
    if activation_receipt.activation_operation_id != activation_operation_id
        || final_operation.record.revision != destination_control.revision
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    Ok(VerifiedReleaseDestination {
        final_operation,
        stage_payload,
        activation_receipt,
    })
}

fn verify_release_stage_files(
    target_dir: &Path,
    payload: &StageBindingPayload,
) -> Result<String, BundleImportError> {
    let stage_db = target_dir.join(&payload.stage_db_file);
    let managed = target_dir.join("managed_prepare_receipt.json");
    let stage_receipt = target_dir.join("stage_receipt.json");
    if file_sha256(&stage_db)? != payload.stage_db_sha256
        || file_sha256(&managed)? != payload.managed_prepare_receipt_sha256
        || file_sha256(&stage_receipt)? != payload.stage_receipt_sha256
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    if let Some(registry_file) = payload.wp3c_registry_db_file.as_deref() {
        if payload.wp3c_registry_db_sha256.as_deref()
            != Some(file_sha256(&target_dir.join(registry_file))?.as_str())
        {
            return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
        }
    }
    stage_tree_sha256(
        target_dir,
        &payload.stage_db_file,
        payload.wp3c_registry_db_file.as_deref(),
    )
}

fn build_source_release_request(
    release_operation_id: &str,
    source_control: &crate::WriterControl,
    grant: &crate::TransferGrant,
    activation_receipt: &crate::ActivationReceipt,
    destination_activation_request_digest: &str,
    destination_authority_key_digest: &str,
) -> Result<crate::TransitionRequest, BundleImportError> {
    let payload = json!({
        "schema": "rw.managed-source-release/0.1",
        "release_operation_id": release_operation_id,
        "activation_operation_id": activation_receipt.activation_operation_id,
        "destination_activation_request_digest": destination_activation_request_digest,
        "transfer_id": grant.binding.transfer_id,
        "destination_authority_key_digest": destination_authority_key_digest,
    });
    crate::TransitionRequest::new_with_binding(
        release_operation_id,
        source_control.writer_generation,
        source_control.revision,
        grant.binding.clone(),
        payload,
    )
    .map_err(|error| BundleImportError::new(error.code()))?
    .with_evidence(crate::TransferEvidence::Release(activation_receipt.clone()))
    .map_err(|error| BundleImportError::new(error.code()))
}

fn verify_source_release_retry(
    source_control: &crate::WriterControl,
    source_operations: &[RegistryOperationSnapshot],
    release_operation_id: &str,
    grant: &crate::TransferGrant,
    destination: &VerifiedReleaseDestination,
    destination_authority_key_digest: &str,
) -> Result<ManagedSourceReleaseReport, BundleImportError> {
    let releases = source_operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::SourceReleased)
        .collect::<Vec<_>>();
    if releases.len() != 1 || source_operations.len() != 3 {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    let release = releases[0];
    if release.record.operation_id != release_operation_id {
        return Err(BundleImportError::new("IDEMPOTENCY_MISMATCH"));
    }
    let request = build_source_release_request(
        release_operation_id,
        &crate::WriterControl {
            writer_generation: source_control.writer_generation,
            revision: release.request.expected_revision,
            state: crate::AuthorityState::Sealed,
            destination_state: crate::DestinationState::Empty,
            transfer_binding: Some(grant.binding.clone()),
            destination_offer: None,
        },
        grant,
        &destination.activation_receipt,
        &destination.final_operation.record.request_digest,
        destination_authority_key_digest,
    )
    .map_err(|_| BundleImportError::new("IDEMPOTENCY_MISMATCH"))?;
    let digest = request
        .request_digest()
        .map_err(|_| BundleImportError::new("IDEMPOTENCY_MISMATCH"))?;
    if source_control.state != crate::AuthorityState::Released
        || source_control.destination_state != crate::DestinationState::Empty
        || release.request.expected_generation != source_control.writer_generation
        || release.request.expected_revision.checked_add(1) != Some(source_control.revision)
        || release.record.request_digest != digest
        || release.record.revision != source_control.revision
        || release.request != request
        || release.receipt.as_ref()
            != Some(&crate::TransferEvidence::Release(
                destination.activation_receipt.clone(),
            ))
    {
        return Err(BundleImportError::new("IDEMPOTENCY_MISMATCH"));
    }
    Ok(ManagedSourceReleaseReport {
        release_operation_id: release_operation_id.to_owned(),
        transfer_id: grant.binding.transfer_id.clone(),
        source_revision: source_control.revision,
        source_state: "RELEASED".to_owned(),
        destination_state: "ACTIVE_PAUSED".to_owned(),
        activation_receipt: destination.activation_receipt.clone(),
    })
}

struct VerifiedPendingActivation {
    verified: VerifiedManagedStage,
    pending: RegistryOperationSnapshot,
}

fn verify_pending_activation(
    source_db: &Path,
    candidate_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_guard: &crate::authority_fence::AdmissionSourceGuard<'_>,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: &Path,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
    source_control: &crate::WriterControl,
    destination_control: &crate::WriterControl,
    operations: &[RegistryOperationSnapshot],
    family_reader: &ReservedFamilyReader<'_>,
) -> Result<VerifiedPendingActivation, BundleImportError> {
    if source_guard.key() != source_registry.key()
        || operations.len() != 3
        || destination_control.revision == 0
    {
        return Err(BundleImportError::new("STAGE_BINDING_CONFLICT"));
    }
    let offered = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::DestinationOffered)
        .cloned()
        .collect::<Vec<_>>();
    let staged = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::DestinationStaged)
        .cloned()
        .collect::<Vec<_>>();
    let pending = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::ActivationPending)
        .cloned()
        .collect::<Vec<_>>();
    let next_stage_revision = staged
        .first()
        .and_then(|operation| operation.record.revision.checked_add(1))
        .ok_or_else(|| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if offered.len() != 1
        || staged.len() != 1
        || pending.len() != 1
        || staged[0].record.operation_id != stage_operation_id
        || pending[0].record.operation_id != activation_operation_id
        || destination_control.revision != next_stage_revision
        || pending[0].record.revision != destination_control.revision
        || pending[0].record.writer_generation != destination_control.writer_generation
        || pending[0].request.expected_revision != staged[0].record.revision
        || pending[0].request.expected_generation != destination_control.writer_generation
        || pending[0].request.binding.as_ref() != Some(&grant.binding)
        || pending[0].receipt.is_some()
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let source_guard_key = source_guard.key().clone();
    let preflight = build_staged_preflight(
        source_db,
        candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target_dir,
        destination_control,
        source_control,
        &offered[0],
        // Publication is a reserved verifier as well: a transient path read of
        // either authority family here would release the pair lock this
        // operation is still about to commit against.
        Some(family_reader),
        |source_db,
         candidate_dir,
         source_registry,
         _destination_registry,
         source_sealing_operation_id,
         source_sealed_operation_id,
         offer| {
            if source_guard.key() != &source_guard_key {
                return Err(BundleImportError::new("TRANSFER_MISMATCH"));
            }
            crate::bundle::issue_managed_transfer_grant_verified_reserved_source(
                source_db,
                candidate_dir,
                source_registry,
                source_guard,
                source_sealing_operation_id,
                source_sealed_operation_id,
                offer.clone(),
            )
            .map_err(|error| BundleImportError::new(error.code()))
        },
    )?;
    let mut scan = build_stage_binding_scan(
        preflight,
        source_registry,
        destination_registry,
        grant,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        offered[0].clone(),
    )?;
    scan.destination_control = destination_control.clone();
    let expected_stage_request = crate::TransitionRequest::new_with_binding(
        stage_operation_id.to_owned(),
        destination_control.writer_generation,
        offered[0].record.revision,
        grant.binding.clone(),
        serde_json::to_value(&scan.payload)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
    )
    .map_err(|error| BundleImportError::new(error.code()))?
    .with_evidence(crate::TransferEvidence::TransferGrant(grant.clone()))
    .map_err(|error| BundleImportError::new(error.code()))?;
    let expected_stage_digest = expected_stage_request
        .request_digest()
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if staged[0].record.request_digest != expected_stage_digest
        || staged[0].request != expected_stage_request
        || staged[0].record.details != expected_stage_request.payload
        || staged[0].receipt != Some(crate::TransferEvidence::TransferGrant(grant.clone()))
        || next_stage_revision != destination_control.revision
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let expected_pending = build_activation_pending_request(
        activation_operation_id,
        expected_probe_operation_id,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        &expected_stage_digest,
        &scan.payload,
        target_dir,
        source_registry,
        destination_registry,
        grant,
        destination_control,
    )?;
    let expected_pending_digest = expected_pending
        .request_digest()
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if pending[0].request != expected_pending
        || pending[0].record.request_digest != expected_pending_digest
        || pending[0].record.details != expected_pending.payload
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    Ok(VerifiedPendingActivation {
        verified: VerifiedManagedStage {
            report: ManagedDestinationStageReport {
                stage_operation_id: stage_operation_id.to_owned(),
                prepare_operation_id: prepare_operation_id.to_owned(),
                transfer_id: grant.binding.transfer_id.clone(),
                destination_revision: destination_control.revision,
                stage_request_digest: expected_stage_digest,
                stage_tree_sha256: scan.payload.stage_tree_sha256.clone(),
                destination_stage: "STAGED".to_owned(),
                writer_ownership: "NOT_GRANTED".to_owned(),
            },
            scan,
        },
        pending: pending[0].clone(),
    })
}

fn build_activation_pending_request(
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    prepare_operation_id: &str,
    stage_operation_id: &str,
    stage_request_digest: &str,
    payload: &StageBindingPayload,
    target_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    grant: &crate::TransferGrant,
    destination_control: &crate::WriterControl,
) -> Result<crate::TransitionRequest, BundleImportError> {
    let pending_payload = serde_json::json!({
        "schema": "rw.managed-activation-admission/0.1",
        "activation_operation_id": activation_operation_id,
        "expected_probe_operation_id": expected_probe_operation_id,
        "source_sealing_operation_id": source_sealing_operation_id,
        "source_sealed_operation_id": source_sealed_operation_id,
        "prepare_operation_id": prepare_operation_id,
        "stage_operation_id": stage_operation_id,
        "stage_request_digest": stage_request_digest,
        "stage_tree_sha256": payload.stage_tree_sha256,
        "target_dir_path_sha256": canonical_path_digest(target_dir)?,
        "source_authority_key_digest": source_registry.key_digest(),
        "destination_authority_key_digest": destination_registry.key_digest(),
        "transfer_id": grant.binding.transfer_id,
    });
    crate::TransitionRequest::new_with_binding(
        activation_operation_id.to_owned(),
        destination_control.writer_generation,
        destination_control.revision - 1,
        grant.binding.clone(),
        pending_payload,
    )
    .map_err(|error| BundleImportError::new(error.code()))?
    .with_evidence(crate::TransferEvidence::ActivationPending {
        grant: grant.clone(),
        expected_probe_operation_id: expected_probe_operation_id.to_owned(),
    })
    .map_err(|error| BundleImportError::new(error.code()))
}

fn validate_final_retry_inputs(
    final_operation: &RegistryOperationSnapshot,
    pending_operation: &RegistryOperationSnapshot,
    staged_operation: &RegistryOperationSnapshot,
    destination_control: &crate::WriterControl,
    grant: &crate::TransferGrant,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    prepare_operation_id: &str,
    stage_operation_id: &str,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
    target_dir: &Path,
) -> Result<(), BundleImportError> {
    let Some(payload) = pending_operation.request.payload.as_object() else {
        return Err(BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"));
    };
    let expected_keys = BTreeSet::from([
        "schema",
        "activation_operation_id",
        "expected_probe_operation_id",
        "source_sealing_operation_id",
        "source_sealed_operation_id",
        "prepare_operation_id",
        "stage_operation_id",
        "stage_request_digest",
        "stage_tree_sha256",
        "target_dir_path_sha256",
        "source_authority_key_digest",
        "destination_authority_key_digest",
        "transfer_id",
    ]);
    if payload.keys().map(String::as_str).collect::<BTreeSet<_>>() != expected_keys
        || pending_operation.record.operation_id != activation_operation_id
        || pending_operation.record.phase != crate::TransferPhase::ActivationPending
        || pending_operation.request.operation_id != activation_operation_id
        || pending_operation.request.binding.as_ref() != Some(&grant.binding)
        || pending_operation.request.expected_generation != destination_control.writer_generation
        || pending_operation.request.expected_revision.checked_add(1)
            != Some(pending_operation.record.revision)
        || pending_operation.record.revision.checked_add(1) != Some(final_operation.record.revision)
        || final_operation.record.operation_id != activation_operation_id
        || final_operation.record.phase != crate::TransferPhase::DestinationActivePaused
        || final_operation.request != pending_operation.request
        || final_operation.record.request_digest != pending_operation.record.request_digest
        || pending_operation.request.request_digest().ok().as_deref()
            != Some(pending_operation.record.request_digest.as_str())
        || staged_operation.record.operation_id != stage_operation_id
        || staged_operation.record.phase != crate::TransferPhase::DestinationStaged
        || payload.get("schema").and_then(Value::as_str)
            != Some("rw.managed-activation-admission/0.1")
        || payload
            .get("activation_operation_id")
            .and_then(Value::as_str)
            != Some(activation_operation_id)
        || payload
            .get("expected_probe_operation_id")
            .and_then(Value::as_str)
            != Some(expected_probe_operation_id)
        || payload
            .get("source_sealing_operation_id")
            .and_then(Value::as_str)
            != Some(source_sealing_operation_id)
        || payload
            .get("source_sealed_operation_id")
            .and_then(Value::as_str)
            != Some(source_sealed_operation_id)
        || payload.get("prepare_operation_id").and_then(Value::as_str) != Some(prepare_operation_id)
        || payload.get("stage_operation_id").and_then(Value::as_str) != Some(stage_operation_id)
        || payload.get("stage_request_digest").and_then(Value::as_str)
            != Some(staged_operation.record.request_digest.as_str())
        || payload
            .get("stage_tree_sha256")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        || payload
            .get("target_dir_path_sha256")
            .and_then(Value::as_str)
            != Some(
                canonical_path_digest(target_dir)
                    .map_err(|_| BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"))?
                    .as_str(),
            )
        || payload
            .get("source_authority_key_digest")
            .and_then(Value::as_str)
            != Some(source_registry.key_digest().as_str())
        || payload
            .get("destination_authority_key_digest")
            .and_then(Value::as_str)
            != Some(destination_registry.key_digest().as_str())
        || payload.get("transfer_id").and_then(Value::as_str)
            != Some(grant.binding.transfer_id.as_str())
        || pending_operation.request.evidence
            != Some(crate::TransferEvidence::ActivationPending {
                grant: grant.clone(),
                expected_probe_operation_id: expected_probe_operation_id.to_owned(),
            })
        || destination_control.destination_offer.as_ref() != Some(&grant.offer)
    {
        return Err(BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"));
    }
    Ok(())
}

struct PublishedActivation {
    world_db: PathBuf,
    probe: crate::ProbeImportReadback,
    activation_receipt: crate::ActivationReceipt,
    proof: crate::authority_registry::VerifiedPublishedArtifactProof,
}

fn activation_published_dir(
    target_dir: &Path,
    activation_operation_id: &str,
) -> Result<PathBuf, BundleImportError> {
    let digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(activation_operation_id.as_bytes()))
    );
    Ok(target_dir
        .parent()
        .ok_or_else(|| BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT"))?
        .join(format!("rw-published-{digest}")))
}

fn create_activation_attempt_dir(
    parent: &Path,
    activation_operation_id: &str,
) -> Result<PathBuf, BundleImportError> {
    require_real_directory(parent)?;
    let operation_digest = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(activation_operation_id.as_bytes()))
    );
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT"))?
        .as_nanos();
    for attempt in 0..16_u32 {
        let candidate = parent.join(format!(
            ".rw-activation-attempt-{operation_digest}-{nonce}-{attempt}"
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT")),
        }
    }
    Err(BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT"))
}

fn prepare_private_activation_artifact(
    attempt_dir: &Path,
    published_dir: &Path,
    stage_dir: &Path,
    scan: &StageBindingScan,
    destination_registry: &crate::AuthorityRegistry,
    grant: &crate::TransferGrant,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
    destination_control: &crate::WriterControl,
) -> Result<(), BundleImportError> {
    let stage_world = stage_dir.join(&scan.payload.stage_db_file);
    ensure_sidecars_absent(&stage_world)?;
    require_regular_file(&stage_world)?;
    let world_db = attempt_dir.join("world.sqlite");
    fs::copy(&stage_world, &world_db)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    sync_file(&world_db)?;
    ensure_sidecars_absent(&world_db)?;
    if file_sha256(&world_db)? != scan.payload.stage_db_sha256 {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }

    let external_db =
        if let Some(stage_registry_name) = scan.payload.wp3c_registry_db_file.as_deref() {
            let stage_registry = stage_dir.join(stage_registry_name);
            ensure_sidecars_absent(&stage_registry)?;
            require_regular_file(&stage_registry)?;
            let destination = attempt_dir.join("world.wp3c-registry.sqlite");
            fs::copy(&stage_registry, &destination)
                .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
            sync_file(&destination)?;
            ensure_sidecars_absent(&destination)?;
            if Some(file_sha256(&destination)?) != scan.payload.wp3c_registry_db_sha256 {
                return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
            }
            Some(destination)
        } else {
            None
        };

    activation_fault_gate("BEFORE_WORLD_WRITE")?;
    {
        let mut connection =
            Connection::open_with_flags(&world_db, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        crate::storage::configure(&connection)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        let (_state, mut control) = crate::runtime::load_checked(&transaction)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        let mut branch = crate::storage::read_branch_registry_record(&transaction)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
            .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        if branch.branch_id != destination_registry.key().branch_id()
            || branch.world_id != destination_registry.key().world_id()
            || branch.parent_branch_id.is_some()
            || branch.checkpoint_id.is_some()
            || branch.operation_id != "genesis"
            || branch.branch_id != "branch-baseline"
            || branch.status != "STAGED"
        {
            return Err(BundleImportError::new("UNSUPPORTED_LINEAGE_SCOPE"));
        }
        control.run_epoch = control
            .run_epoch
            .checked_add(1)
            .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        control.run_state = "PAUSED".to_owned();
        control.writer_state = "ACTIVE".to_owned();
        control.writer_generation = destination_control.writer_generation;
        for attempt in control.attempts.values_mut() {
            if attempt.status != "accepted" && attempt.status != "rejected" {
                attempt.result = None;
                attempt.status = "stale".to_owned();
            }
        }
        crate::mind::invalidate_attempts(&mut control);
        crate::storage::write_control(&transaction, &control)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        branch.status = "PUBLISHED".to_owned();
        branch.branch_path = published_dir.join("world.sqlite").display().to_string();
        branch.writer_generation = control.writer_generation;
        branch.run_epoch = control.run_epoch;
        crate::storage::write_branch_registry(&transaction, &branch)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        crate::storage::write_meta(
            &transaction,
            crate::storage::AUTHORITY_CONTRACT_VERSION_KEY,
            crate::storage::MANAGED_AUTHORITY_CONTRACT_VERSION,
        )
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        crate::storage::write_meta(
            &transaction,
            crate::storage::AUTHORITY_KEY_DIGEST_KEY,
            &destination_registry.key_digest(),
        )
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        crate::storage::write_meta(
            &transaction,
            "managed_activation_operation_id",
            activation_operation_id,
        )
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        crate::storage::write_meta(
            &transaction,
            "managed_transfer_id",
            &grant.binding.transfer_id,
        )
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        transaction
            .commit()
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    }
    sync_file(&world_db)?;
    ensure_sidecars_absent(&world_db)?;
    let world_run_epoch = {
        let connection = Connection::open_with_flags(&world_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        crate::storage::configure_read_only(&connection)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        crate::storage::read_control(&connection)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
            .run_epoch
    };

    if let Some(external_db) = external_db.as_ref() {
        let mut connection = crate::storage::open_external_registry(external_db)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        let mut branch = crate::storage::read_external_branch(
            &transaction,
            destination_registry.key().branch_id(),
        )
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
        .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        if branch.world_id != destination_registry.key().world_id()
            || branch.branch_id != destination_registry.key().branch_id()
            || branch.parent_branch_id.is_some()
            || branch.checkpoint_id.is_some()
            || branch.operation_id != "genesis"
            || branch.branch_id != "branch-baseline"
            || branch.status != "STAGED"
        {
            return Err(BundleImportError::new("UNSUPPORTED_LINEAGE_SCOPE"));
        }
        branch.status = "PUBLISHED".to_owned();
        branch.branch_path = published_dir.join("world.sqlite").display().to_string();
        branch.writer_generation = destination_control.writer_generation;
        branch.run_epoch = world_run_epoch;
        crate::storage::write_external_branch(&transaction, &branch)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        transaction
            .commit()
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        drop(connection);
        sync_file(external_db)?;
        ensure_sidecars_absent(external_db)?;
    }

    let probe_path = attempt_dir.join("activation-probe.sqlite");
    create_activation_probe(
        &probe_path,
        grant,
        activation_operation_id,
        expected_probe_operation_id,
    )?;
    write_publication_manifest(attempt_dir, activation_operation_id, external_db.is_some())?;
    sync_directory(attempt_dir)?;
    let _ = published_dir;
    Ok(())
}

fn create_activation_probe(
    path: &Path,
    grant: &crate::TransferGrant,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
) -> Result<(), BundleImportError> {
    if path_is_present(path) {
        return Err(BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT"));
    }
    let semantic = grant
        .binding
        .semantic_state_hash
        .clone()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let history = grant
        .binding
        .history_hash
        .clone()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let bundle = grant
        .binding
        .bundle_digest
        .clone()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let record = crate::ProbeImportRecord::new(
        grant.binding.transfer_id.clone(),
        activation_operation_id.to_owned(),
        grant.binding.destination_instance_id.clone(),
        crate::ProbeStatus::Imported,
        expected_probe_operation_id.to_owned(),
        semantic,
        history,
        bundle,
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    let connection = Connection::open(path)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    crate::storage::configure(&connection)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    connection
        .execute_batch(&format!(
            "{ACTIVATION_PROBE_DDL}\n{ACTIVATION_PROBE_INITIAL_ROW}"
        ))
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    drop(connection);
    crate::ProbeImportRecord::commit_import_to_path(path, &record)
        .map_err(|error| BundleImportError::new(error.code()))?;
    sync_file(path)?;
    ensure_sidecars_absent(path)?;
    Ok(())
}

fn validate_activation_probe_schema(path: &Path) -> Result<(), BundleImportError> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    crate::storage::configure_read_only(&connection)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let objects = connection
        .prepare(
            "SELECT name,type FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%'
               AND type IN ('table','index','trigger','view')
             ORDER BY type,name",
        )
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    if objects != vec![("probe_control".to_owned(), "table".to_owned())] {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let create_sql: String = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='probe_control'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let normalize_sql = |sql: &str| {
        sql.trim()
            .trim_end_matches(';')
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    if normalize_sql(&create_sql) != normalize_sql(ACTIVATION_PROBE_DDL) {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let columns = connection
        .prepare("PRAGMA table_info(probe_control)")
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(5)?,
            ))
        })
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let expected_columns = vec![
        ("id".to_owned(), "INTEGER".to_owned(), 0, 1),
        ("transfer_id".to_owned(), "TEXT".to_owned(), 1, 0),
        (
            "activation_operation_id".to_owned(),
            "TEXT".to_owned(),
            1,
            0,
        ),
        ("target_instance_id".to_owned(), "TEXT".to_owned(), 1, 0),
        ("status".to_owned(), "TEXT".to_owned(), 1, 0),
        (
            "imported_probe_operation_id".to_owned(),
            "TEXT".to_owned(),
            1,
            0,
        ),
        ("semantic_state_hash".to_owned(), "TEXT".to_owned(), 1, 0),
        ("history_hash".to_owned(), "TEXT".to_owned(), 1, 0),
        ("bundle_digest".to_owned(), "TEXT".to_owned(), 1, 0),
    ];
    if columns != expected_columns {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let row_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM probe_control", [], |row| row.get(0))
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let row_id: Option<i64> = connection
        .query_row("SELECT id FROM probe_control", [], |row| row.get(0))
        .optional()
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    if row_count != 1 || row_id != Some(0) {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    Ok(())
}

fn write_publication_manifest(
    attempt_dir: &Path,
    activation_operation_id: &str,
    has_external_registry: bool,
) -> Result<(), BundleImportError> {
    let mut names = vec!["world.sqlite", "activation-probe.sqlite"];
    if has_external_registry {
        names.push("world.wp3c-registry.sqlite");
    }
    let mut files = Map::new();
    for name in names {
        let path = attempt_dir.join(name);
        let metadata = fs::metadata(&path)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        files.insert(
            name.to_owned(),
            serde_json::json!({
                "size_bytes": metadata.len().to_string(),
                "sha256": file_sha256(&path)?,
            }),
        );
    }
    let value = serde_json::json!({
        "format_version": "rw.activation-publication-manifest/0.1",
        "activation_operation_id": activation_operation_id,
        "authority_finalization": "NOT_CLAIMED",
        "files": Value::Object(files),
    });
    let bytes = crate::canonical_json(&value)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let path = attempt_dir.join("publication_manifest.json");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|_| BundleImportError::new("ACTIVATION_PUBLISH_CONFLICT"))?;
    file.write_all(&bytes)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    file.sync_all()
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    Ok(())
}

fn read_published_activation(
    published_dir: &Path,
    destination_registry: &crate::AuthorityRegistry,
    grant: &crate::TransferGrant,
    activation_operation_id: &str,
    expected_probe_operation_id: &str,
    expected_external: Option<bool>,
    expected_writer_generation: u64,
) -> Result<PublishedActivation, BundleImportError> {
    require_real_directory(published_dir)
        .map_err(|_| BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"))?;
    let external_path = published_dir.join("world.wp3c-registry.sqlite");
    let has_external = path_is_present(&external_path);
    if expected_external == Some(true) && !has_external {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    if expected_external == Some(false) && has_external {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let mut expected = BTreeSet::from([
        "world.sqlite".to_owned(),
        "activation-probe.sqlite".to_owned(),
        "publication_manifest.json".to_owned(),
    ]);
    if has_external {
        expected.insert("world.wp3c-registry.sqlite".to_owned());
    }
    let mut actual = BTreeSet::new();
    for entry in fs::read_dir(published_dir)
        .map_err(|_| BundleImportError::new("ACTIVATION_RECOVERY_UNCERTAIN"))?
    {
        let entry = entry.map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
        }
        let name = entry
            .file_name()
            .to_str()
            .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
            .to_owned();
        actual.insert(name);
    }
    if actual != expected {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let world_db = published_dir.join("world.sqlite");
    let probe_path = published_dir.join("activation-probe.sqlite");
    ensure_sidecars_absent(&world_db)?;
    ensure_sidecars_absent(&probe_path)?;
    if has_external {
        ensure_sidecars_absent(&external_path)?;
    }
    validate_activation_probe_schema(&probe_path)?;
    crate::storage::preflight_sqlite_file_family(&world_db)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let connection = Connection::open_with_flags(&world_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    crate::storage::configure_read_only(&connection)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let (state, control) = crate::runtime::load_checked(&connection)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    if control.run_state != "PAUSED"
        || control.writer_state != "ACTIVE"
        || control.writer_generation != expected_writer_generation
        || control.run_epoch == 0
    {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let branch = crate::storage::read_branch_registry_record(&connection)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
        .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    if branch.branch_id != "branch-baseline"
        || branch.world_id != state.world_identity.world_id
        || branch.parent_branch_id.is_some()
        || branch.checkpoint_id.is_some()
        || branch.status != "PUBLISHED"
        || branch.operation_id != "genesis"
        || fs::canonicalize(&branch.branch_path).ok() != fs::canonicalize(&world_db).ok()
        || branch.writer_generation != control.writer_generation
        || branch.run_epoch != control.run_epoch
    {
        return Err(BundleImportError::new("UNSUPPORTED_LINEAGE_SCOPE"));
    }
    if state.world_identity.world_id != destination_registry.key().world_id()
        || state.world_identity.branch_id != destination_registry.key().branch_id()
        || crate::storage::read_meta(&connection, crate::storage::AUTHORITY_CONTRACT_VERSION_KEY)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
            .as_deref()
            != Some(crate::storage::MANAGED_AUTHORITY_CONTRACT_VERSION)
        || crate::storage::read_meta(&connection, crate::storage::AUTHORITY_KEY_DIGEST_KEY)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
            .as_deref()
            != Some(destination_registry.key_digest().as_str())
    {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let semantic_state_hash_raw = crate::storage::read_semantic_hash(&connection)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let semantic_state_hash = if semantic_state_hash_raw.starts_with("sha256:") {
        semantic_state_hash_raw
    } else {
        format!("sha256:{semantic_state_hash_raw}")
    };
    let history_hash_raw = crate::runtime::replay_store(&connection)
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
        .1;
    let history_hash = if history_hash_raw.starts_with("sha256:") {
        history_hash_raw
    } else {
        format!("sha256:{history_hash_raw}")
    };
    if semantic_state_hash
        != grant
            .binding
            .semantic_state_hash
            .clone()
            .unwrap_or_default()
        || history_hash != grant.binding.history_hash.clone().unwrap_or_default()
    {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let probe = crate::ProbeImportRecord::read_imported_from_path(
        &probe_path,
        &grant.binding.transfer_id,
        activation_operation_id,
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    if probe.record().target_instance_id != destination_registry.key().device_instance_id()
        || probe.record().imported_probe_operation_id != expected_probe_operation_id
    {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let activation_receipt = crate::ActivationReceipt::from_probe_import(&probe, grant)
        .map_err(|error| BundleImportError::new(error.code()))?;
    if activation_receipt.activation_operation_id != activation_operation_id {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let probe_table: Option<String> = connection
        .query_row(
            "SELECT name FROM sqlite_master WHERE type='table' AND name='probe_control'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    if probe_table.is_some() {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    if has_external {
        let external = crate::storage::open_external_registry_read_only(&external_path)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        let external_branch =
            crate::storage::read_external_branch(&external, destination_registry.key().branch_id())
                .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
                .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        if external_branch != branch
            || external_branch.status != "PUBLISHED"
            || crate::storage::read_external_operation(&external, "genesis")
                .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
                .is_some()
        {
            return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
        }
    }
    let manifest_path = published_dir.join("publication_manifest.json");
    let manifest: Value = serde_json::from_slice(
        &fs::read(&manifest_path)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?,
    )
    .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    if manifest
        .get("activation_operation_id")
        .and_then(Value::as_str)
        != Some(activation_operation_id)
        || manifest
            .get("authority_finalization")
            .and_then(Value::as_str)
            != Some("NOT_CLAIMED")
    {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    let manifest_files = manifest
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
    let expected_manifest_names = expected
        .iter()
        .filter(|name| name.as_str() != "publication_manifest.json")
        .cloned()
        .collect::<BTreeSet<_>>();
    if manifest_files.keys().cloned().collect::<BTreeSet<_>>() != expected_manifest_names {
        return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
    }
    for name in expected_manifest_names {
        let path = published_dir.join(&name);
        let entry = manifest_files
            .get(&name)
            .and_then(Value::as_object)
            .ok_or_else(|| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        if entry.get("sha256").and_then(Value::as_str) != Some(file_sha256(&path)?.as_str())
            || entry.get("size_bytes").and_then(Value::as_str)
                != Some(
                    fs::metadata(&path)
                        .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?
                        .len()
                        .to_string()
                        .as_str(),
                )
        {
            return Err(BundleImportError::new("ACTIVATION_MATERIAL_INVALID"));
        }
    }
    let proof = crate::authority_registry::VerifiedPublishedArtifactProof {
        transfer_id: grant.binding.transfer_id.clone(),
        activation_operation_id: activation_operation_id.to_owned(),
        world_id: state.world_identity.world_id.clone(),
        branch_id: branch.branch_id.clone(),
        destination_instance_id: destination_registry.key().device_instance_id().to_owned(),
        published_world_path: world_db.display().to_string(),
        branch_status: branch.status,
        branch_operation_id: branch.operation_id,
        run_state: control.run_state,
        writer_state: control.writer_state,
        writer_generation: control.writer_generation,
        run_epoch: control.run_epoch,
        semantic_state_hash,
        history_hash,
        bundle_digest: grant.binding.bundle_digest.clone().unwrap_or_default(),
    };
    Ok(PublishedActivation {
        world_db,
        probe,
        activation_receipt,
        proof,
    })
}

fn sync_directory(path: &Path) -> Result<(), BundleImportError> {
    #[cfg(windows)]
    {
        let _ = path;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let file = fs::File::open(path)
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))?;
        file.sync_all()
            .map_err(|_| BundleImportError::new("ACTIVATION_MATERIAL_INVALID"))
    }
}

fn validate_admission_operation_ids(ids: &[&str]) -> Result<(), BundleImportError> {
    if ids.iter().any(|id| !valid_managed_identifier(id))
        || ids
            .iter()
            .enumerate()
            .any(|(index, id)| ids[index + 1..].contains(id))
    {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    Ok(())
}

fn admission_canonical_authority_root(
    registry: &crate::AuthorityRegistry,
) -> Result<PathBuf, BundleImportError> {
    let metadata = fs::symlink_metadata(registry.root())
        .map_err(|_| BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    fs::canonicalize(registry.root())
        .map_err(|_| BundleImportError::new("UNSUPPORTED_AUTHORITY_SCOPE"))
}

fn validate_stage_binding_inputs(
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    prepare_operation_id: &str,
    stage_operation_id: &str,
) -> Result<(), BundleImportError> {
    if !valid_managed_identifier(source_sealing_operation_id)
        || !valid_managed_identifier(source_sealed_operation_id)
        || !valid_managed_identifier(prepare_operation_id)
        || !valid_managed_identifier(stage_operation_id)
        || source_sealing_operation_id == source_sealed_operation_id
        || [
            source_sealing_operation_id,
            source_sealed_operation_id,
            prepare_operation_id,
        ]
        .contains(&stage_operation_id)
    {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    Ok(())
}

fn read_registry_operations(
    registry: &crate::AuthorityRegistry,
) -> Result<Vec<RegistryOperationSnapshot>, BundleImportError> {
    let connection = Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    crate::authority_registry::configure_existing(&connection)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    read_registry_operations_connection(&connection)
}

fn read_registry_snapshot(
    registry: &crate::AuthorityRegistry,
) -> Result<RegistrySnapshot, BundleImportError> {
    let connection = Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    crate::authority_registry::configure_existing(&connection)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let control = crate::authority_registry::read_control_connection(&transaction, registry.key())
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let operations = read_registry_operations_connection(&transaction)?;
    transaction
        .commit()
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    Ok(RegistrySnapshot {
        control,
        operations,
    })
}

/// Where the staged verifier reads registry snapshots from.
enum StagedSnapshotSource<'a> {
    /// The public, unlocked verifier opens its own read-only connection.
    Fresh,
    /// The reserved admission must not open a second connection to an authority
    /// store: closing it releases the process's POSIX locks, including the
    /// admission lock, while Windows keeps working. Read the snapshot through
    /// the connections that already own the locks instead.
    Reserved {
        source: &'a Connection,
        destination: &'a Connection,
    },
}

impl StagedSnapshotSource<'_> {
    fn source_snapshot(
        &self,
        registry: &crate::AuthorityRegistry,
    ) -> Result<RegistrySnapshot, BundleImportError> {
        match self {
            Self::Fresh => read_registry_snapshot(registry),
            Self::Reserved { source, .. } => {
                read_registry_snapshot_connection(source, registry.key())
            }
        }
    }

    fn destination_snapshot(
        &self,
        registry: &crate::AuthorityRegistry,
    ) -> Result<RegistrySnapshot, BundleImportError> {
        match self {
            Self::Fresh => read_registry_snapshot(registry),
            Self::Reserved { destination, .. } => {
                read_registry_snapshot_connection(destination, registry.key())
            }
        }
    }
}

/// Read a registry snapshot through a connection that already holds the
/// admission lock, preserving the codes the fresh-connection reader reports.
fn read_registry_snapshot_connection(
    connection: &Connection,
    key: &crate::AuthorityKey,
) -> Result<RegistrySnapshot, BundleImportError> {
    let control = crate::authority_registry::read_control_connection(connection, key)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let operations = read_registry_operations_connection(connection)?;
    Ok(RegistrySnapshot {
        control,
        operations,
    })
}

fn read_registry_operations_connection(
    connection: &Connection,
) -> Result<Vec<RegistryOperationSnapshot>, BundleImportError> {
    let mut statement = connection
        .prepare(
            "SELECT operation_id,request_digest,phase,writer_generation,revision,
                    details_json,request_json,receipt_json
             FROM transfer_operations ORDER BY revision,phase,operation_id",
        )
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let mut operations = Vec::new();
    for row in rows {
        let (
            operation_id,
            request_digest,
            phase_text,
            writer_generation,
            revision,
            details_json,
            request_json,
            receipt_json,
        ) = row.map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        let phase: crate::TransferPhase = serde_json::from_value(Value::String(phase_text))
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        let persisted: PersistedTransitionRequest = serde_json::from_str(&request_json)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        if persisted.operation_id != operation_id {
            return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
        }
        let expected_generation = crate::parse_counter(&persisted.expected_generation)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        let expected_revision = crate::parse_counter(&persisted.expected_revision)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        let request = match persisted.binding {
            Some(binding) => crate::TransitionRequest::new_with_binding(
                persisted.operation_id,
                expected_generation,
                expected_revision,
                binding,
                persisted.payload,
            ),
            None => crate::TransitionRequest::new(
                persisted.operation_id,
                expected_generation,
                expected_revision,
                persisted.payload,
            ),
        }
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        let request = match persisted.evidence {
            Some(evidence) => request
                .with_evidence(evidence)
                .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
            None => request,
        };
        let request_bytes = request
            .canonical_json()
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        if request_bytes != request_json.as_bytes() {
            return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
        }
        let details = parse_canonical(details_json.as_bytes())
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        if details != request.payload {
            return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
        }
        let receipt = receipt_json
            .as_deref()
            .map(|raw| {
                let evidence: crate::TransferEvidence = serde_json::from_str(raw)
                    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
                let bytes = crate::canonical_json(
                    &serde_json::to_value(&evidence)
                        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
                )
                .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
                if bytes != raw.as_bytes() {
                    return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
                }
                Ok(evidence)
            })
            .transpose()?;
        let expected_digest = request
            .request_digest()
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        if expected_digest != request_digest {
            return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
        }
        let writer_generation = crate::parse_counter(&writer_generation)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        let revision = crate::parse_counter(&revision)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        operations.push(RegistryOperationSnapshot {
            record: crate::TransferOperationRecord {
                operation_id,
                request_digest,
                phase,
                writer_generation,
                revision,
                details,
            },
            request,
            receipt,
        });
    }
    Ok(operations)
}

fn stage_tree_sha256(
    target_dir: &Path,
    stage_db_file: &str,
    registry_db_file: Option<&str>,
) -> Result<String, BundleImportError> {
    let mut expected = BTreeSet::from([
        stage_db_file.to_owned(),
        "stage_receipt.json".to_owned(),
        "managed_prepare_receipt.json".to_owned(),
    ]);
    if let Some(registry_db_file) = registry_db_file {
        expected.insert(registry_db_file.to_owned());
    }
    let mut actual = BTreeSet::new();
    let mut rows = Vec::new();
    for entry in
        fs::read_dir(target_dir).map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?
    {
        let entry = entry.map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
        }
        let name = entry
            .file_name()
            .to_str()
            .ok_or_else(|| BundleImportError::new("STAGED_PROOF_INVALID"))?
            .to_owned();
        if !name.is_ascii() || !expected.contains(&name) {
            return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
        }
        actual.insert(name.clone());
        rows.push(StageTreeEntry {
            name,
            size_bytes: metadata.len().to_string(),
            sha256: file_sha256(&path)?,
        });
    }
    if actual != expected {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    rows.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
    let value =
        serde_json::to_value(rows).map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let bytes = crate::canonical_json(&value)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn build_stage_binding_scan(
    preflight: ManagedPreflight,
    _source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    grant: &crate::TransferGrant,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    prepare_operation_id: &str,
    stage_operation_id: &str,
    offered_operation: RegistryOperationSnapshot,
) -> Result<StageBindingScan, BundleImportError> {
    if offered_operation.record.phase != crate::TransferPhase::DestinationOffered
        || offered_operation.record.writer_generation != grant.binding.target_generation
        || offered_operation.request.expected_generation != grant.binding.target_generation
        || offered_operation.request.binding.is_some()
        || offered_operation.request.evidence
            != Some(crate::TransferEvidence::DestinationOffer(
                grant.offer.clone(),
            ))
        || offered_operation.record.revision != preflight.destination_control.revision
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let target_dir = &preflight.target_dir;
    let stage_db_path = target_dir.join(&preflight.stage_db_file);
    let stage_receipt_path = target_dir.join("stage_receipt.json");
    let managed_receipt_path = target_dir.join("managed_prepare_receipt.json");
    let managed_bytes = fs::read(&managed_receipt_path)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let managed_value = parse_canonical(&managed_bytes)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let managed_receipt: ManagedPrepareReceipt = serde_json::from_value(managed_value)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let expected_managed_receipt = build_managed_receipt(
        &preflight,
        grant,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        &stage_db_path,
        &stage_receipt_path,
    )
    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let expected_managed_bytes = crate::canonical_json(
        &serde_json::to_value(&expected_managed_receipt)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
    )
    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if managed_receipt != expected_managed_receipt || managed_bytes != expected_managed_bytes {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let stage_receipt_bytes = fs::read(&stage_receipt_path)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let stage_receipt_value = parse_canonical(&stage_receipt_bytes)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let stage_receipt: StageReceipt = serde_json::from_value(stage_receipt_value)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let expected_stage_receipt = build_stage_receipt(
        &preflight.verified,
        &preflight.decoded,
        &preflight.stage_db_file,
        preflight.registry_db_file.as_deref(),
    )
    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let expected_stage_receipt_bytes = canonical_stage_receipt_bytes(&expected_stage_receipt)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if stage_receipt != expected_stage_receipt
        || stage_receipt_bytes != expected_stage_receipt_bytes
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    // Verify the complete, sidecar-free stage file family before SQLite opens it.
    // Even SQLITE_OPEN_READ_ONLY may create a -shm file when an invalid -wal
    // exists, so a post-open stage-tree check alone cannot preserve materials.
    let pre_sql_stage_tree_sha256 = stage_tree_sha256(
        target_dir,
        &preflight.stage_db_file,
        preflight.registry_db_file.as_deref(),
    )
    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    verify_stage(
        &preflight.verified,
        &preflight.decoded,
        &stage_db_path,
        &stage_db_path,
        target_dir,
        preflight.registry_db_file.as_deref(),
    )
    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let stage_tree_sha256 = stage_tree_sha256(
        target_dir,
        &preflight.stage_db_file,
        preflight.registry_db_file.as_deref(),
    )
    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if stage_tree_sha256 != pre_sql_stage_tree_sha256 {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let core = as_object(&preflight.verified.manifest_core)?;
    let world_id = required_string(core, "world_id")?.to_owned();
    let bundle_digest = grant
        .binding
        .bundle_digest
        .clone()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    if bundle_digest != preflight.verified.root_digest {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let payload = StageBindingPayload {
        schema: "rw.managed-registry-stage/0.1".to_owned(),
        stage_operation_id: stage_operation_id.to_owned(),
        prepare_operation_id: prepare_operation_id.to_owned(),
        destination_offered_operation_id: offered_operation.record.operation_id.clone(),
        destination_offered_request_digest: offered_operation.record.request_digest.clone(),
        destination_revision_at_prepare: preflight.destination_control.revision.to_string(),
        target_authority_root_path_sha256: canonical_path_digest(&canonical_authority_root(
            destination_registry,
        )?)
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
        target_dir_path_sha256: preflight.target_path_sha256.clone(),
        grant_sha256: preflight.grant_sha256.clone(),
        managed_prepare_receipt_sha256: file_sha256(&managed_receipt_path)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
        stage_receipt_sha256: file_sha256(&stage_receipt_path)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
        stage_db_file: preflight.stage_db_file.clone(),
        stage_db_sha256: file_sha256(&stage_db_path)
            .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?,
        wp3c_registry_db_file: preflight.registry_db_file.clone(),
        wp3c_registry_db_sha256: preflight
            .registry_db_file
            .as_deref()
            .map(|name| {
                file_sha256(&target_dir.join(name))
                    .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))
            })
            .transpose()?,
        stage_tree_sha256: stage_tree_sha256.clone(),
        bundle_digest,
        source_sealing_operation_id: source_sealing_operation_id.to_owned(),
        source_sealed_operation_id: source_sealed_operation_id.to_owned(),
        transfer_id: grant.binding.transfer_id.clone(),
        world_id,
        branch_id: grant.binding.branch_id.clone(),
        source_instance_id: grant.binding.source_instance_id.clone(),
        destination_instance_id: grant.binding.destination_instance_id.clone(),
        target_generation: grant.binding.target_generation.to_string(),
        writer_ownership: "NOT_GRANTED".to_owned(),
    };
    Ok(StageBindingScan {
        payload,
        source_control: preflight.source_control,
        destination_control: preflight.destination_control,
        offered_operation,
        source_authority_family_sha256: preflight.source_authority_family_sha256,
        destination_authority_family_sha256: preflight.destination_authority_family_sha256,
    })
}

fn scan_prepared_stage_for_binding(
    source_db: &Path,
    candidate_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: &Path,
    stage_operation_id: &str,
) -> Result<StageBindingScan, BundleImportError> {
    let preflight = managed_preflight(
        source_db,
        candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target_dir,
        true,
    )?;
    let operations = read_registry_operations(destination_registry)?;
    if operations.len() != 1
        || operations[0].record.phase != crate::TransferPhase::DestinationOffered
    {
        return Err(BundleImportError::new("STAGE_BINDING_CONFLICT"));
    }
    if stage_operation_id == operations[0].record.operation_id {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    build_stage_binding_scan(
        preflight,
        source_registry,
        destination_registry,
        grant,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        operations.into_iter().next().expect("offered operation"),
    )
}

fn build_staged_preflight<F>(
    source_db: &Path,
    candidate_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    _prepare_operation_id: &str,
    target_dir: &Path,
    destination_control: &crate::WriterControl,
    source_control: &crate::WriterControl,
    offered_operation: &RegistryOperationSnapshot,
    family_reader: Option<&ReservedFamilyReader<'_>>,
    grant_proof: F,
) -> Result<ManagedPreflight, BundleImportError>
where
    F: FnOnce(
        &Path,
        &Path,
        &crate::AuthorityRegistry,
        &crate::AuthorityRegistry,
        &str,
        &str,
        &crate::DestinationOffer,
    ) -> Result<crate::TransferGrant, BundleImportError>,
{
    let source_db_input = absolute_path(source_db)?;
    let candidate_dir_input = absolute_path(candidate_dir)?;
    require_regular_file(&source_db_input)?;
    require_real_directory(&candidate_dir_input)?;
    let source_db = canonical_existing_path(&source_db_input)?;
    let candidate_dir = canonical_existing_path(&candidate_dir_input)?;
    let target = canonical_target_path(target_dir, true)?;
    require_real_directory(&target).map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    let source_root = canonical_existing_path(
        source_db
            .parent()
            .ok_or_else(|| BundleImportError::new("STAGED_PROOF_INVALID"))?,
    )?;
    let source_authority_root = canonical_authority_root(source_registry)?;
    let destination_authority_root = canonical_authority_root(destination_registry)?;
    if source_authority_root != destination_authority_root
        || source_registry.key() == destination_registry.key()
        || path_within(&target, &source_root)
        || path_within(&target, &candidate_dir)
        || path_within(&target, &source_authority_root)
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    if source_registry.key().world_id() != destination_registry.key().world_id()
        || source_registry.key().branch_id() != destination_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    if source_control.state != crate::AuthorityState::Sealed
        || source_control.destination_state != crate::DestinationState::Empty
        || destination_control.state != crate::AuthorityState::Inactive
        || destination_control.destination_state != crate::DestinationState::Staged
        || destination_control.destination_offer.as_ref() != Some(&grant.offer)
        || destination_control.writer_generation != grant.binding.target_generation
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    if grant.binding.source_instance_id != source_registry.key().device_instance_id()
        || grant.binding.destination_instance_id != destination_registry.key().device_instance_id()
        || grant.binding.branch_id != source_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    let fresh_grant = grant_proof(
        &source_db,
        &candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        &grant.offer,
    )?;
    if fresh_grant != *grant {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    let verified = validate_bundle(&candidate_dir)?;
    let decoded = decode_bundle(&verified)?;
    validate_candidate_against_grant(
        &verified,
        &decoded,
        source_registry,
        destination_registry,
        grant,
    )?;
    let stage_db_file = stage_db_filename(&verified.root_digest)?;
    let final_stage_db = target.join(&stage_db_file);
    let registry_db_file = if decoded.external_branch.is_some() {
        Some(
            crate::storage::external_registry_path(&final_stage_db)
                .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| BundleImportError::new("STAGED_PROOF_INVALID"))?
                .to_owned(),
        )
    } else {
        None
    };
    let receipt_destination_control = crate::WriterControl {
        revision: offered_operation.record.revision,
        ..destination_control.clone()
    };
    Ok(ManagedPreflight {
        source_db_path_sha256: canonical_path_digest(&source_db)?,
        candidate_path_sha256: canonical_path_digest(&candidate_dir)?,
        target_path_sha256: canonical_path_digest(&target)?,
        grant_sha256: grant_digest(grant)?,
        source_authority_family_sha256: registry_file_family_sha256_with(
            source_registry.path(),
            family_reader,
        )?,
        destination_authority_family_sha256: registry_file_family_sha256_with(
            destination_registry.path(),
            family_reader,
        )?,
        source_db,
        candidate_dir,
        target_dir: target.clone(),
        target_parent: target
            .parent()
            .ok_or_else(|| BundleImportError::new("STAGED_PROOF_INVALID"))?
            .to_path_buf(),
        source_control: source_control.clone(),
        destination_control: receipt_destination_control,
        verified,
        decoded,
        stage_db_file,
        registry_db_file,
    })
}

fn scan_staged_stage_binding<F>(
    source_db: &Path,
    candidate_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: &Path,
    stage_operation_id: &str,
    destination_control: &crate::WriterControl,
    source_control: &crate::WriterControl,
    operations: &[RegistryOperationSnapshot],
    family_reader: Option<&ReservedFamilyReader<'_>>,
    grant_proof: F,
) -> Result<StageBindingScan, BundleImportError>
where
    F: FnOnce(
        &Path,
        &Path,
        &crate::AuthorityRegistry,
        &crate::AuthorityRegistry,
        &str,
        &str,
        &crate::DestinationOffer,
    ) -> Result<crate::TransferGrant, BundleImportError>,
{
    let offered = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::DestinationOffered)
        .cloned()
        .collect::<Vec<_>>();
    let staged = operations
        .iter()
        .filter(|operation| operation.record.phase == crate::TransferPhase::DestinationStaged)
        .cloned()
        .collect::<Vec<_>>();
    if operations.len() != 2 || offered.len() != 1 || staged.len() != 1 {
        return Err(BundleImportError::new("STAGE_BINDING_CONFLICT"));
    }
    if staged[0].record.operation_id != stage_operation_id {
        return Err(BundleImportError::new("STAGE_BINDING_CONFLICT"));
    }
    if destination_control.revision != offered[0].record.revision + 1
        || staged[0].record.revision != destination_control.revision
        || staged[0].record.writer_generation != destination_control.writer_generation
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    let preflight = build_staged_preflight(
        source_db,
        candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        target_dir,
        destination_control,
        source_control,
        &offered[0],
        family_reader,
        grant_proof,
    )?;
    let mut scan = build_stage_binding_scan(
        preflight,
        source_registry,
        destination_registry,
        grant,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        stage_operation_id,
        offered[0].clone(),
    )?;
    scan.destination_control = destination_control.clone();
    Ok(scan)
}

fn prepare_managed_from_preflight(
    preflight: ManagedPreflight,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
) -> Result<ManagedDestinationPrepareReport, BundleImportError> {
    ensure_atomic_publish_available()?;
    prepare_fault_gate("AFTER_PRECHECK_PRE_TEMP")?;
    let staging_dir = create_managed_staging_dir(&preflight.target_parent, &preflight.target_dir)?;
    let staging_stage_db = staging_dir.join(&preflight.stage_db_file);
    let final_stage_db = preflight.target_dir.join(&preflight.stage_db_file);
    materialize_stage(
        &preflight.verified,
        &preflight.decoded,
        &staging_stage_db,
        &final_stage_db,
        &staging_dir,
        preflight.registry_db_file.as_deref(),
    )?;
    prepare_fault_gate("AFTER_MATERIALIZE_PRE_RECEIPT")?;
    verify_stage(
        &preflight.verified,
        &preflight.decoded,
        &staging_stage_db,
        &final_stage_db,
        &staging_dir,
        preflight.registry_db_file.as_deref(),
    )?;
    ensure_bundle_unchanged(&preflight.candidate_dir, &preflight.verified.files)?;
    write_stage_receipt(
        &preflight.verified,
        &preflight.decoded,
        &staging_dir,
        &preflight.stage_db_file,
        preflight.registry_db_file.as_deref(),
    )?;
    sync_file(&staging_stage_db)?;
    if let Some(registry_db_file) = preflight.registry_db_file.as_deref() {
        sync_file(&staging_dir.join(registry_db_file))?;
    }
    let stage_receipt_path = staging_dir.join("stage_receipt.json");
    sync_file(&stage_receipt_path)?;
    let managed_receipt = build_managed_receipt(
        &preflight,
        grant,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        &staging_stage_db,
        &stage_receipt_path,
    )?;
    write_managed_receipt(&staging_dir, &managed_receipt)?;
    prepare_fault_gate("AFTER_MANAGED_RECEIPT_PRE_PUBLISH")?;
    prepare_fault_gate("PRE_PUBLISH_REVERIFY")?;
    let second = managed_preflight(
        &preflight.source_db,
        &preflight.candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &preflight.target_dir,
        false,
    )?;
    if second.source_control != preflight.source_control
        || second.destination_control != preflight.destination_control
        || second.verified.root_digest != preflight.verified.root_digest
        || second.stage_db_file != preflight.stage_db_file
        || second.registry_db_file != preflight.registry_db_file
        || second.source_authority_family_sha256 != preflight.source_authority_family_sha256
        || second.destination_authority_family_sha256
            != preflight.destination_authority_family_sha256
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    prepare_fault_gate("AFTER_REVERIFY_PRE_PUBLISH")?;
    publish_no_replace(&staging_dir, &preflight.target_dir)?;
    prepare_fault_gate("POST_PUBLISH_PRE_REPLY")?;
    verify_managed_destination_prepared(
        &preflight.source_db,
        &preflight.candidate_dir,
        source_registry,
        destination_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant,
        prepare_operation_id,
        &preflight.target_dir,
    )
}

fn verify_managed_from_preflight(
    preflight: ManagedPreflight,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
) -> Result<ManagedDestinationPrepareReport, BundleImportError> {
    require_real_directory(&preflight.target_dir)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let expected_files = [
        preflight.stage_db_file.as_str(),
        "stage_receipt.json",
        "managed_prepare_receipt.json",
    ]
    .into_iter()
    .chain(preflight.registry_db_file.as_deref())
    .map(str::to_owned)
    .collect::<BTreeSet<_>>();
    let mut actual_files = BTreeSet::new();
    for entry in fs::read_dir(&preflight.target_dir)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?
    {
        let entry = entry.map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
        if metadata.file_type().is_symlink() || metadata.is_dir() || !metadata.is_file() {
            return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
        }
        let name = entry
            .file_name()
            .to_str()
            .ok_or_else(|| BundleImportError::new("MANAGED_PREPARE_INVALID"))?
            .to_owned();
        actual_files.insert(name);
    }
    if actual_files != expected_files {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    ensure_sidecars_absent(&preflight.target_dir.join(&preflight.stage_db_file))?;
    if let Some(registry_db_file) = preflight.registry_db_file.as_deref() {
        ensure_sidecars_absent(&preflight.target_dir.join(registry_db_file))?;
    }
    let managed_path = preflight.target_dir.join("managed_prepare_receipt.json");
    let managed_bytes =
        fs::read(&managed_path).map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let managed_value = parse_canonical(&managed_bytes)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let managed_receipt: ManagedPrepareReceipt = serde_json::from_value(managed_value)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let stage_receipt_path = preflight.target_dir.join("stage_receipt.json");
    let stage_receipt_bytes = fs::read(&stage_receipt_path)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let stage_receipt_value = parse_canonical(&stage_receipt_bytes)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let stage_receipt: StageReceipt = serde_json::from_value(stage_receipt_value)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let expected_stage_receipt = build_stage_receipt(
        &preflight.verified,
        &preflight.decoded,
        &preflight.stage_db_file,
        preflight.registry_db_file.as_deref(),
    )?;
    if stage_receipt != expected_stage_receipt {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    let expected_stage_receipt_bytes = canonical_stage_receipt_bytes(&expected_stage_receipt)?;
    if expected_stage_receipt_bytes != stage_receipt_bytes {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    verify_stage(
        &preflight.verified,
        &preflight.decoded,
        &preflight.target_dir.join(&preflight.stage_db_file),
        &preflight.target_dir.join(&preflight.stage_db_file),
        &preflight.target_dir,
        preflight.registry_db_file.as_deref(),
    )?;
    ensure_bundle_unchanged(&preflight.candidate_dir, &preflight.verified.files)?;
    let expected_receipt = build_managed_receipt(
        &preflight,
        grant,
        source_sealing_operation_id,
        source_sealed_operation_id,
        prepare_operation_id,
        &preflight.target_dir.join(&preflight.stage_db_file),
        &stage_receipt_path,
    )?;
    if managed_receipt != expected_receipt {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    let expected_bytes = crate::canonical_json(
        &serde_json::to_value(&expected_receipt)
            .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?,
    )
    .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    if expected_bytes != managed_bytes {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    let final_source_control = source_registry
        .read_control()
        .map_err(|error| BundleImportError::new(error.code()))?;
    let final_destination_control = destination_registry
        .read_control()
        .map_err(|error| BundleImportError::new(error.code()))?;
    if final_source_control != preflight.source_control
        || final_destination_control != preflight.destination_control
        || registry_file_family_sha256(source_registry.path())?
            != preflight.source_authority_family_sha256
        || registry_file_family_sha256(destination_registry.path())?
            != preflight.destination_authority_family_sha256
    {
        return Err(BundleImportError::new("STALE_REVISION"));
    }
    Ok(report_from_preflight(&preflight, prepare_operation_id))
}

fn report_from_preflight(
    preflight: &ManagedPreflight,
    prepare_operation_id: &str,
) -> ManagedDestinationPrepareReport {
    ManagedDestinationPrepareReport {
        prepare_operation_id: prepare_operation_id.to_owned(),
        transfer_id: preflight
            .destination_control
            .destination_offer
            .as_ref()
            .map(|offer| offer.transfer_id.clone())
            .unwrap_or_default(),
        bundle_digest: preflight.verified.root_digest.clone(),
        stage_db_file: preflight.stage_db_file.clone(),
        registry_db_file: preflight.registry_db_file.clone(),
        receipt_file: "managed_prepare_receipt.json".to_owned(),
        authority_stage_transition: "NOT_ATTEMPTED".to_owned(),
    }
}

fn create_managed_staging_dir(
    parent: &Path,
    target_dir: &Path,
) -> Result<PathBuf, BundleImportError> {
    let target_name = target_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
        .as_nanos();
    for attempt in 0..64_u32 {
        let candidate = parent.join(format!(
            ".{target_name}.wp5b4c2c2-stage-{}-{nonce}-{attempt}",
            std::process::id()
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(BundleImportError::new("OUTPUT_WRITE_FAILED")),
        }
    }
    Err(BundleImportError::new("OUTPUT_WRITE_FAILED"))
}

fn sync_file(path: &Path) -> Result<(), BundleImportError> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    file.sync_all()
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))
}

fn build_managed_receipt(
    preflight: &ManagedPreflight,
    grant: &crate::TransferGrant,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    prepare_operation_id: &str,
    stage_db_path: &Path,
    stage_receipt_path: &Path,
) -> Result<ManagedPrepareReceipt, BundleImportError> {
    let binding = &grant.binding;
    let semantic_state_hash = binding
        .semantic_state_hash
        .clone()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let history_hash = binding
        .history_hash
        .clone()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let bundle_digest = binding
        .bundle_digest
        .clone()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let sealed_head = binding
        .sealed_head
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let world_id =
        required_string(as_object(&preflight.verified.manifest_core)?, "world_id")?.to_owned();
    let staging_dir = stage_db_path
        .parent()
        .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let wp3c_registry_db_sha256 = preflight
        .registry_db_file
        .as_deref()
        .map(|name| file_sha256(&staging_dir.join(name)))
        .transpose()?;
    Ok(ManagedPrepareReceipt {
        format_version: "rw.managed-prepare/0.1".to_owned(),
        prepare_operation_id: prepare_operation_id.to_owned(),
        transfer_id: binding.transfer_id.clone(),
        offer_nonce: binding.offer_nonce.clone(),
        source_instance_id: binding.source_instance_id.clone(),
        destination_instance_id: binding.destination_instance_id.clone(),
        world_id,
        branch_id: binding.branch_id.clone(),
        source_sealing_operation_id: source_sealing_operation_id.to_owned(),
        source_sealed_operation_id: source_sealed_operation_id.to_owned(),
        source_generation: binding.source_generation.to_string(),
        target_generation: binding.target_generation.to_string(),
        sealed_head: sealed_head.to_string(),
        semantic_state_hash,
        history_hash,
        bundle_digest,
        grant_sha256: preflight.grant_sha256.clone(),
        source_db_path_sha256: preflight.source_db_path_sha256.clone(),
        candidate_path_sha256: preflight.candidate_path_sha256.clone(),
        target_path_sha256: preflight.target_path_sha256.clone(),
        stage_db_file: preflight.stage_db_file.clone(),
        stage_db_sha256: file_sha256(stage_db_path)?,
        wp3c_registry_db_file: preflight.registry_db_file.clone(),
        wp3c_registry_db_sha256,
        stage_receipt_file: "stage_receipt.json".to_owned(),
        stage_receipt_sha256: file_sha256(stage_receipt_path)?,
        source_state_at_prepare: "SEALED".to_owned(),
        source_destination_state_at_prepare: "EMPTY".to_owned(),
        destination_state_at_prepare: "OFFERED".to_owned(),
        destination_authority_state_at_prepare: "INACTIVE".to_owned(),
        destination_revision_at_prepare: preflight.destination_control.revision.to_string(),
        run_state: "PAUSED".to_owned(),
        writer_state: "REVOKED".to_owned(),
        authority_stage_transition: "NOT_ATTEMPTED".to_owned(),
        activation: "NOT_ATTEMPTED".to_owned(),
        source_release: "NOT_ATTEMPTED".to_owned(),
        publication_durability: "ATOMIC_RENAME_ONLY".to_owned(),
        writer_ownership: "NOT_GRANTED".to_owned(),
    })
}

fn write_managed_receipt(
    staging_dir: &Path,
    receipt: &ManagedPrepareReceipt,
) -> Result<(), BundleImportError> {
    let value =
        serde_json::to_value(receipt).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let bytes =
        crate::canonical_json(&value).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let path = staging_dir.join("managed_prepare_receipt.json");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    use std::io::Write;
    file.write_all(&bytes)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    file.sync_all()
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))
}

fn ensure_atomic_publish_available() -> Result<(), BundleImportError> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(BundleImportError::new("ATOMIC_PUBLISH_UNAVAILABLE"))
    }
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn prepare_fault_gate(gate: &str) -> Result<(), BundleImportError> {
    let Ok(selected) = std::env::var("WP5B4C2C2_PREPARE_FAULT_GATE") else {
        return Ok(());
    };
    if selected != gate {
        return Ok(());
    }
    let ready = std::env::var("WP5B4C2C2_PREPARE_FAULT_READY")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    let release = std::env::var("WP5B4C2C2_PREPARE_FAULT_RELEASE")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    if ready.is_empty() || release.is_empty() {
        return Err(BundleImportError::new("FAULT_GATE_CONFIG"));
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ready)
        .map_err(|_| BundleImportError::new("FAULT_GATE_IO"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !Path::new(&release).is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(BundleImportError::new("FAULT_GATE_TIMEOUT"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn prepare_fault_gate(_gate: &str) -> Result<(), BundleImportError> {
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn stage_fault_gate(gate: &str) -> Result<(), BundleImportError> {
    let Ok(selected) = std::env::var("WP5B4C2C3_STAGE_FAULT_GATE") else {
        return Ok(());
    };
    if selected != gate {
        return Ok(());
    }
    let ready = std::env::var("WP5B4C2C3_STAGE_FAULT_READY")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    let release = std::env::var("WP5B4C2C3_STAGE_FAULT_RELEASE")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    if ready.is_empty() || release.is_empty() {
        return Err(BundleImportError::new("FAULT_GATE_CONFIG"));
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ready)
        .map_err(|_| BundleImportError::new("FAULT_GATE_IO"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !Path::new(&release).is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(BundleImportError::new("FAULT_GATE_TIMEOUT"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn stage_fault_gate(_gate: &str) -> Result<(), BundleImportError> {
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn admission_fault_gate(gate: &str) -> Result<(), BundleImportError> {
    let Ok(selected) = std::env::var("WP5B4C2C4_ADMISSION_FAULT_GATE") else {
        return Ok(());
    };
    if selected != gate {
        return Ok(());
    }
    let ready = std::env::var("WP5B4C2C4_ADMISSION_FAULT_READY")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    let release = std::env::var("WP5B4C2C4_ADMISSION_FAULT_RELEASE")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    if ready.is_empty() || release.is_empty() {
        return Err(BundleImportError::new("FAULT_GATE_CONFIG"));
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ready)
        .map_err(|_| BundleImportError::new("FAULT_GATE_IO"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !Path::new(&release).is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(BundleImportError::new("FAULT_GATE_TIMEOUT"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn admission_fault_gate(_gate: &str) -> Result<(), BundleImportError> {
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn activation_fault_gate(gate: &str) -> Result<(), BundleImportError> {
    let Ok(selected) = std::env::var("WP5B4C2C4_ACTIVATION_FAULT_GATE") else {
        return Ok(());
    };
    if selected != gate {
        return Ok(());
    }
    let ready = std::env::var("WP5B4C2C4_ACTIVATION_FAULT_READY")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    let release = std::env::var("WP5B4C2C4_ACTIVATION_FAULT_RELEASE")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    if ready.is_empty() || release.is_empty() {
        return Err(BundleImportError::new("FAULT_GATE_CONFIG"));
    }
    let mut ready_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ready)
        .map_err(|_| BundleImportError::new("FAULT_GATE_IO"))?;
    ready_file
        .write_all(gate.as_bytes())
        .and_then(|_| ready_file.sync_all())
        .map_err(|_| BundleImportError::new("FAULT_GATE_IO"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !Path::new(&release).is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(BundleImportError::new("FAULT_GATE_TIMEOUT"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn activation_fault_gate(_gate: &str) -> Result<(), BundleImportError> {
    Ok(())
}

#[cfg(all(feature = "fault-injection", debug_assertions))]
fn source_release_fault_gate(gate: &str) -> Result<(), BundleImportError> {
    let Ok(selected) = std::env::var("WP5B4C2C4_SOURCE_RELEASE_FAULT_GATE") else {
        return Ok(());
    };
    if selected != gate {
        return Ok(());
    }
    let ready = std::env::var("WP5B4C2C4_SOURCE_RELEASE_FAULT_READY")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    let release = std::env::var("WP5B4C2C4_SOURCE_RELEASE_FAULT_RELEASE")
        .map_err(|_| BundleImportError::new("FAULT_GATE_CONFIG"))?;
    if ready.is_empty() || release.is_empty() {
        return Err(BundleImportError::new("FAULT_GATE_CONFIG"));
    }
    let mut ready_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ready)
        .map_err(|_| BundleImportError::new("FAULT_GATE_IO"))?;
    ready_file
        .write_all(gate.as_bytes())
        .and_then(|_| ready_file.sync_all())
        .map_err(|_| BundleImportError::new("FAULT_GATE_IO"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !Path::new(&release).is_file() {
        if std::time::Instant::now() >= deadline {
            return Err(BundleImportError::new("FAULT_GATE_TIMEOUT"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(not(all(feature = "fault-injection", debug_assertions)))]
fn source_release_fault_gate(_gate: &str) -> Result<(), BundleImportError> {
    Ok(())
}

#[cfg(windows)]
fn publish_no_replace(source: &Path, target: &Path) -> Result<(), BundleImportError> {
    use std::os::windows::ffi::OsStrExt;
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let source_wide = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let target_wide = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let result = unsafe { MoveFileExW(source_wide.as_ptr(), target_wide.as_ptr(), 0) };
    if result != 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(80 | 183 | 145) => Err(BundleImportError::new("PREPARE_CONFLICT")),
        _ => Err(BundleImportError::new("ATOMIC_PUBLISH_UNAVAILABLE")),
    }
}

#[cfg(target_os = "linux")]
fn publish_no_replace(source: &Path, target: &Path) -> Result<(), BundleImportError> {
    use std::os::unix::ffi::OsStrExt;
    let source = std::ffi::CString::new(source.as_os_str().as_bytes())
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let target = std::ffi::CString::new(target.as_os_str().as_bytes())
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    unsafe extern "C" {
        fn renameat2(
            olddirfd: std::os::raw::c_int,
            oldpath: *const std::os::raw::c_char,
            newdirfd: std::os::raw::c_int,
            newpath: *const std::os::raw::c_char,
            flags: std::os::raw::c_uint,
        ) -> std::os::raw::c_int;
    }
    let result = unsafe { renameat2(-100, source.as_ptr(), -100, target.as_ptr(), 1) };
    if result == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(17 | 39) => Err(BundleImportError::new("PREPARE_CONFLICT")),
        _ => Err(BundleImportError::new("ATOMIC_PUBLISH_UNAVAILABLE")),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn publish_no_replace(_source: &Path, _target: &Path) -> Result<(), BundleImportError> {
    Err(BundleImportError::new("ATOMIC_PUBLISH_UNAVAILABLE"))
}

fn managed_preflight(
    source_db: &Path,
    candidate_dir: &Path,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    source_sealing_operation_id: &str,
    source_sealed_operation_id: &str,
    grant: &crate::TransferGrant,
    prepare_operation_id: &str,
    target_dir: &Path,
    allow_existing_target: bool,
) -> Result<ManagedPreflight, BundleImportError> {
    if !valid_managed_identifier(prepare_operation_id)
        || source_sealing_operation_id.is_empty()
        || source_sealed_operation_id.is_empty()
    {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    if source_sealing_operation_id == source_sealed_operation_id {
        return Err(BundleImportError::new("INVALID_SCHEMA"));
    }
    let source_db_input = absolute_path(source_db)?;
    let candidate_dir_input = absolute_path(candidate_dir)?;
    let target = canonical_target_path(target_dir, allow_existing_target)?;
    require_regular_file(&source_db_input)?;
    require_real_directory(&candidate_dir_input)?;
    let source_db = canonical_existing_path(&source_db_input)?;
    let candidate_dir = canonical_existing_path(&candidate_dir_input)?;
    let source_root = canonical_existing_path(
        source_db
            .parent()
            .ok_or_else(|| BundleImportError::new("MANAGED_PREPARE_INVALID"))?,
    )?;
    let candidate_root = candidate_dir.clone();
    let source_authority_root = canonical_existing_path(source_registry.root())?;
    let destination_authority_root = canonical_existing_path(destination_registry.root())?;
    if source_authority_root != destination_authority_root
        || source_registry.key() == destination_registry.key()
        || path_within(&target, &source_root)
        || path_within(&target, &candidate_root)
        || path_within(&target, &source_authority_root)
    {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    if source_registry.key().world_id() != destination_registry.key().world_id()
        || source_registry.key().branch_id() != destination_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    let source_authority_family_sha256 = registry_file_family_sha256(source_registry.path())?;
    let destination_authority_family_sha256 =
        registry_file_family_sha256(destination_registry.path())?;

    let source_control = source_registry
        .read_control()
        .map_err(|error| BundleImportError::new(error.code()))?;
    let destination_control = destination_registry
        .read_control()
        .map_err(|error| BundleImportError::new(error.code()))?;
    if source_control.state != crate::AuthorityState::Sealed
        || source_control.destination_state != crate::DestinationState::Empty
        || destination_control.state != crate::AuthorityState::Inactive
        || destination_control.destination_state != crate::DestinationState::Offered
        || destination_control.destination_offer.as_ref() != Some(&grant.offer)
        || destination_control.writer_generation != grant.binding.target_generation
    {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    validate_destination_operations(destination_registry)?;
    if grant.binding.source_instance_id != source_registry.key().device_instance_id()
        || grant.binding.destination_instance_id != destination_registry.key().device_instance_id()
        || grant.binding.branch_id != source_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    let fresh_grant = crate::bundle::issue_managed_transfer_grant_verified(
        &source_db,
        &candidate_dir,
        source_registry,
        source_sealing_operation_id,
        source_sealed_operation_id,
        grant.offer.clone(),
    )
    .map_err(|error| BundleImportError::new(error.code()))?;
    if fresh_grant != *grant {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    let verified = validate_bundle(&candidate_dir)?;
    let decoded = decode_bundle(&verified)?;
    validate_candidate_against_grant(
        &verified,
        &decoded,
        source_registry,
        destination_registry,
        grant,
    )?;
    let stage_db_file = stage_db_filename(&verified.root_digest)?;
    let final_stage_db = target.join(&stage_db_file);
    let registry_db_file = if decoded.external_branch.is_some() {
        Some(
            crate::storage::external_registry_path(&final_stage_db)
                .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
                .to_owned(),
        )
    } else {
        None
    };
    Ok(ManagedPreflight {
        source_db_path_sha256: canonical_path_digest(&source_db)?,
        candidate_path_sha256: canonical_path_digest(&candidate_root)?,
        target_path_sha256: canonical_path_digest(&target)?,
        grant_sha256: grant_digest(grant)?,
        source_authority_family_sha256,
        destination_authority_family_sha256,
        source_db,
        candidate_dir,
        target_dir: target.clone(),
        target_parent: target
            .parent()
            .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
            .to_path_buf(),
        source_control,
        destination_control,
        verified,
        decoded,
        stage_db_file,
        registry_db_file,
    })
}

fn valid_managed_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn require_regular_file(path: &Path) -> Result<(), BundleImportError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    Ok(())
}

fn canonical_existing_path(path: &Path) -> Result<PathBuf, BundleImportError> {
    fs::canonicalize(path).map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))
}

fn reject_raw_parent_component(path: &Path) -> Result<(), BundleImportError> {
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    Ok(())
}

fn canonical_target_path(path: &Path, allow_existing: bool) -> Result<PathBuf, BundleImportError> {
    if path.as_os_str().is_empty() {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    let absolute = absolute_path(path)?;
    let parent = absolute
        .parent()
        .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    require_real_directory(parent).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let name = absolute
        .file_name()
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .ok_or_else(|| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    if name.to_str().is_none() {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    let canonical = fs::canonicalize(parent)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
        .join(name);
    if path_is_present(&canonical) && !allow_existing {
        return Err(BundleImportError::new("PREPARE_CONFLICT"));
    }
    Ok(canonical)
}

fn path_within(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

fn canonical_path_digest(path: &Path) -> Result<String, BundleImportError> {
    let text = path
        .to_str()
        .ok_or_else(|| BundleImportError::new("MANAGED_PREPARE_INVALID"))?
        .replace('/', "\\");
    let text = if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    };
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(text.as_bytes()))
    ))
}

fn canonical_authority_root(
    registry: &crate::AuthorityRegistry,
) -> Result<PathBuf, BundleImportError> {
    let metadata = fs::symlink_metadata(registry.root())
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(BundleImportError::new("STAGED_PROOF_INVALID"));
    }
    canonical_existing_path(registry.root())
        .map_err(|_| BundleImportError::new("STAGED_PROOF_INVALID"))
}

fn grant_digest(grant: &crate::TransferGrant) -> Result<String, BundleImportError> {
    let value = serde_json::to_value(grant)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    let bytes = crate::canonical_json(&value)
        .map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn registry_file_family_sha256(path: &Path) -> Result<String, BundleImportError> {
    registry_file_family_sha256_with(path, None)
}

/// Byte-family digest of an authority store, its sidecars and their absence
/// markers.
///
/// The digest does not depend on where the bytes come from: the same members are
/// read in the same order and the same separators are fed to the hasher, so a
/// reserved read and a fresh path read produce identical bytes for identical
/// content.
///
/// `reader` is present only for a reserved verification, where the bytes have to
/// come from the SQLite file objects that already own the admission lock. A
/// reserved verification never falls back to a path read: an unverifiable member
/// fails closed.
fn registry_file_family_sha256_with(
    path: &Path,
    reader: Option<&ReservedFamilyReader<'_>>,
) -> Result<String, BundleImportError> {
    let mut bytes = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let member = PathBuf::from(format!("{}{}", path.display(), suffix));
        let metadata = match fs::symlink_metadata(&member) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bytes.extend_from_slice(suffix.as_bytes());
                bytes.push(0);
                bytes.push(0);
                continue;
            }
            Err(_) => return Err(BundleImportError::new("MANAGED_PREPARE_INVALID")),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
        }
        bytes.extend_from_slice(suffix.as_bytes());
        bytes.push(0);
        let member_bytes = match reader {
            Some(reader) => reader.member_bytes(path, suffix, metadata.len())?,
            None => {
                fs::read(&member).map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))?
            }
        };
        bytes.extend_from_slice(&member_bytes);
        bytes.push(0);
    }
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

/// Exact byte-family reader for a reserved activation admission or publication.
///
/// POSIX advisory locks belong to the *process*, not to a descriptor: closing
/// any descriptor for an inode releases every `fcntl` lock this process holds on
/// that inode, including the SQLite `RESERVED` lock that is the admission fence.
/// A reserved verifier therefore never opens an authority store, its
/// `-journal` or any sidecar. It reads exactly the bytes the path reader would
/// have read, through the `sqlite3_file` objects of the connections that already
/// hold the locks: `xFileSize` and `xRead` are an `fstat` and a `pread` on an
/// existing descriptor, so no lock can be cancelled and no lock that a
/// competing same-process transaction takes later can be released by a stale
/// close.
///
/// The digest stays bound to the pathname through `SQLITE_FCNTL_HAS_MOVED`, so a
/// store that was renamed, deleted or replaced while the connection held it is
/// detected instead of silently hashing a stale inode.
///
/// Sidecars are classified by the path with `symlink_metadata` only, never by a
/// descriptor: an absent member contributes its absence marker, `-wal` and
/// `-shm` are rejected because the authority preflight rejects WAL stores and
/// SQLite exposes no file control for either of them, and `-journal` is read
/// through SQLite's own journal handle. A journal present on disk with no
/// handle behind it fails closed rather than being opened by path, since a hot
/// journal means the authority image is uncertain anyway.
///
/// `xFileSize` and `xRead` bypass the pager cache and return on-disk bytes, so a
/// reader is only meaningful *before the first write statement* on the borrowed
/// connection. Every call site captures the family ahead of its transaction's
/// first write, where the on-disk bytes are exactly the committed image the path
/// reader sees.
///
/// Both connections are borrowed for the whole life of the reader and are used
/// exclusively for these reads: `rusqlite::Connection` is not `Sync`, so the
/// shared borrow keeps each handle open and out of reach of other threads while
/// the `sqlite3_file` pointers are in use, and no write may run on either
/// connection meanwhile.
///
/// Windows releases no `fcntl` locks when a descriptor closes, so the reserved
/// verifier keeps its historical open/read/close behaviour there.
#[cfg(unix)]
struct ReservedFamilyReader<'a> {
    source_path: PathBuf,
    source: &'a Connection,
    destination_path: PathBuf,
    destination: &'a Connection,
}

/// Windows carries no authority-store handle for the reserved path: mandatory
/// byte-range locks are released only by the handle that owns them, so a
/// transient read cannot cancel a peer's lock and the reserved verifier keeps
/// the historical path read instead of reaching into SQLite's descriptor.
#[cfg(not(unix))]
struct ReservedFamilyReader<'a> {
    _lifetime: std::marker::PhantomData<&'a ()>,
}

#[cfg(unix)]
impl<'a> ReservedFamilyReader<'a> {
    fn new(
        source_registry: &crate::AuthorityRegistry,
        source: &'a Connection,
        destination_registry: &crate::AuthorityRegistry,
        destination: &'a Connection,
    ) -> Self {
        Self {
            source_path: source_registry.path().to_path_buf(),
            source,
            destination_path: destination_registry.path().to_path_buf(),
            destination,
        }
    }

    /// Exact bytes of one family member of `store`, read without any descriptor
    /// event. `stat_len` is the length the path currently reports.
    ///
    /// The pathname binding is checked before and after the read, so a store the
    /// connection no longer names fails closed instead of yielding bytes of a
    /// replaced inode. Only `""` and `-journal` have a readable handle; every
    /// other member is rejected.
    fn member_bytes(
        &self,
        store: &Path,
        suffix: &str,
        stat_len: u64,
    ) -> Result<Vec<u8>, BundleImportError> {
        let connection = self.connection(store)?;
        // Bytes taken from a handle are only witness for the path that names it.
        if sqlite_main_has_moved(connection) != Some(false) {
            return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
        }
        let bytes = match suffix {
            "" => sqlite_main_file(connection)
                .and_then(|file| sqlite_file_bytes(file, stat_len))
                .ok_or_else(|| BundleImportError::new("MANAGED_PREPARE_INVALID")),
            // A regular rollback journal is the only sidecar the authority
            // preflight tolerates, and SQLite exposes its own descriptor for it.
            // Without that descriptor the bytes cannot be verified without
            // poisoning the admission lock, so fail closed instead.
            "-journal" => sqlite_journal_file(connection)
                .and_then(|file| sqlite_file_bytes(file, stat_len))
                .ok_or_else(|| BundleImportError::new("MANAGED_PREPARE_INVALID")),
            // The authority preflight rejects WAL and shared memory, and SQLite
            // exposes no file control for either of them.
            _ => Err(BundleImportError::new("MANAGED_PREPARE_INVALID")),
        }?;
        if sqlite_main_has_moved(connection) != Some(false) {
            return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
        }
        Ok(bytes)
    }

    fn connection(&self, store: &Path) -> Result<&'a Connection, BundleImportError> {
        if store == self.source_path {
            Ok(self.source)
        } else if store == self.destination_path {
            Ok(self.destination)
        } else {
            Err(BundleImportError::new("MANAGED_PREPARE_INVALID"))
        }
    }
}

#[cfg(not(unix))]
impl<'a> ReservedFamilyReader<'a> {
    fn new(
        source_registry: &crate::AuthorityRegistry,
        source: &'a Connection,
        destination_registry: &crate::AuthorityRegistry,
        destination: &'a Connection,
    ) -> Self {
        let _ = (source_registry, source, destination_registry, destination);
        Self {
            _lifetime: std::marker::PhantomData,
        }
    }

    fn member_bytes(
        &self,
        store: &Path,
        suffix: &str,
        _stat_len: u64,
    ) -> Result<Vec<u8>, BundleImportError> {
        let member = PathBuf::from(format!("{}{}", store.display(), suffix));
        fs::read(&member).map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))
    }
}

/// `sqlite3_file` object of the connection's `main` database.
#[cfg(unix)]
fn sqlite_main_file(connection: &Connection) -> Option<*mut ffi::sqlite3_file> {
    let mut file: *mut ffi::sqlite3_file = std::ptr::null_mut();
    // SAFETY: `connection` is borrowed for the whole call, so its database and
    // the `sqlite3_file` it reports stay open. `sqlite3_file_control` only
    // stores the file pointer through `arg2` and takes no ownership of it.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            connection.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            (&mut file as *mut *mut ffi::sqlite3_file).cast::<core::ffi::c_void>(),
        )
    };
    (rc == ffi::SQLITE_OK && !file.is_null()).then_some(file)
}

/// `sqlite3_file` object of the connection's rollback journal, when SQLite has
/// one open.
#[cfg(unix)]
fn sqlite_journal_file(connection: &Connection) -> Option<*mut ffi::sqlite3_file> {
    let mut file: *mut ffi::sqlite3_file = std::ptr::null_mut();
    // SAFETY: as in `sqlite_main_file`; the journal descriptor belongs to the
    // connection and is only read here.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            connection.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_JOURNAL_POINTER,
            (&mut file as *mut *mut ffi::sqlite3_file).cast::<core::ffi::c_void>(),
        )
    };
    (rc == ffi::SQLITE_OK && !file.is_null()).then_some(file)
}

/// Report whether the file the connection holds is no longer the file its path
/// names. `None` means the VFS cannot answer, which callers treat as
/// unverifiable rather than as "unchanged".
#[cfg(unix)]
fn sqlite_main_has_moved(connection: &Connection) -> Option<bool> {
    let mut moved: core::ffi::c_int = 0;
    // SAFETY: as in `sqlite_main_file`; `sqlite3_file_control` writes a single
    // `c_int` through `arg2` and the pointee is a live local.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            connection.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_HAS_MOVED,
            (&mut moved as *mut core::ffi::c_int).cast::<core::ffi::c_void>(),
        )
    };
    (rc == ffi::SQLITE_OK).then_some(moved != 0)
}

/// Exact contents of an already-open `sqlite3_file`, read through its
/// `io_methods`.
///
/// `expected_len` is the length the path currently reports. A disagreement means
/// these bytes are not the ones the path designates, so the caller fails closed
/// instead of hashing a different image.
///
/// No descriptor is opened or closed here: `file` is SQLite's own descriptor for
/// a file the connection keeps open, and it is dereferenced only inside this
/// call, so the borrow held by `ReservedFamilyReader` bounds its lifetime and
/// nothing else may touch that connection meanwhile.
#[cfg(unix)]
fn sqlite_file_bytes(file: *mut ffi::sqlite3_file, expected_len: u64) -> Option<Vec<u8>> {
    const CHUNK: usize = 64 * 1024;
    // SAFETY: `file` comes from `sqlite_main_file` or `sqlite_journal_file` on a
    // live connection and stays valid for this call. `pMethods` is null-checked,
    // `iVersion` guards the v1 methods used here, `xFileSize` bounds every read,
    // and each buffer is sized from the length SQLite reports, so no read can
    // write outside `buffer`.
    unsafe {
        let methods = (*file).pMethods.as_ref()?;
        if methods.iVersion < 1 {
            return None;
        }
        let file_size = methods.xFileSize?;
        let read = methods.xRead?;
        let mut size: ffi::sqlite3_int64 = 0;
        if file_size(file, &mut size) != ffi::SQLITE_OK || size < 0 {
            return None;
        }
        if u64::try_from(size).ok()? != expected_len {
            return None;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(usize::try_from(size).ok()?).ok()?;
        let mut buffer = [0_u8; CHUNK];
        let mut offset: ffi::sqlite3_int64 = 0;
        while offset < size {
            let want = (size - offset).min(CHUNK as ffi::sqlite3_int64);
            let rc = read(
                file,
                buffer.as_mut_ptr().cast::<core::ffi::c_void>(),
                want as core::ffi::c_int,
                offset,
            );
            if rc != ffi::SQLITE_OK {
                // Includes SQLITE_IOERR_SHORT_READ: the image changed size.
                return None;
            }
            bytes.extend_from_slice(&buffer[..want as usize]);
            offset += want;
        }
        Some(bytes)
    }
}

fn validate_destination_operations(
    registry: &crate::AuthorityRegistry,
) -> Result<(), BundleImportError> {
    let connection = Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleImportError::new("REGISTRY_STATE"))?;
    let mut statement = connection
        .prepare("SELECT phase FROM transfer_operations ORDER BY operation_id, phase")
        .map_err(|_| BundleImportError::new("REGISTRY_STATE"))?;
    let phases = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| BundleImportError::new("REGISTRY_STATE"))?
        .collect::<Result<Vec<String>, _>>()
        .map_err(|_| BundleImportError::new("REGISTRY_STATE"))?;
    if phases.len() != 1 || phases[0] != "DESTINATION_OFFERED" {
        return Err(BundleImportError::new("REGISTRY_STATE"));
    }
    Ok(())
}

fn validate_candidate_against_grant(
    bundle: &VerifiedBundle,
    decoded: &DecodedBundle,
    source_registry: &crate::AuthorityRegistry,
    destination_registry: &crate::AuthorityRegistry,
    grant: &crate::TransferGrant,
) -> Result<(), BundleImportError> {
    let binding = &grant.binding;
    let sealed_head = binding
        .sealed_head
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let semantic_hash = binding
        .semantic_state_hash
        .as_deref()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let history_hash = binding
        .history_hash
        .as_deref()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    let bundle_digest = binding
        .bundle_digest
        .as_deref()
        .ok_or_else(|| BundleImportError::new("TRANSFER_MISMATCH"))?;
    if bundle.root_digest != bundle_digest
        || digest_ref(&decoded.semantic_hash) != semantic_hash
        || grant.source_seal_receipt.bundle_digest != bundle_digest
        || grant.source_seal_receipt.semantic_state_hash != semantic_hash
        || grant.source_seal_receipt.history_hash != history_hash
        || grant.source_seal_receipt.sealed_head != sealed_head
    {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    let core = as_object(&bundle.manifest_core)?;
    if required_string(core, "world_id")? != source_registry.key().world_id()
        || required_string(core, "branch_id")? != source_registry.key().branch_id()
        || source_registry.key().world_id() != destination_registry.key().world_id()
        || source_registry.key().branch_id() != destination_registry.key().branch_id()
    {
        return Err(BundleImportError::new("TRANSFER_MISMATCH"));
    }
    let closure = as_object(
        core.get("closure")
            .ok_or_else(|| BundleImportError::new("HISTORY_INVALID"))?,
    )?;
    let head = crate::parse_counter(required_string(closure, "event_head_seq")?)
        .map_err(|_| BundleImportError::new("HISTORY_INVALID"))?;
    if head != sealed_head || required_string(closure, "event_head_digest")? != history_hash {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    if decoded.main_branch.world_id != source_registry.key().world_id()
        || decoded.main_branch.branch_id != source_registry.key().branch_id()
    {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    Ok(())
}

fn path_is_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn absolute_path(path: &Path) -> Result<PathBuf, BundleImportError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()
            .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
            .join(path))
    }
}

fn stage_db_filename(root_digest: &str) -> Result<String, BundleImportError> {
    let hex = root_digest
        .strip_prefix("sha256:")
        .ok_or_else(|| BundleImportError::new("DIGEST_MISMATCH"))?;
    if hex.len() != 64 {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    Ok(format!("world.stage.{}.sqlite", &hex[..16]))
}

fn create_staging_dir(parent: &Path, target_dir: &Path) -> Result<PathBuf, BundleImportError> {
    let target_name = target_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?
        .as_nanos();
    for attempt in 0..64_u32 {
        let candidate = parent.join(format!(
            ".{target_name}.wp5b2b-stage-{}-{nonce}-{attempt}",
            std::process::id()
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(BundleImportError::new("OUTPUT_WRITE_FAILED")),
        }
    }
    Err(BundleImportError::new("OUTPUT_WRITE_FAILED"))
}

fn require_real_directory(path: &Path) -> Result<(), BundleImportError> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| BundleImportError::new("INPUT_UNAVAILABLE"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(BundleImportError::new("INPUT_UNAVAILABLE"));
    }
    Ok(())
}

const BUNDLE_SCHEMA: &str = "rw.bundle/0.1-draft";
const WORLD_SCHEMA: &str = "wp3c.protocol/0.1";
const REGISTRY_SCHEMA: &str = "wp3c.registry/0.1";
const ABSENT_REGISTRY: &str = "ABSENT_ROOT_REGISTRY";
const OWNERSHIP_PROTOCOL: &str = "rw.transfer/0.1-draft";

const CAPABILITIES: [&str; 5] = [
    "branch.lineage.verify",
    "history.read",
    "mind.private.preserve",
    "resource.manifest.read",
    "source.schema.wp3c",
];

const SECTION_SPECS: [(&str, &str, &str); 10] = [
    ("sections/01_identity.json", "identity", "R"),
    ("sections/02_history.json", "history", "R"),
    ("sections/03_lineage.json", "lineage", "R"),
    ("sections/04_minds.json", "minds", "N"),
    ("sections/05_mind_jobs.json", "mind_jobs", "N"),
    ("sections/06_observations.json", "observations", "N"),
    ("sections/07_scheduler.json", "scheduler", "R"),
    ("sections/08_resources.json", "resources", "R"),
    ("sections/09_recovery.json", "recovery", "R"),
    ("sections/10_integrity.json", "integrity", "R"),
];

const MANIFEST_KEYS: [&str; 14] = [
    "branch_id",
    "capabilities_required",
    "closure",
    "data_portability",
    "format_version",
    "pause_fence_id",
    "process_resumability",
    "profile",
    "sections",
    "snapshot_id",
    "source",
    "versions",
    "world_id",
    "writer_ownership",
];

const SOURCE_KEYS: [&str; 4] = [
    "producer_kind",
    "producer_revision",
    "source_db_sha256",
    "source_registry_sha256",
];

const VERSION_KEYS: [&str; 4] = [
    "bundle_schema",
    "ownership_protocol",
    "registry_version",
    "world_schema",
];

const CLOSURE_KEYS: [&str; 3] = [
    "event_head_digest",
    "event_head_seq",
    "snapshot_sim_time_ms",
];

const DESCRIPTOR_KEYS: [&str; 8] = [
    "byte_length",
    "critical",
    "digest",
    "encoding",
    "path",
    "privacy",
    "role",
    "schema_version",
];

#[derive(Debug)]
struct VerifiedBundle {
    root_digest: String,
    manifest_core: Value,
    sections: BTreeMap<String, Value>,
    object_bytes: BTreeMap<String, Vec<u8>>,
    files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug)]
struct RawRow {
    key: String,
    bytes: Vec<u8>,
    value: Value,
}

#[derive(Debug)]
struct BranchData {
    branch_id: String,
    world_id: String,
    parent_branch_id: Option<String>,
    checkpoint_id: Option<String>,
    status: String,
    writer_generation: u64,
    run_epoch: u64,
    operation_id: String,
    provenance_digest: String,
}

#[derive(Debug)]
struct DecodedBundle {
    genesis: crate::domain::WorldState,
    projection: crate::domain::WorldState,
    control: crate::domain::ControlState,
    events: Vec<crate::domain::EventRecord>,
    checkpoints: Vec<RawRow>,
    config_revision: Option<RawRow>,
    config_commands: Vec<RawRow>,
    admin_drafts: Vec<RawRow>,
    admin_audits: Vec<RawRow>,
    main_branch: BranchData,
    external_branch: Option<BranchData>,
    mirror_rows: BTreeMap<String, Vec<RawRow>>,
    semantic_hash: String,
}

fn validate_bundle(bundle_dir: &Path) -> Result<VerifiedBundle, BundleImportError> {
    require_real_directory(bundle_dir)?;
    let files = collect_files(bundle_dir)?;
    let manifest_bytes = files
        .get("manifest.json")
        .ok_or_else(|| BundleImportError::new("INPUT_UNAVAILABLE"))?;
    let manifest = parse_canonical(manifest_bytes)?;
    let envelope = as_object(&manifest)?;
    require_exact_keys(envelope, &["manifest_core", "root_digest"])?;
    let manifest_core = envelope
        .get("manifest_core")
        .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))?;
    let manifest_core_object = as_object(manifest_core)?;
    require_exact_keys(manifest_core_object, &MANIFEST_KEYS)?;

    let root_digest = required_string(envelope, "root_digest")?;
    require_digest(&root_digest)?;
    let expected_root = digest_value(manifest_core)?;
    if root_digest != expected_root {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    validate_manifest_core(manifest_core_object)?;

    let descriptor_values = manifest_core_object
        .get("sections")
        .and_then(Value::as_array)
        .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))?;
    if descriptor_values.len() != SECTION_SPECS.len() {
        return Err(BundleImportError::new("UNKNOWN_CRITICAL_SECTION"));
    }

    let mut expected_files = BTreeSet::from(["manifest.json".to_owned()]);
    let mut sections = BTreeMap::new();
    for (descriptor_value, (path, role, privacy)) in descriptor_values.iter().zip(SECTION_SPECS) {
        let descriptor = as_object(descriptor_value)?;
        require_exact_keys(descriptor, &DESCRIPTOR_KEYS)?;
        let descriptor_path = required_string(descriptor, "path")?;
        if !is_safe_relative_path(descriptor_path) {
            return Err(BundleImportError::new("UNSAFE_PATH"));
        }
        if descriptor_path != path
            || required_string(descriptor, "role")? != role
            || required_string(descriptor, "privacy")? != privacy
            || required_string(descriptor, "encoding")? != "canonical-json"
            || required_string(descriptor, "schema_version")? != BUNDLE_SCHEMA
        {
            return Err(BundleImportError::new("UNKNOWN_CRITICAL_SECTION"));
        }
        if descriptor.get("critical") != Some(&Value::Bool(true)) {
            return Err(BundleImportError::new("CRITICAL_SECTION_MISMARKED"));
        }
        let section_bytes = files
            .get(path)
            .ok_or_else(|| BundleImportError::new("INPUT_UNAVAILABLE"))?;
        let section_value = parse_canonical(section_bytes)?;
        let byte_length = required_string(descriptor, "byte_length")?;
        let expected_length = crate::parse_counter(&byte_length)
            .map_err(|_| BundleImportError::new("NON_CANONICAL_JSON"))?;
        if expected_length != section_bytes.len() as u64 {
            return Err(BundleImportError::new("DIGEST_MISMATCH"));
        }
        let digest = required_string(descriptor, "digest")?;
        require_digest(&digest)?;
        if digest != digest_bytes(section_bytes) {
            return Err(BundleImportError::new("DIGEST_MISMATCH"));
        }
        validate_section_shape(role, &section_value)?;
        expected_files.insert(path.to_owned());
        sections.insert(role.to_owned(), section_value);
    }

    let object_refs = collect_object_refs(&sections)?;
    let mut object_bytes = BTreeMap::new();
    for hex in object_refs {
        let path = format!("objects/sha256/{hex}");
        let bytes = files
            .get(&path)
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        let actual = format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)));
        if actual != hex {
            return Err(BundleImportError::new("DIGEST_MISMATCH"));
        }
        let _ = parse_strict(bytes)?;
        expected_files.insert(path);
        object_bytes.insert(hex, bytes.clone());
    }
    validate_typed_references(&sections, &object_bytes)?;
    if files.keys().any(|path| !expected_files.contains(path)) {
        return Err(BundleImportError::new("UNDECLARED_ENTRY"));
    }

    Ok(VerifiedBundle {
        root_digest: root_digest.to_owned(),
        manifest_core: manifest_core.clone(),
        sections,
        object_bytes,
        files,
    })
}

fn validate_section_shape(role: &str, section: &Value) -> Result<(), BundleImportError> {
    let object = as_object(section)?;
    let expected = match role {
        "identity" => [
            "capture",
            "genesis_object",
            "identity",
            "projection_object",
            "section",
            "source",
            "versions",
        ]
        .as_slice(),
        "history" => [
            "checkpoints",
            "events",
            "genesis_object",
            "physical_state_pointers",
            "projection_object",
            "replay",
            "section",
            "world_state_pointers",
        ]
        .as_slice(),
        "lineage" => [
            "admin_audit_objects",
            "admin_draft_objects",
            "branch_ref",
            "config_command_objects",
            "config_revision_object",
            "external_registry",
            "main_branch",
            "main_branch_object",
            "section",
            "source_raw_retained",
            "source_raw_sha256",
            "transform",
        ]
        .as_slice(),
        "minds" => ["projection_object", "references", "scope", "section"].as_slice(),
        "mind_jobs" => [
            "control_object",
            "mirror_objects",
            "projection_object",
            "references",
            "section",
        ]
        .as_slice(),
        "observations" => [
            "mirror_objects",
            "projection_object",
            "references",
            "section",
        ]
        .as_slice(),
        "scheduler" => [
            "control_object",
            "mirror_objects",
            "projection_object",
            "references",
            "section",
        ]
        .as_slice(),
        "resources" => [
            "data_portability",
            "projection_object",
            "references",
            "resource_closure_status",
            "resource_manifest",
            "section",
        ]
        .as_slice(),
        "recovery" => [
            "control_object",
            "mirror_objects",
            "process_resumability",
            "projection_object",
            "references",
            "section",
            "writer_ownership",
        ]
        .as_slice(),
        "integrity" => [
            "capabilities_required",
            "digests",
            "schema_inventory",
            "section",
            "source",
            "verification",
        ]
        .as_slice(),
        _ => return Err(BundleImportError::new("UNKNOWN_CRITICAL_SECTION")),
    };
    require_exact_keys(object, expected)?;
    if object.get("section").and_then(Value::as_str)
        != Some(match role {
            "identity" => "01_identity",
            "history" => "02_history",
            "lineage" => "03_lineage",
            "minds" => "04_minds",
            "mind_jobs" => "05_mind_jobs",
            "observations" => "06_observations",
            "scheduler" => "07_scheduler",
            "resources" => "08_resources",
            "recovery" => "09_recovery",
            "integrity" => "10_integrity",
            _ => unreachable!(),
        })
    {
        return Err(BundleImportError::new("UNKNOWN_CRITICAL_SECTION"));
    }
    Ok(())
}

fn section<'a>(bundle: &'a VerifiedBundle, role: &str) -> Result<&'a Value, BundleImportError> {
    bundle
        .sections
        .get(role)
        .ok_or_else(|| BundleImportError::new("UNKNOWN_CRITICAL_SECTION"))
}

fn object_raw(bundle: &VerifiedBundle, reference: &str) -> Result<RawRow, BundleImportError> {
    let hex = reference
        .strip_prefix("sha256:")
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    let bytes = bundle
        .object_bytes
        .get(hex)
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?
        .clone();
    let value = parse_strict(&bytes)?;
    Ok(RawRow {
        key: String::new(),
        bytes,
        value,
    })
}

fn object_ref<'a>(section: &'a Value, field: &str) -> Result<&'a str, BundleImportError> {
    section
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))
}

fn decode_object<T: DeserializeOwned>(
    bundle: &VerifiedBundle,
    reference: &str,
) -> Result<T, BundleImportError> {
    let raw = object_raw(bundle, reference)?;
    serde_json::from_value(raw.value)
        .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))
}

fn raw_rows_from_refs(
    bundle: &VerifiedBundle,
    values: &Value,
    field: &str,
    table: &str,
) -> Result<Vec<RawRow>, BundleImportError> {
    let refs = values
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    refs.iter()
        .map(|reference| {
            let reference = reference
                .as_str()
                .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
            let mut row = object_raw(bundle, reference)?;
            row.key = row_key(table, &row.value)?;
            Ok(row)
        })
        .collect()
}

// The command id is the durable idempotency lookup key used by Runtime::save_configuration.
// Legacy non-empty config_command_objects containing only record JSON are intentionally
// rejected: those bundles did not retain the original key and cannot be imported losslessly.
fn config_commands_from_refs(
    bundle: &VerifiedBundle,
    lineage: &Value,
) -> Result<Vec<RawRow>, BundleImportError> {
    let refs = lineage
        .get("config_command_objects")
        .and_then(Value::as_array)
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    let mut ids = BTreeSet::new();
    let mut rows = Vec::with_capacity(refs.len());
    for reference in refs {
        let reference = reference
            .as_str()
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        let wire = object_raw(bundle, reference)?;
        let wrapper = as_object(&wire.value)?;
        require_exact_keys(wrapper, &["kind", "command_id", "record_json"])?;
        if required_string(wrapper, "kind")? != "config-command-keyed-v1" {
            return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
        }
        let id = required_string(wrapper, "command_id")?;
        if id.is_empty() || id.len() > 128 || !id.is_ascii() || !ids.insert(id.to_owned()) {
            return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
        }
        if contains_secret_like_value(&Value::String(id.to_owned())) {
            return Err(BundleImportError::new(
                "SECRET_OR_CREDENTIAL_VALUE_DETECTED",
            ));
        }
        let bytes = required_string(wrapper, "record_json")?.as_bytes().to_vec();
        let value = parse_strict(&bytes)?;
        rows.push(RawRow {
            key: id.to_owned(),
            bytes,
            value,
        });
    }
    Ok(rows)
}

fn row_key(table: &str, value: &Value) -> Result<String, BundleImportError> {
    if table == "idempotency" {
        let scope = value
            .get("scope")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        let command_key = value
            .get("command_key")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        return serde_json::to_string(&[scope, command_key])
            .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
    }
    let key = match table {
        "receipts" => "receipt_id",
        "mind_jobs" => "job_id",
        "tasks" | "cancelled_tasks" => "task_id",
        "outbox" => "obligation_id",
        "action_workflows" => "intent_id",
        "action_candidates" => "candidate_id",
        "frontier_groups" => "group_id",
        "actor_fairness" => "actor_id",
        "checkpoints" => "checkpoint_id",
        "admin_drafts" => "draft_id",
        "admin_audits" => "event_id",
        _ => return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED")),
    };
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))
}

fn parse_branch_data(value: &Value) -> Result<BranchData, BundleImportError> {
    let object = as_object(value)?;
    require_exact_keys(
        object,
        &[
            "branch_id",
            "branch_ref",
            "checkpoint_id",
            "operation_id",
            "parent_branch_id",
            "provenance_digest",
            "run_epoch",
            "status",
            "world_id",
            "writer_generation",
        ],
    )?;
    let branch_id = required_string(object, "branch_id")?.to_owned();
    let world_id = required_string(object, "world_id")?.to_owned();
    if required_string(object, "branch_ref")? != format!("branch://{branch_id}") {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    let parent_branch_id = optional_string(object, "parent_branch_id")?;
    let checkpoint_id = optional_string(object, "checkpoint_id")?;
    let writer_generation = required_counter(object, "writer_generation")?;
    let run_epoch = required_counter(object, "run_epoch")?;
    let provenance_digest = required_string(object, "provenance_digest")?.to_owned();
    if provenance_digest.len() != 64
        || !provenance_digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    Ok(BranchData {
        branch_id,
        world_id,
        parent_branch_id,
        checkpoint_id,
        status: required_string(object, "status")?.to_owned(),
        writer_generation,
        run_epoch,
        operation_id: required_string(object, "operation_id")?.to_owned(),
        provenance_digest,
    })
}

fn required_counter(object: &Map<String, Value>, key: &str) -> Result<u64, BundleImportError> {
    match object.get(key) {
        Some(Value::String(value)) => crate::parse_counter(value)
            .map_err(|_| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT")),
        Some(Value::Number(value)) => value
            .as_u64()
            .ok_or_else(|| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT")),
        _ => Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT")),
    }
}

fn optional_string(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, BundleImportError> {
    match object.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        _ => Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT")),
    }
}

fn decode_bundle(bundle: &VerifiedBundle) -> Result<DecodedBundle, BundleImportError> {
    let core = as_object(&bundle.manifest_core)?;
    let world_id = required_string(core, "world_id")?;
    let branch_id = required_string(core, "branch_id")?;
    let identity = section(bundle, "identity")?;
    let identity_object = as_object(identity)?;
    let identity_value = as_object(
        identity_object
            .get("identity")
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?,
    )?;
    require_exact_keys(
        identity_object,
        &[
            "capture",
            "genesis_object",
            "identity",
            "projection_object",
            "section",
            "source",
            "versions",
        ],
    )?;
    require_exact_keys(
        identity_value,
        &[
            "branch_id",
            "genesis_event_id",
            "schema_version",
            "world_id",
        ],
    )?;
    if required_string(identity_value, "world_id")? != world_id
        || required_string(identity_value, "branch_id")? != branch_id
    {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    let genesis_ref = object_ref(identity, "genesis_object")?;
    let projection_ref = object_ref(identity, "projection_object")?;
    let genesis: crate::domain::WorldState = decode_object(bundle, genesis_ref)?;
    let projection: crate::domain::WorldState = decode_object(bundle, projection_ref)?;
    if genesis.world_identity.world_id != world_id
        || genesis.world_identity.branch_id != branch_id
        || genesis.world_identity.genesis_event_id
            != required_string(identity_value, "genesis_event_id")?
    {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    let schema_version = required_string(identity_value, "schema_version")?;
    if schema_version != crate::WP3C_PROTOCOL_VERSION
        || projection.versions.schema_version != schema_version
    {
        return Err(BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }

    let recovery = section(bundle, "recovery")?;
    let control_ref = object_ref(recovery, "control_object")?;
    let control: crate::domain::ControlState = decode_object(bundle, control_ref)?;
    if control.run_state != "PAUSED" {
        return Err(BundleImportError::new("SOURCE_NOT_PAUSED"));
    }
    let history = section(bundle, "history")?;
    let events = decode_events(bundle, history, &projection)?;
    let checkpoints = raw_rows_from_refs(bundle, history, "checkpoints", "checkpoints")?;
    for row in &checkpoints {
        let checkpoint: crate::CheckpointRecord = serde_json::from_value(row.value.clone())
            .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        if checkpoint.world_id != world_id
            || checkpoint.branch_id != branch_id
            || checkpoint.protocol_version != crate::WP3C_PROTOCOL_VERSION
            || checkpoint.status != "SEALED"
        {
            return Err(BundleImportError::new("HISTORY_INVALID"));
        }
        let snapshot: crate::domain::WorldState =
            serde_json::from_value(checkpoint.state_snapshot.clone())
                .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        if snapshot.world_identity.world_id != world_id
            || snapshot.world_identity.branch_id != branch_id
        {
            return Err(BundleImportError::new("HISTORY_INVALID"));
        }
        if let Some(config) = checkpoint.config_snapshot.as_ref() {
            validate_config(
                config,
                &serde_json::to_value(config)
                    .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?,
            )?;
        }
    }

    let lineage = section(bundle, "lineage")?;
    let main_branch_ref = object_ref(lineage, "main_branch_object")?;
    let main_branch_object = decode_object_value(bundle, main_branch_ref)?;
    let main_branch_inline = lineage
        .get("main_branch")
        .ok_or_else(|| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    if main_branch_object != *main_branch_inline {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    let main_branch = parse_branch_data(main_branch_inline)?;
    validate_root_branch_data(&main_branch, world_id, branch_id)?;

    let external = lineage
        .get("external_registry")
        .ok_or_else(|| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    let external_object = as_object(external)?;
    let external_has_branch =
        matches!(external_object.get("branch_object"), Some(Value::String(_)));
    if external_has_branch {
        require_exact_keys(
            external_object,
            &[
                "branch",
                "branch_object",
                "registry_version",
                "source_raw_retained",
                "source_raw_sha256",
                "transform",
            ],
        )?;
        if external_object
            .get("registry_version")
            .and_then(Value::as_str)
            != Some(REGISTRY_SCHEMA)
            || external_object.get("source_raw_retained") != Some(&Value::Bool(false))
            || external_object.get("transform").and_then(Value::as_str)
                != Some("branch_path_to_logical_ref")
        {
            return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
        }
        require_digest(
            external_object
                .get("source_raw_sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?,
        )?;
    } else {
        require_exact_keys(
            external_object,
            &["branch", "branch_object", "registry_version"],
        )?;
        if external_object.get("branch") != Some(&Value::Null)
            || external_object
                .get("registry_version")
                .and_then(Value::as_str)
                != Some(ABSENT_REGISTRY)
        {
            return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
        }
    }
    let external_branch = match external_object.get("branch_object") {
        Some(Value::Null) => None,
        Some(Value::String(reference)) => {
            let value = decode_object_value(bundle, reference)?;
            if value != external_object["branch"] {
                return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
            }
            let branch = parse_branch_data(&value)?;
            validate_root_branch_data(&branch, world_id, branch_id)?;
            Some(branch)
        }
        _ => return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT")),
    };
    let registry_version = core["versions"]["registry_version"]
        .as_str()
        .ok_or_else(|| BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"))?;
    if (registry_version == REGISTRY_SCHEMA) != external_branch.is_some() {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    if let Some(external_branch) = external_branch.as_ref() {
        if external_branch.branch_id != main_branch.branch_id
            || external_branch.world_id != main_branch.world_id
            || external_branch.provenance_digest != main_branch.provenance_digest
        {
            return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
        }
    }

    let config_revision = match lineage.get("config_revision_object") {
        Some(Value::Null) => None,
        Some(Value::String(reference)) => {
            let row = object_raw(bundle, reference)?;
            let config: crate::ConfigRevision = serde_json::from_value(row.value.clone())
                .map_err(|_| BundleImportError::new("PRIVACY_SCOPE_VIOLATION"))?;
            validate_config(&config, &row.value)?;
            Some(RawRow {
                key: "0".into(),
                ..row
            })
        }
        _ => return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED")),
    };
    let config_commands = config_commands_from_refs(bundle, lineage)?;
    for row in &config_commands {
        validate_config_command(row, world_id, branch_id)?;
    }
    let admin_drafts = raw_rows_from_refs(bundle, lineage, "admin_draft_objects", "admin_drafts")?;
    for row in &admin_drafts {
        let draft: crate::AdminDraft = serde_json::from_value(row.value.clone())
            .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        if draft.world_id != world_id || draft.branch_id != branch_id {
            return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
        }
    }
    let admin_audits = raw_rows_from_refs(bundle, lineage, "admin_audit_objects", "admin_audits")?;
    let event_ids = events
        .iter()
        .map(|event| event.event_id.as_str())
        .collect::<BTreeSet<_>>();
    for row in &admin_audits {
        let audit: crate::AdminInterventionAudit = serde_json::from_value(row.value.clone())
            .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        if audit.world_id != world_id
            || audit.branch_id != branch_id
            || !event_ids.contains(audit.event_id.as_str())
        {
            return Err(BundleImportError::new("HISTORY_INVALID"));
        }
    }

    validate_resource_section(bundle, &projection)?;
    validate_integrity_section(
        bundle,
        genesis_ref,
        projection_ref,
        control_ref,
        &projection,
        &control,
        history,
    )?;
    let mirror_rows = decode_and_validate_mirrors(bundle, &projection)?;
    let semantic_hash = integrity_semantic_hash(bundle)?;

    Ok(DecodedBundle {
        genesis,
        projection,
        control,
        events,
        checkpoints,
        config_revision,
        config_commands,
        admin_drafts,
        admin_audits,
        main_branch,
        external_branch,
        mirror_rows,
        semantic_hash,
    })
}

fn materialize_stage(
    bundle: &VerifiedBundle,
    decoded: &DecodedBundle,
    staging_stage_db: &Path,
    final_stage_db: &Path,
    staging_dir: &Path,
    registry_db_file: Option<&str>,
) -> Result<(), BundleImportError> {
    if path_is_present(staging_stage_db) {
        return Err(BundleImportError::new("OUTPUT_ALREADY_EXISTS"));
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(staging_stage_db)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let conn = Connection::open_with_flags(staging_stage_db, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    storage_ok(crate::storage::configure(&conn), "OUTPUT_WRITE_FAILED")?;
    storage_ok(
        crate::storage::create_schema(&conn, WORLD_SCHEMA),
        "OUTPUT_WRITE_FAILED",
    )?;
    storage_ok(
        crate::storage::write_meta(&conn, "schema_version", WORLD_SCHEMA),
        "OUTPUT_WRITE_FAILED",
    )?;
    storage_ok(
        crate::storage::write_genesis(&conn, &decoded.genesis),
        "HISTORY_INVALID",
    )?;
    storage_ok(
        crate::storage::write_projection(&conn, &decoded.projection, &decoded.semantic_hash),
        "HISTORY_INVALID",
    )?;

    let mut control = decoded.control.clone();
    control.run_state = "PAUSED".to_owned();
    control.writer_state = "REVOKED".to_owned();
    storage_ok(
        crate::storage::write_control(&conn, &control),
        "HISTORY_INVALID",
    )?;
    for event in &decoded.events {
        storage_ok(
            crate::storage::insert_event(&conn, event),
            "HISTORY_INVALID",
        )?;
    }

    validate_materialization_mirrors(decoded)?;
    storage_ok(
        crate::storage::write_mirrors(&conn, &decoded.projection),
        "MIRROR_MISMATCH",
    )?;
    insert_auxiliary_rows(&conn, decoded)?;

    let main_record = staged_branch_record(&decoded.main_branch, final_stage_db);
    storage_ok(
        crate::storage::write_branch_registry(&conn, &main_record),
        "SOURCE_REGISTRY_INCONSISTENT",
    )?;
    drop(conn);

    if let Some(registry_db_file) = registry_db_file {
        let registry_path = staging_dir.join(registry_db_file);
        let registry = storage_ok(
            crate::storage::open_external_registry(&registry_path),
            "SOURCE_REGISTRY_INCONSISTENT",
        )?;
        let external = decoded
            .external_branch
            .as_ref()
            .ok_or_else(|| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
        let external_record = staged_branch_record(external, final_stage_db);
        storage_ok(
            crate::storage::write_external_branch(&registry, &external_record),
            "SOURCE_REGISTRY_INCONSISTENT",
        )?;
        drop(registry);
    }
    let _ = bundle;
    Ok(())
}

fn storage_ok<T>(result: crate::Result<T>, fallback: &'static str) -> Result<T, BundleImportError> {
    result.map_err(|error| match error.code() {
        "UNSUPPORTED_VERSION" => BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"),
        "CORRUPT_STATE" => BundleImportError::new("HISTORY_INVALID"),
        "BRANCH_NOT_PUBLISHED" => BundleImportError::new("BRANCH_NOT_PUBLISHED"),
        "BRANCH_REGISTRY_UNAVAILABLE" => BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"),
        _ => BundleImportError::new(fallback),
    })
}

fn staged_branch_record(branch: &BranchData, final_stage_db: &Path) -> crate::BranchRegistryRecord {
    crate::BranchRegistryRecord {
        branch_id: branch.branch_id.clone(),
        world_id: branch.world_id.clone(),
        parent_branch_id: branch.parent_branch_id.clone(),
        checkpoint_id: branch.checkpoint_id.clone(),
        status: "STAGED".to_owned(),
        branch_path: final_stage_db.display().to_string(),
        writer_generation: branch.writer_generation,
        run_epoch: branch.run_epoch,
        operation_id: branch.operation_id.clone(),
        provenance_digest: branch.provenance_digest.clone(),
    }
}

fn insert_auxiliary_rows(
    conn: &Connection,
    decoded: &DecodedBundle,
) -> Result<(), BundleImportError> {
    for row in &decoded.checkpoints {
        insert_json_row(conn, "checkpoints", &row.key, &row.bytes)?;
    }
    if let Some(row) = decoded.config_revision.as_ref() {
        let json = raw_json_text(row)?;
        conn.execute(
            "INSERT INTO config_revisions (id, json) VALUES (0, ?1)",
            params![json],
        )
        .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    }
    for row in &decoded.config_commands {
        insert_json_row(conn, "config_commands", &row.key, &row.bytes)?;
    }
    for row in &decoded.admin_drafts {
        insert_json_row(conn, "admin_drafts", &row.key, &row.bytes)?;
    }
    for row in &decoded.admin_audits {
        insert_json_row(conn, "admin_audits", &row.key, &row.bytes)?;
    }
    Ok(())
}

fn validate_materialization_mirrors(decoded: &DecodedBundle) -> Result<(), BundleImportError> {
    let expected = expected_mirror_values(&decoded.projection)?;
    if decoded.mirror_rows.len() != expected.len() {
        return Err(BundleImportError::new("MIRROR_MISMATCH"));
    }
    for (table, expected_rows) in expected {
        let rows = decoded
            .mirror_rows
            .get(&table)
            .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?;
        let mut actual = BTreeMap::new();
        for row in rows {
            if actual.insert(row.key.clone(), row.value.clone()).is_some() {
                return Err(BundleImportError::new("MIRROR_MISMATCH"));
            }
        }
        if actual != expected_rows {
            return Err(BundleImportError::new("MIRROR_MISMATCH"));
        }
    }
    Ok(())
}

fn raw_json_text(row: &RawRow) -> Result<&str, BundleImportError> {
    std::str::from_utf8(&row.bytes).map_err(|_| BundleImportError::new("INVALID_JSON"))
}

fn insert_json_row(
    conn: &Connection,
    table: &str,
    key: &str,
    bytes: &[u8],
) -> Result<(), BundleImportError> {
    let json = std::str::from_utf8(bytes).map_err(|_| BundleImportError::new("INVALID_JSON"))?;
    let sql = match table {
        "checkpoints" => "INSERT INTO checkpoints (id, json) VALUES (?1, ?2)",
        "config_commands" => "INSERT INTO config_commands (id, json) VALUES (?1, ?2)",
        "admin_drafts" => "INSERT INTO admin_drafts (id, json) VALUES (?1, ?2)",
        "admin_audits" => "INSERT INTO admin_audits (id, json) VALUES (?1, ?2)",
        _ => return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED")),
    };
    conn.execute(sql, params![key, json])
        .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    Ok(())
}

fn verify_stage(
    bundle: &VerifiedBundle,
    decoded: &DecodedBundle,
    staging_stage_db: &Path,
    final_stage_db: &Path,
    staging_dir: &Path,
    registry_db_file: Option<&str>,
) -> Result<(), BundleImportError> {
    let conn = Connection::open_with_flags(staging_stage_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BundleImportError::new("HISTORY_INVALID"))?;
    storage_ok(
        crate::storage::configure_read_only(&conn),
        "HISTORY_INVALID",
    )?;
    let (checked_state, checked_control) =
        storage_ok(crate::runtime::load_checked(&conn), "HISTORY_INVALID")?;
    let mut expected_control = decoded.control.clone();
    expected_control.run_state = "PAUSED".to_owned();
    expected_control.writer_state = "REVOKED".to_owned();
    if checked_state != decoded.projection || checked_control != expected_control {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    let (replayed, history_hash, head_seq) =
        storage_ok(crate::runtime::replay_store(&conn), "HISTORY_INVALID")?;
    if replayed != decoded.projection {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    let core = as_object(&bundle.manifest_core)?;
    let closure = as_object(
        core.get("closure")
            .ok_or_else(|| BundleImportError::new("HISTORY_INVALID"))?,
    )?;
    let expected_head = crate::parse_counter(required_string(closure, "event_head_seq")?)
        .map_err(|_| BundleImportError::new("HISTORY_INVALID"))?;
    let expected_hash = required_string(closure, "event_head_digest")?;
    if head_seq != expected_head || digest_ref(&history_hash) != expected_hash {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    if checked_control.head_seq != expected_head
        || checked_control.sim_time_ms
            != crate::parse_counter(required_string(closure, "snapshot_sim_time_ms")?)
                .map_err(|_| BundleImportError::new("HISTORY_INVALID"))?
    {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    storage_ok(
        crate::storage::validate_mirrors(&conn, &checked_state),
        "MIRROR_MISMATCH",
    )?;
    let main = storage_ok(
        crate::storage::read_branch_registry_record(&conn),
        "SOURCE_REGISTRY_INCONSISTENT",
    )?
    .ok_or_else(|| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    if main.status != "STAGED"
        || main.world_id != decoded.main_branch.world_id
        || main.branch_id != decoded.main_branch.branch_id
        || normalized_path(Path::new(&main.branch_path)) != normalized_path(final_stage_db)
    {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    require_zero_rows(&conn, "branch_operations")?;
    require_zero_rows(&conn, "branch_provenance")?;
    drop(conn);

    if let Some(registry_db_file) = registry_db_file {
        let registry_path = staging_dir.join(registry_db_file);
        let registry =
            Connection::open_with_flags(&registry_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
        storage_ok(
            crate::storage::configure_read_only(&registry),
            "SOURCE_REGISTRY_INCONSISTENT",
        )?;
        let version: String = registry
            .query_row(
                "SELECT version FROM registry_meta WHERE id = 0",
                [],
                |row| row.get(0),
            )
            .map_err(|_| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
        if version != REGISTRY_SCHEMA {
            return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
        }
        let external = storage_ok(
            crate::storage::read_external_branch(&registry, &main.branch_id),
            "SOURCE_REGISTRY_INCONSISTENT",
        )?
        .ok_or_else(|| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
        if external.status != "STAGED"
            || external.world_id != main.world_id
            || external.branch_id != main.branch_id
            || external.parent_branch_id != main.parent_branch_id
            || external.checkpoint_id != main.checkpoint_id
            || external.operation_id != main.operation_id
            || external.provenance_digest != main.provenance_digest
            || normalized_path(Path::new(&external.branch_path)) != normalized_path(final_stage_db)
        {
            return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
        }
        require_exact_row_count(&registry, "registry_branches", 1)?;
        require_zero_rows(&registry, "registry_operations")?;
        drop(registry);
    }

    ensure_sidecars_absent(staging_stage_db)?;
    if let Some(registry_db_file) = registry_db_file {
        ensure_sidecars_absent(&staging_dir.join(registry_db_file))?;
    }
    let before_stage = file_sha256(staging_stage_db)?;
    match crate::Runtime::open(staging_stage_db) {
        Ok(_) => return Err(BundleImportError::new("BRANCH_NOT_PUBLISHED")),
        Err(error) if error.code() != "BRANCH_NOT_PUBLISHED" => {
            return Err(BundleImportError::new("HISTORY_INVALID"));
        }
        Err(_) => {}
    }
    match crate::Runtime::open_read_only(staging_stage_db) {
        Ok(_) => return Err(BundleImportError::new("BRANCH_NOT_PUBLISHED")),
        Err(error) if error.code() != "BRANCH_NOT_PUBLISHED" => {
            return Err(BundleImportError::new("HISTORY_INVALID"));
        }
        Err(_) => {}
    }
    if file_sha256(staging_stage_db)? != before_stage {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    let _ = decoded;
    Ok(())
}

fn normalized_path(path: &Path) -> String {
    let normalized = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut text = normalized.to_string_lossy().replace('/', "\\");
    if cfg!(windows) {
        text = text.to_ascii_lowercase();
    }
    text
}

fn require_zero_rows(conn: &Connection, table: &str) -> Result<(), BundleImportError> {
    let sql = match table {
        "branch_operations" => "SELECT COUNT(*) FROM branch_operations",
        "branch_provenance" => "SELECT COUNT(*) FROM branch_provenance",
        "registry_operations" => "SELECT COUNT(*) FROM registry_operations",
        _ => return Err(BundleImportError::new("HISTORY_INVALID")),
    };
    let count: i64 = conn
        .query_row(sql, [], |row| row.get(0))
        .map_err(|_| BundleImportError::new("HISTORY_INVALID"))?;
    if count != 0 {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    Ok(())
}

fn require_exact_row_count(
    conn: &Connection,
    table: &str,
    expected: i64,
) -> Result<(), BundleImportError> {
    let sql = match table {
        "registry_branches" => "SELECT COUNT(*) FROM registry_branches",
        _ => return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT")),
    };
    let count: i64 = conn
        .query_row(sql, [], |row| row.get(0))
        .map_err(|_| BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"))?;
    if count != expected {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    Ok(())
}

fn ensure_sidecars_absent(path: &Path) -> Result<(), BundleImportError> {
    for suffix in ["-wal", "-shm", "-journal"] {
        if path_is_present(Path::new(&format!("{}{}", path.display(), suffix))) {
            return Err(BundleImportError::new("OUTPUT_WRITE_FAILED"));
        }
    }
    Ok(())
}

fn file_sha256(path: &Path) -> Result<String, BundleImportError> {
    let bytes = fs::read(path).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

fn ensure_bundle_unchanged(
    bundle_dir: &Path,
    before: &BTreeMap<String, Vec<u8>>,
) -> Result<(), BundleImportError> {
    let after = collect_files(bundle_dir)?;
    if &after != before {
        return Err(BundleImportError::new("INPUT_CHANGED"));
    }
    Ok(())
}

fn write_stage_receipt(
    bundle: &VerifiedBundle,
    decoded: &DecodedBundle,
    staging_dir: &Path,
    stage_db_file: &str,
    registry_db_file: Option<&str>,
) -> Result<(), BundleImportError> {
    let receipt = build_stage_receipt(bundle, decoded, stage_db_file, registry_db_file)?;
    let bytes = canonical_stage_receipt_bytes(&receipt)?;
    let path = staging_dir.join("stage_receipt.json");
    if path_is_present(&path) {
        return Err(BundleImportError::new("OUTPUT_ALREADY_EXISTS"));
    }
    fs::write(&path, bytes).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    file.sync_all()
        .map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    Ok(())
}

fn build_stage_receipt(
    bundle: &VerifiedBundle,
    decoded: &DecodedBundle,
    stage_db_file: &str,
    registry_db_file: Option<&str>,
) -> Result<StageReceipt, BundleImportError> {
    let core = as_object(&bundle.manifest_core)?;
    let closure = as_object(
        core.get("closure")
            .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))?,
    )?;
    Ok(StageReceipt {
        activation: "NOT_ATTEMPTED".to_owned(),
        branch_id: required_string(core, "branch_id")?.to_owned(),
        format_version: "rw.stage-import/0.1-draft".to_owned(),
        process_resumability: "NOT_CLAIMED".to_owned(),
        publication_durability: "ATOMIC_RENAME_ONLY".to_owned(),
        registry_db_file: registry_db_file.map(str::to_owned),
        run_state: "PAUSED".to_owned(),
        source_bundle_root_digest: bundle.root_digest.clone(),
        source_history_head_digest: required_string(closure, "event_head_digest")?.to_owned(),
        source_history_head_seq: required_string(closure, "event_head_seq")?.to_owned(),
        source_snapshot_id: required_string(core, "snapshot_id")?.to_owned(),
        stage_db_file: stage_db_file.to_owned(),
        stage_status: "STAGED".to_owned(),
        target_db_verification: "PASS".to_owned(),
        verified_projection_semantic_hash: digest_ref(&decoded.semantic_hash),
        world_id: required_string(core, "world_id")?.to_owned(),
        writer_ownership: "NOT_GRANTED".to_owned(),
        writer_state: "REVOKED".to_owned(),
    })
}

fn canonical_stage_receipt_bytes(receipt: &StageReceipt) -> Result<Vec<u8>, BundleImportError> {
    let value =
        serde_json::to_value(receipt).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))?;
    crate::canonical_json(&value).map_err(|_| BundleImportError::new("OUTPUT_WRITE_FAILED"))
}

fn decode_object_value(
    bundle: &VerifiedBundle,
    reference: &str,
) -> Result<Value, BundleImportError> {
    Ok(object_raw(bundle, reference)?.value)
}

fn validate_root_branch_data(
    branch: &BranchData,
    world_id: &str,
    branch_id: &str,
) -> Result<(), BundleImportError> {
    if branch.world_id != world_id
        || branch.branch_id != branch_id
        || branch.parent_branch_id.is_some()
        || branch.checkpoint_id.is_some()
        || branch.operation_id != "genesis"
        || branch.status != "PUBLISHED"
    {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    Ok(())
}

fn decode_events(
    bundle: &VerifiedBundle,
    history: &Value,
    projection: &crate::domain::WorldState,
) -> Result<Vec<crate::domain::EventRecord>, BundleImportError> {
    let history_object = as_object(history)?;
    let genesis_ref = object_ref(history, "genesis_object")?;
    let projection_ref = object_ref(history, "projection_object")?;
    if genesis_ref != object_ref(section(bundle, "identity")?, "genesis_object")?
        || projection_ref != object_ref(section(bundle, "identity")?, "projection_object")?
    {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    let headers = history_object
        .get("events")
        .and_then(Value::as_array)
        .ok_or_else(|| BundleImportError::new("HISTORY_INVALID"))?;
    let mut events = Vec::with_capacity(headers.len());
    for (index, header) in headers.iter().enumerate() {
        let header = as_object(header)?;
        require_exact_keys(
            header,
            &[
                "event_id",
                "object",
                "post_hash",
                "prev_hash",
                "seq",
                "sim_time_ms",
            ],
        )?;
        let reference = required_string(header, "object")?;
        let event: crate::domain::EventRecord = decode_object(bundle, reference)?;
        let expected_seq = (index as u64) + 1;
        if event.seq != expected_seq
            || required_string(header, "seq")? != event.seq.to_string()
            || required_string(header, "event_id")? != event.event_id
            || required_string(header, "sim_time_ms")? != event.sim_time_ms.to_string()
            || required_string(header, "prev_hash")? != digest_ref(&event.prev_hash)
            || required_string(header, "post_hash")? != digest_ref(&event.post_hash)
            || event.branch_id != projection.world_identity.branch_id
        {
            return Err(BundleImportError::new("HISTORY_INVALID"));
        }
        events.push(event);
    }
    let replay = as_object(
        history_object
            .get("replay")
            .ok_or_else(|| BundleImportError::new("HISTORY_INVALID"))?,
    )?;
    let head_seq = required_string(replay, "head_seq")?;
    let expected_head = events.last().map(|event| event.seq).unwrap_or(0);
    if crate::parse_counter(head_seq).map_err(|_| BundleImportError::new("HISTORY_INVALID"))?
        != expected_head
    {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    require_digest(&required_string(replay, "history_hash")?)?;
    Ok(events)
}

fn validate_config(config: &crate::ConfigRevision, value: &Value) -> Result<(), BundleImportError> {
    if !config.credential_ref_only || contains_secret_like_value(value) {
        return Err(BundleImportError::new("PRIVACY_SCOPE_VIOLATION"));
    }
    Ok(())
}

fn validate_config_command(
    row: &RawRow,
    world_id: &str,
    branch_id: &str,
) -> Result<(), BundleImportError> {
    let object = as_object(&row.value)?;
    require_exact_keys(object, &["digest", "revision"])?;
    let digest = required_string(object, "digest")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
    }
    let revision: crate::ConfigRevision = serde_json::from_value(
        object
            .get("revision")
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?
            .clone(),
    )
    .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    if revision.config_scope != format!("world:{world_id}:branch:{branch_id}") {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }
    validate_config(&revision, &Value::Object(object.clone()))
}

fn contains_secret_like_value(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.iter().any(|(key, child)| {
            let key = key.to_ascii_lowercase();
            let sensitive = [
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
            sensitive || contains_secret_like_value(child)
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

fn validate_resource_section(
    bundle: &VerifiedBundle,
    projection: &crate::domain::WorldState,
) -> Result<(), BundleImportError> {
    let resources = as_object(section(bundle, "resources")?)?;
    let entries = resources
        .get("resource_manifest")
        .and_then(Value::as_array)
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    if entries.len() != projection.resource_manifest.len() {
        return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
    }
    let expected_portability = if projection.resource_manifest.is_empty() {
        "DATA_PORTABLE_CANDIDATE"
    } else {
        "NOT_FULL_PORTABLE"
    };
    let manifest_core = as_object(&bundle.manifest_core)?;
    if resources.get("data_portability").and_then(Value::as_str) != Some(expected_portability)
        || manifest_core
            .get("data_portability")
            .and_then(Value::as_str)
            != Some(expected_portability)
        || resources
            .get("resource_closure_status")
            .and_then(Value::as_str)
            != Some(if entries.is_empty() {
                "EMPTY_CLOSED"
            } else {
                "UNRESOLVED"
            })
    {
        return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
    }
    let mut supplied_keys = BTreeSet::new();
    for entry in entries {
        let object = as_object(entry)?;
        require_exact_keys(
            object,
            &["key", "kind", "license_status", "path_scope", "resource_id"],
        )?;
        let path_scope = required_string(object, "path_scope")?;
        if !is_safe_relative_path(path_scope) {
            return Err(BundleImportError::new("UNSAFE_PATH"));
        }
        let key = required_string(object, "key")?;
        if !supplied_keys.insert(key.to_owned()) {
            return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
        }
        let expected = projection
            .resource_manifest
            .get(key)
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        if required_string(object, "resource_id")? != expected.resource_id
            || required_string(object, "kind")? != expected.kind
            || required_string(object, "license_status")? != expected.license_status
            || path_scope != expected.path_scope
        {
            return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
        }
    }
    let expected_keys = projection
        .resource_manifest
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    if supplied_keys != expected_keys {
        return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
    }
    Ok(())
}

fn validate_integrity_section(
    bundle: &VerifiedBundle,
    genesis_ref: &str,
    projection_ref: &str,
    control_ref: &str,
    projection: &crate::domain::WorldState,
    control: &crate::domain::ControlState,
    history_section: &Value,
) -> Result<(), BundleImportError> {
    let integrity = as_object(section(bundle, "integrity")?)?;
    let digests = as_object(
        integrity
            .get("digests")
            .ok_or_else(|| BundleImportError::new("DIGEST_MISMATCH"))?,
    )?;
    require_exact_keys(
        digests,
        &[
            "control",
            "genesis",
            "history_hash",
            "projection",
            "semantic_hash",
        ],
    )?;
    if required_string(digests, "genesis")? != genesis_ref
        || required_string(digests, "projection")? != projection_ref
        || required_string(digests, "control")? != control_ref
    {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    let integrity_history_hash = required_string(digests, "history_hash")?;
    require_digest(integrity_history_hash)?;

    let core = as_object(&bundle.manifest_core)?;
    let closure = as_object(
        core.get("closure")
            .ok_or_else(|| BundleImportError::new("HISTORY_INVALID"))?,
    )?;
    let history = as_object(history_section)?;
    let replay = as_object(
        history
            .get("replay")
            .ok_or_else(|| BundleImportError::new("HISTORY_INVALID"))?,
    )?;
    let replay_head = required_string(replay, "head_seq")?;
    let replay_history_hash = required_string(replay, "history_hash")?;
    if replay_head != required_string(closure, "event_head_seq")?
        || replay_history_hash != required_string(closure, "event_head_digest")?
    {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    if integrity_history_hash != replay_history_hash {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    let manifest_capabilities = core
        .get("capabilities_required")
        .ok_or_else(|| BundleImportError::new("UNSUPPORTED_CAPABILITY"))?;
    if integrity
        .get("capabilities_required")
        .ok_or_else(|| BundleImportError::new("UNSUPPORTED_CAPABILITY"))?
        != manifest_capabilities
    {
        return Err(BundleImportError::new("UNSUPPORTED_CAPABILITY"));
    }
    let snapshot_sim_time = crate::parse_counter(required_string(closure, "snapshot_sim_time_ms")?)
        .map_err(|_| BundleImportError::new("HISTORY_INVALID"))?;
    if snapshot_sim_time != control.sim_time_ms || snapshot_sim_time != projection.sim_time_ms {
        return Err(BundleImportError::new("HISTORY_INVALID"));
    }
    let semantic_hash = required_string(digests, "semantic_hash")?;
    require_digest(semantic_hash)?;
    let expected_semantic = crate::runtime::semantic_hash_of(projection)
        .map_err(|_| BundleImportError::new("DIGEST_MISMATCH"))?;
    if semantic_hash
        .strip_prefix("sha256:")
        .ok_or_else(|| BundleImportError::new("DIGEST_MISMATCH"))?
        != expected_semantic
    {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    let verification = as_object(
        integrity
            .get("verification")
            .ok_or_else(|| BundleImportError::new("DIGEST_MISMATCH"))?,
    )?;
    if verification.get("load_checked") != Some(&Value::String("PASS".into()))
        || verification.get("replay_store") != Some(&Value::String("PASS".into()))
        || verification.get("mirrors") != Some(&Value::String("PASS".into()))
        || verification.get("reference_closure") != Some(&Value::String("PASS".into()))
        || verification.get("source_paused") != Some(&Value::Bool(true))
    {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    Ok(())
}

fn integrity_semantic_hash(bundle: &VerifiedBundle) -> Result<String, BundleImportError> {
    let value = required_string(
        as_object(
            section(bundle, "integrity")?
                .get("digests")
                .ok_or_else(|| BundleImportError::new("DIGEST_MISMATCH"))?,
        )?,
        "semantic_hash",
    )?;
    Ok(value
        .strip_prefix("sha256:")
        .ok_or_else(|| BundleImportError::new("DIGEST_MISMATCH"))?
        .to_owned())
}

fn decode_and_validate_mirrors(
    bundle: &VerifiedBundle,
    projection: &crate::domain::WorldState,
) -> Result<BTreeMap<String, Vec<RawRow>>, BundleImportError> {
    let minds = section(bundle, "mind_jobs")?;
    let observations = section(bundle, "observations")?;
    let scheduler = section(bundle, "scheduler")?;
    let recovery = section(bundle, "recovery")?;
    let mut rows = BTreeMap::new();
    rows.insert(
        "mind_jobs".into(),
        raw_rows_from_refs(bundle, minds, "mirror_objects", "mind_jobs")?,
    );
    rows.insert(
        "receipts".into(),
        raw_rows_from_refs(bundle, observations, "mirror_objects", "receipts")?,
    );
    let scheduler_mirrors = scheduler
        .get("mirror_objects")
        .and_then(Value::as_object)
        .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?;
    for table in [
        "tasks",
        "cancelled_tasks",
        "action_workflows",
        "action_candidates",
        "frontier_groups",
        "actor_fairness",
    ] {
        rows.insert(
            table.into(),
            raw_rows_from_value_refs(
                bundle,
                scheduler_mirrors
                    .get(table)
                    .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?,
                table,
            )?,
        );
    }
    let recovery_mirrors = recovery
        .get("mirror_objects")
        .and_then(Value::as_object)
        .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?;
    for table in ["idempotency", "outbox"] {
        rows.insert(
            table.into(),
            raw_rows_from_value_refs(
                bundle,
                recovery_mirrors
                    .get(table)
                    .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?,
                table,
            )?,
        );
    }
    let expected = expected_mirror_values(projection)?;
    for (table, expected_rows) in expected {
        let actual_rows = rows
            .get(&table)
            .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?;
        let mut actual = BTreeMap::new();
        for row in actual_rows {
            if actual.insert(row.key.clone(), row.value.clone()).is_some() {
                return Err(BundleImportError::new("MIRROR_MISMATCH"));
            }
        }
        if actual != expected_rows {
            return Err(BundleImportError::new("MIRROR_MISMATCH"));
        }
    }
    Ok(rows)
}

fn raw_rows_from_value_refs(
    bundle: &VerifiedBundle,
    value: &Value,
    table: &str,
) -> Result<Vec<RawRow>, BundleImportError> {
    let refs = value
        .as_array()
        .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?;
    refs.iter()
        .map(|reference| {
            let reference = reference
                .as_str()
                .ok_or_else(|| BundleImportError::new("MIRROR_MISMATCH"))?;
            let mut row = object_raw(bundle, reference)?;
            row.key = row_key(table, &row.value)?;
            Ok(row)
        })
        .collect()
}

fn expected_mirror_values(
    state: &crate::domain::WorldState,
) -> Result<BTreeMap<String, BTreeMap<String, Value>>, BundleImportError> {
    let mut all = BTreeMap::new();
    all.insert(
        "receipts".into(),
        serialized_map(&state.perception_receipts)?,
    );
    all.insert("mind_jobs".into(), serialized_map(&state.mind_obligations)?);
    all.insert("tasks".into(), serialized_map(&state.scheduled_tasks)?);
    all.insert(
        "cancelled_tasks".into(),
        serialized_map(&state.cancelled_tasks)?,
    );
    all.insert(
        "idempotency".into(),
        serialized_map(&state.accepted_command_results)?,
    );
    all.insert("outbox".into(), serialized_map(&state.outbox_obligations)?);
    all.insert(
        "action_workflows".into(),
        serialized_map(&state.action_workflows)?,
    );
    all.insert(
        "action_candidates".into(),
        serialized_map(&state.frontier_admissions)?,
    );
    all.insert(
        "frontier_groups".into(),
        serialized_map(&state.frontier_groups)?,
    );
    all.insert(
        "actor_fairness".into(),
        serialized_map(&state.actor_fairness)?,
    );
    Ok(all)
}

fn serialized_map<T: Serialize>(
    values: &BTreeMap<String, T>,
) -> Result<BTreeMap<String, Value>, BundleImportError> {
    values
        .iter()
        .map(|(key, value)| {
            serde_json::to_value(value)
                .map(|value| (key.clone(), value))
                .map_err(|_| BundleImportError::new("MIRROR_MISMATCH"))
        })
        .collect()
}

fn validate_manifest_core(core: &Map<String, Value>) -> Result<(), BundleImportError> {
    if required_string(core, "format_version")? != BUNDLE_SCHEMA
        || required_string(core, "profile")? != "WORLD_DATA"
        || required_string(core, "process_resumability")? != "NOT_CLAIMED"
        || required_string(core, "writer_ownership")? != "NOT_GRANTED"
    {
        return Err(BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }
    if core.get("pause_fence_id") != Some(&Value::Null) {
        return Err(BundleImportError::new("UNSUPPORTED_BRANCH_PROFILE"));
    }
    let world_id = required_string(core, "world_id")?;
    let branch_id = required_string(core, "branch_id")?;
    if world_id.is_empty() || branch_id.is_empty() {
        return Err(BundleImportError::new("UNKNOWN_FIELD"));
    }

    let source = as_object(
        core.get("source")
            .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))?,
    )?;
    require_exact_keys(source, &SOURCE_KEYS)?;
    if required_string(source, "producer_kind")? != "realworld-r1-wp3c" {
        return Err(BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }
    let revision = required_string(source, "producer_revision")?;
    if revision.len() != 40 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(BundleImportError::new("UNKNOWN_FIELD"));
    }
    require_digest(&required_string(source, "source_db_sha256")?)?;
    let registry_digest = match source.get("source_registry_sha256") {
        Some(Value::Null) => None,
        Some(Value::String(value)) => {
            if value != ABSENT_REGISTRY {
                require_digest(value)?;
            }
            Some(value.as_str())
        }
        _ => return Err(BundleImportError::new("UNKNOWN_FIELD")),
    };

    let versions = as_object(
        core.get("versions")
            .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))?,
    )?;
    require_exact_keys(versions, &VERSION_KEYS)?;
    if required_string(versions, "bundle_schema")? != BUNDLE_SCHEMA
        || required_string(versions, "world_schema")? != WORLD_SCHEMA
        || required_string(versions, "ownership_protocol")? != OWNERSHIP_PROTOCOL
    {
        return Err(BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }
    let registry_version = required_string(versions, "registry_version")?;
    if registry_version != REGISTRY_SCHEMA && registry_version != ABSENT_REGISTRY {
        return Err(BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }
    if (registry_version == REGISTRY_SCHEMA) != registry_digest.is_some() {
        return Err(BundleImportError::new("SOURCE_REGISTRY_INCONSISTENT"));
    }

    let closure = as_object(
        core.get("closure")
            .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))?,
    )?;
    require_exact_keys(closure, &CLOSURE_KEYS)?;
    crate::parse_counter(&required_string(closure, "event_head_seq")?)
        .map_err(|_| BundleImportError::new("UNKNOWN_FIELD"))?;
    crate::parse_counter(&required_string(closure, "snapshot_sim_time_ms")?)
        .map_err(|_| BundleImportError::new("UNKNOWN_FIELD"))?;
    require_digest(&required_string(closure, "event_head_digest")?)?;

    let portability = required_string(core, "data_portability")?;
    if portability != "NOT_FULL_PORTABLE" && portability != "DATA_PORTABLE_CANDIDATE" {
        return Err(BundleImportError::new("UNSUPPORTED_SCHEMA_VERSION"));
    }
    require_digest(&required_string(core, "snapshot_id")?)?;

    let capabilities = core
        .get("capabilities_required")
        .and_then(Value::as_array)
        .ok_or_else(|| BundleImportError::new("UNSUPPORTED_CAPABILITY"))?;
    let actual = capabilities
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| BundleImportError::new("UNSUPPORTED_CAPABILITY"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if actual != CAPABILITIES || actual.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(BundleImportError::new("UNSUPPORTED_CAPABILITY"));
    }
    Ok(())
}

fn collect_files(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, BundleImportError> {
    fn visit(
        root: &Path,
        current: &Path,
        files: &mut BTreeMap<String, Vec<u8>>,
    ) -> Result<(), BundleImportError> {
        for entry in
            fs::read_dir(current).map_err(|_| BundleImportError::new("INPUT_UNAVAILABLE"))?
        {
            let entry = entry.map_err(|_| BundleImportError::new("INPUT_UNAVAILABLE"))?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)
                .map_err(|_| BundleImportError::new("INPUT_UNAVAILABLE"))?;
            if metadata.file_type().is_symlink() {
                return Err(BundleImportError::new("UNSAFE_PATH"));
            }
            if metadata.is_dir() {
                visit(root, &path, files)?;
            } else if metadata.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| BundleImportError::new("UNSAFE_PATH"))?;
                let relative = relative
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                files.insert(
                    relative,
                    fs::read(&path).map_err(|_| BundleImportError::new("INPUT_UNAVAILABLE"))?,
                );
            } else {
                return Err(BundleImportError::new("UNSAFE_PATH"));
            }
        }
        Ok(())
    }

    let mut files = BTreeMap::new();
    visit(root, root, &mut files)?;
    Ok(files)
}

fn parse_canonical(bytes: &[u8]) -> Result<Value, BundleImportError> {
    let value = parse_strict(bytes)?;
    let canonical =
        crate::canonical_json(&value).map_err(|_| BundleImportError::new("INVALID_JSON"))?;
    if canonical != bytes {
        return Err(BundleImportError::new("NON_CANONICAL_JSON"));
    }
    Ok(value)
}

fn parse_strict(bytes: &[u8]) -> Result<Value, BundleImportError> {
    crate::wire::parse_json_persisted(bytes).map_err(|error| map_wire_error(error.code()))
}

fn as_object(value: &Value) -> Result<&Map<String, Value>, BundleImportError> {
    value
        .as_object()
        .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))
}

fn required_string<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a str, BundleImportError> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| BundleImportError::new("UNKNOWN_FIELD"))
}

fn require_exact_keys(
    object: &Map<String, Value>,
    expected: &[&str],
) -> Result<(), BundleImportError> {
    let expected = expected.iter().copied().collect::<BTreeSet<_>>();
    let actual = object.keys().map(String::as_str).collect::<BTreeSet<_>>();
    if actual != expected {
        return Err(BundleImportError::new("UNKNOWN_FIELD"));
    }
    Ok(())
}

fn require_digest(value: &str) -> Result<(), BundleImportError> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(BundleImportError::new("DIGEST_MISMATCH"));
    }
    Ok(())
}

fn is_safe_relative_path(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('/')
        && !value.starts_with('\\')
        && !value.contains(':')
        && !value.contains('\\')
        && !value
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn digest_ref(value: &str) -> String {
    if value.starts_with("sha256:") {
        value.to_owned()
    } else {
        format!("sha256:{value}")
    }
}

fn digest_value(value: &Value) -> Result<String, BundleImportError> {
    let bytes =
        crate::canonical_json(value).map_err(|_| BundleImportError::new("DIGEST_MISMATCH"))?;
    Ok(digest_bytes(&bytes))
}

fn collect_object_refs(
    sections: &BTreeMap<String, Value>,
) -> Result<BTreeSet<String>, BundleImportError> {
    fn visit(
        value: &Value,
        object_context: bool,
        refs: &mut BTreeSet<String>,
    ) -> Result<(), BundleImportError> {
        match value {
            Value::Object(object) => {
                for (key, child) in object {
                    let context = object_context
                        || key == "object"
                        || key.ends_with("_object")
                        || key.ends_with("_objects")
                        || key == "branch_object"
                        || key == "mirror_objects"
                        || key == "checkpoints"
                        || key == "checkpoint_objects";
                    visit(child, context, refs)?;
                }
            }
            Value::Array(items) => {
                for child in items {
                    visit(child, object_context, refs)?;
                }
            }
            Value::String(reference) if object_context => {
                let Some(hex) = reference.strip_prefix("sha256:") else {
                    return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
                };
                if hex.len() != 64
                    || !hex
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                {
                    return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
                }
                refs.insert(hex.to_owned());
            }
            Value::Null if object_context => {}
            _ => {}
        }
        Ok(())
    }

    let mut refs = BTreeSet::new();
    for section in sections.values() {
        visit(section, false, &mut refs)?;
    }
    if refs.is_empty() {
        return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
    }
    Ok(refs)
}

struct TypedReferenceSpec {
    field: &'static str,
    source: &'static str,
    pointer: &'static str,
    optional_default: Option<&'static str>,
}

const MINDS_REFERENCE_SPECS: &[TypedReferenceSpec] = &[
    TypedReferenceSpec {
        field: "affect",
        source: "projection",
        pointer: "/affect",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "beliefs",
        source: "projection",
        pointer: "/beliefs",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "goals",
        source: "projection",
        pointer: "/goals",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "interpretations",
        source: "projection",
        pointer: "/interpretations",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "memories",
        source: "projection",
        pointer: "/memories",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "personality",
        source: "projection",
        pointer: "/personality",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "plans",
        source: "projection",
        pointer: "/plans",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "relationships",
        source: "projection",
        pointer: "/relationships",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "strategies",
        source: "projection",
        pointer: "/strategies",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "summaries",
        source: "projection",
        pointer: "/summaries",
        optional_default: Some("EMPTY_MAP"),
    },
];

const MIND_JOBS_REFERENCE_SPECS: &[TypedReferenceSpec] = &[
    TypedReferenceSpec {
        field: "mind_attempts",
        source: "control",
        pointer: "/mind_attempts",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "mind_obligations",
        source: "projection",
        pointer: "/mind_obligations",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "mind_rejection_counts",
        source: "control",
        pointer: "/mind_rejection_counts",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "next_mind_attempt_seq",
        source: "control",
        pointer: "/next_mind_attempt_seq",
        optional_default: None,
    },
];

const OBSERVATIONS_REFERENCE_SPECS: &[TypedReferenceSpec] = &[
    TypedReferenceSpec {
        field: "observations",
        source: "projection",
        pointer: "/observations",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "perception_receipts",
        source: "projection",
        pointer: "/perception_receipts",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "response_barriers",
        source: "projection",
        pointer: "/response_barriers",
        optional_default: None,
    },
];

const SCHEDULER_REFERENCE_SPECS: &[TypedReferenceSpec] = &[
    TypedReferenceSpec {
        field: "a3_actor_fairness",
        source: "projection",
        pointer: "/a3_actor_fairness",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "a3_admissions",
        source: "projection",
        pointer: "/a3_admissions",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "a3_frontier_groups",
        source: "projection",
        pointer: "/a3_frontier_groups",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "a3_progress_budget",
        source: "projection",
        pointer: "/a3_progress_budget",
        optional_default: Some("NONE"),
    },
    TypedReferenceSpec {
        field: "action_workflows",
        source: "projection",
        pointer: "/action_workflows",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "b_fork_origins",
        source: "projection",
        pointer: "/b_fork_origins",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "b_goal_plans",
        source: "projection",
        pointer: "/b_goal_plans",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "b_goal_progress",
        source: "projection",
        pointer: "/b_goal_progress",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "b_opportunities",
        source: "projection",
        pointer: "/b_opportunities",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "b_replan_audits",
        source: "projection",
        pointer: "/b_replan_audits",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "cancelled_tasks",
        source: "projection",
        pointer: "/cancelled_tasks",
        optional_default: Some("EMPTY_MAP"),
    },
    TypedReferenceSpec {
        field: "control_attempts",
        source: "control",
        pointer: "/attempts",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "inflight_actions",
        source: "projection",
        pointer: "/inflight_actions",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "scheduled_tasks",
        source: "projection",
        pointer: "/scheduled_tasks",
        optional_default: None,
    },
];

const RESOURCES_REFERENCE_SPECS: &[TypedReferenceSpec] = &[
    TypedReferenceSpec {
        field: "physical_items",
        source: "projection",
        pointer: "/physical_state/items",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "resource_manifest",
        source: "projection",
        pointer: "/resource_manifest",
        optional_default: None,
    },
];

const RECOVERY_REFERENCE_SPECS: &[TypedReferenceSpec] = &[
    TypedReferenceSpec {
        field: "accepted_command_results",
        source: "projection",
        pointer: "/accepted_command_results",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "attempts",
        source: "control",
        pointer: "/attempts",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "head_seq",
        source: "control",
        pointer: "/head_seq",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "outbox_obligations",
        source: "projection",
        pointer: "/outbox_obligations",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "rng_state",
        source: "projection",
        pointer: "/rng_state",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "run_epoch",
        source: "control",
        pointer: "/run_epoch",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "run_state",
        source: "control",
        pointer: "/run_state",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "sim_time_ms",
        source: "control",
        pointer: "/sim_time_ms",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "writer_generation",
        source: "control",
        pointer: "/writer_generation",
        optional_default: None,
    },
    TypedReferenceSpec {
        field: "writer_state",
        source: "control",
        pointer: "/writer_state",
        optional_default: None,
    },
];

fn typed_reference_specs(role: &str) -> &'static [TypedReferenceSpec] {
    match role {
        "minds" => MINDS_REFERENCE_SPECS,
        "mind_jobs" => MIND_JOBS_REFERENCE_SPECS,
        "observations" => OBSERVATIONS_REFERENCE_SPECS,
        "scheduler" => SCHEDULER_REFERENCE_SPECS,
        "resources" => RESOURCES_REFERENCE_SPECS,
        "recovery" => RECOVERY_REFERENCE_SPECS,
        _ => &[],
    }
}

fn typed_reference_object(value: &Value) -> Result<&Map<String, Value>, BundleImportError> {
    as_object(value).map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))
}

fn typed_reference_string<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a str, BundleImportError> {
    required_string(object, key).map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))
}

fn require_typed_reference_keys(
    object: &Map<String, Value>,
    expected: &[&str],
) -> Result<(), BundleImportError> {
    require_exact_keys(object, expected)
        .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))
}

fn validate_typed_references(
    sections: &BTreeMap<String, Value>,
    object_bytes: &BTreeMap<String, Vec<u8>>,
) -> Result<(), BundleImportError> {
    let identity = sections
        .get("identity")
        .ok_or_else(|| BundleImportError::new("UNKNOWN_CRITICAL_SECTION"))?;
    let identity_projection_ref = object_ref(identity, "projection_object")?;
    let recovery = sections
        .get("recovery")
        .ok_or_else(|| BundleImportError::new("UNKNOWN_CRITICAL_SECTION"))?;
    let recovery_control_ref = object_ref(recovery, "control_object")?;

    for role in [
        "minds",
        "mind_jobs",
        "observations",
        "scheduler",
        "resources",
        "recovery",
    ] {
        let section = sections
            .get(role)
            .ok_or_else(|| BundleImportError::new("UNKNOWN_CRITICAL_SECTION"))?;
        let section_object = as_object(section)?;
        let projection_ref = object_ref(section, "projection_object")?;
        if projection_ref != identity_projection_ref {
            return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
        }
        let control_ref = section_object.get("control_object").and_then(Value::as_str);
        if matches!(role, "mind_jobs" | "scheduler" | "recovery")
            && control_ref != Some(recovery_control_ref)
        {
            return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
        }
        let projection = object_value(projection_ref, object_bytes)?;
        let control = control_ref
            .map(|reference| object_value(reference, object_bytes))
            .transpose()?;
        let references = section_object
            .get("references")
            .and_then(Value::as_array)
            .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
        let specs = typed_reference_specs(role);
        if references.len() != specs.len() {
            return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
        }
        for (reference, spec) in references.iter().zip(specs) {
            let reference = typed_reference_object(reference)?;
            let source = typed_reference_string(reference, "source")?;
            if source != spec.source {
                return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
            }
            let expected_object = match spec.source {
                "projection" => projection_ref,
                "control" => {
                    control_ref.ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?
                }
                _ => return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED")),
            };
            if typed_reference_string(reference, "field")? != spec.field
                || typed_reference_string(reference, "object")? != expected_object
            {
                return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
            }
            let source_value = if spec.source == "projection" {
                &projection
            } else {
                control
                    .as_ref()
                    .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?
            };
            let present = json_pointer_get(source_value, spec.pointer)?.is_some();
            let pointer = reference
                .get("pointer")
                .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
            if present {
                require_typed_reference_keys(
                    reference,
                    &["field", "object", "pointer", "presence", "source"],
                )?;
                if typed_reference_string(reference, "presence")? != "PRESENT"
                    || pointer.as_str() != Some(spec.pointer)
                {
                    return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
                }
            } else {
                let Some(default_semantics) = spec.optional_default else {
                    return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
                };
                require_typed_reference_keys(
                    reference,
                    &[
                        "default_semantics",
                        "field",
                        "object",
                        "pointer",
                        "presence",
                        "source",
                    ],
                )?;
                if typed_reference_string(reference, "presence")? != "ABSENT_OPTIONAL"
                    || !pointer.is_null()
                    || typed_reference_string(reference, "default_semantics")? != default_semantics
                {
                    return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
                }
            }
        }
    }
    Ok(())
}

fn object_value<'a>(
    reference: &str,
    object_bytes: &'a BTreeMap<String, Vec<u8>>,
) -> Result<Value, BundleImportError> {
    let hex = reference
        .strip_prefix("sha256:")
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    let bytes = object_bytes
        .get(hex)
        .ok_or_else(|| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
    parse_strict(bytes)
}

fn json_pointer_get<'a>(
    root: &'a Value,
    pointer: &str,
) -> Result<Option<&'a Value>, BundleImportError> {
    if pointer.is_empty() {
        return Ok(Some(root));
    }
    if !pointer.starts_with('/') {
        return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED"));
    }
    let mut current = root;
    for raw_token in pointer[1..].split('/') {
        let mut token = String::new();
        let mut chars = raw_token.chars();
        while let Some(character) = chars.next() {
            if character != '~' {
                token.push(character);
                continue;
            }
            match chars.next() {
                Some('0') => token.push('~'),
                Some('1') => token.push('/'),
                _ => return Err(BundleImportError::new("REFERENCE_CLOSURE_FAILED")),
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
                    .map_err(|_| BundleImportError::new("REFERENCE_CLOSURE_FAILED"))?;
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

fn map_wire_error(code: &str) -> BundleImportError {
    match code {
        "DUPLICATE_KEY" => BundleImportError::new("DUPLICATE_KEY"),
        "INVALID_JSON" => BundleImportError::new("INVALID_JSON"),
        "FLOAT_JSON" => BundleImportError::new("INVALID_JSON"),
        "NONINTEGER_JSON" => BundleImportError::new("INVALID_JSON"),
        "LIMIT_REACHED" => BundleImportError::new("INPUT_UNAVAILABLE"),
        _ => BundleImportError::new("INVALID_JSON"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resource_manifest_missing_row_is_rejected_for_two_resource_projection() {
        let mut projection = crate::genesis::state(0);
        projection.resource_manifest.insert(
            "r2-remediation".into(),
            crate::domain::ResourceManifestEntry {
                resource_id: "r2-remediation".into(),
                kind: "remediation-fixture".into(),
                path_scope: "test-only".into(),
                license_status: "Original test fixture".into(),
            },
        );
        let first_key = projection
            .resource_manifest
            .keys()
            .next()
            .expect("first resource")
            .clone();
        let first = projection
            .resource_manifest
            .get(&first_key)
            .expect("first resource entry");
        let resources = json!({
            "data_portability": "NOT_FULL_PORTABLE",
            "projection_object": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            "references": [],
            "resource_closure_status": "UNRESOLVED",
            "resource_manifest": [{
                "key": first_key,
                "kind": first.kind,
                "license_status": first.license_status,
                "path_scope": first.path_scope,
                "resource_id": first.resource_id
            }],
            "section": "08_resources"
        });
        let mut sections = BTreeMap::new();
        sections.insert("resources".into(), resources);
        let bundle = VerifiedBundle {
            root_digest: String::new(),
            manifest_core: Value::Null,
            sections,
            object_bytes: BTreeMap::new(),
            files: BTreeMap::new(),
        };
        let error = validate_resource_section(&bundle, &projection).expect_err("missing row");
        assert_eq!(error.code(), "REFERENCE_CLOSURE_FAILED");
    }

    #[test]
    fn scheduler_actor_fairness_reference_accepts_absent_empty_map() {
        fn insert_pointer(root: &mut Value, pointer: &str) {
            let tokens = pointer
                .strip_prefix('/')
                .expect("pointer")
                .split('/')
                .collect::<Vec<_>>();
            let mut object = root.as_object_mut().expect("object root");
            for (index, token) in tokens.iter().enumerate() {
                if index + 1 == tokens.len() {
                    object.insert((*token).to_owned(), json!({}));
                } else {
                    object = object
                        .entry((*token).to_owned())
                        .or_insert_with(|| json!({}))
                        .as_object_mut()
                        .expect("object path");
                }
            }
        }

        let projection_hex = "a".repeat(64);
        let control_hex = "b".repeat(64);
        let projection_ref = format!("sha256:{projection_hex}");
        let control_ref = format!("sha256:{control_hex}");
        let roles = [
            "minds",
            "mind_jobs",
            "observations",
            "scheduler",
            "resources",
            "recovery",
        ];
        let mut projection = json!({});
        let mut control = json!({});
        for role in roles {
            for spec in typed_reference_specs(role) {
                if spec.field == "a3_actor_fairness" {
                    continue;
                }
                let target = if spec.source == "projection" {
                    &mut projection
                } else {
                    &mut control
                };
                insert_pointer(target, spec.pointer);
            }
        }

        let references_for = |role: &str| {
            typed_reference_specs(role)
                .iter()
                .map(|spec| {
                    let source = if spec.source == "projection" {
                        &projection
                    } else {
                        &control
                    };
                    let present = json_pointer_get(source, spec.pointer)
                        .expect("typed reference pointer")
                        .is_some();
                    let mut reference = Map::new();
                    reference.insert("field".into(), json!(spec.field));
                    reference.insert(
                        "object".into(),
                        json!(if spec.source == "projection" {
                            &projection_ref
                        } else {
                            &control_ref
                        }),
                    );
                    reference.insert("source".into(), json!(spec.source));
                    if present {
                        reference.insert("pointer".into(), json!(spec.pointer));
                        reference.insert("presence".into(), json!("PRESENT"));
                    } else {
                        reference.insert(
                            "default_semantics".into(),
                            json!(spec.optional_default.expect("optional field")),
                        );
                        reference.insert("pointer".into(), Value::Null);
                        reference.insert("presence".into(), json!("ABSENT_OPTIONAL"));
                    }
                    Value::Object(reference)
                })
                .collect::<Vec<_>>()
        };

        let mut sections = BTreeMap::new();
        sections.insert(
            "identity".into(),
            json!({"projection_object": projection_ref}),
        );
        for role in roles {
            let mut section = Map::new();
            section.insert("projection_object".into(), json!(projection_ref));
            if matches!(role, "mind_jobs" | "scheduler" | "recovery") {
                section.insert("control_object".into(), json!(control_ref));
            }
            section.insert("references".into(), Value::Array(references_for(role)));
            sections.insert(role.into(), Value::Object(section));
        }

        let mut object_bytes = BTreeMap::new();
        object_bytes.insert(
            projection_hex,
            crate::canonical_json(&projection).expect("projection bytes"),
        );
        object_bytes.insert(
            control_hex,
            crate::canonical_json(&control).expect("control bytes"),
        );
        validate_typed_references(&sections, &object_bytes)
            .expect("optional actor fairness reference");
    }
}

#[cfg(all(test, unix))]
#[path = "bundle_import_unix_tests.rs"]
mod unix_reserved_lock_regressions;
