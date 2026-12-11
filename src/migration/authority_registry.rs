use crate::{Error, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

pub const AUTHORITY_REGISTRY_VERSION: &str = "r1.authority-registry/0.1";
pub(crate) const AUTHORITY_BUSY_TIMEOUT_MS: u64 = 5_000;

const REGISTRY_JOURNAL_MODE: &str = "DELETE";
const REGISTRY_SYNCHRONOUS: &str = "FULL";

/// Check the authority registry file family without querying the pager.
///
/// Registry WAL mode is not part of the contract: the authority database is
/// the serialized fence, so a WAL header or any existing `-wal`/`-shm` sidecar
/// makes the authority state uncertain. A regular rollback journal remains
/// allowed because SQLite may need it to recover a transaction left by a
/// crashed writer.
pub(crate) fn preflight_existing_authority_registry(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            Error::new("AUTHORITY_MISSING")
        } else {
            Error::new("CORRUPT_STATE")
        }
    })?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() || !file_type.is_file() {
        return Err(Error::new("CORRUPT_STATE"));
    }

    let header =
        crate::foundation::sqlite_file::header(path).ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err(Error::new("CORRUPT_STATE"));
    }
    if header[18] == 2 && header[19] == 2 {
        return Err(Error::new("CORRUPT_STATE"));
    }

    for suffix in ["-wal", "-shm"] {
        let sibling = path.with_file_name(format!(
            "{}{}",
            path.file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
            suffix
        ));
        match fs::symlink_metadata(&sibling) {
            Ok(_) => return Err(Error::new("CORRUPT_STATE")),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(Error::new("CORRUPT_STATE")),
        }
    }

    let journal = path.with_file_name(format!(
        "{}-journal",
        path.file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
    ));
    match fs::symlink_metadata(journal) {
        Ok(metadata) => {
            let file_type = metadata.file_type();
            if file_type.is_symlink() || !file_type.is_file() {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(Error::new("CORRUPT_STATE")),
    }
    Ok(())
}

const REGISTRY_SCHEMA_SQL: &str = r#"
CREATE TABLE registry_meta (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    version TEXT NOT NULL,
    key_digest TEXT NOT NULL,
    key_json TEXT NOT NULL
);
CREATE TABLE writer_control (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    json TEXT NOT NULL,
    source_state TEXT NOT NULL,
    destination_state TEXT NOT NULL,
    writer_generation TEXT NOT NULL,
    revision TEXT NOT NULL
);
CREATE TABLE transfer_operations (
    operation_id TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    phase TEXT NOT NULL,
    writer_generation TEXT NOT NULL,
    revision TEXT NOT NULL,
    details_json TEXT NOT NULL,
    request_json TEXT NOT NULL,
    receipt_json TEXT,
    PRIMARY KEY (operation_id, phase)
);
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityKey {
    device_instance_id: String,
    world_id: String,
    branch_id: String,
}

impl AuthorityKey {
    pub fn new(
        device_instance_id: impl Into<String>,
        world_id: impl Into<String>,
        branch_id: impl Into<String>,
    ) -> Result<Self> {
        let key = Self {
            device_instance_id: device_instance_id.into(),
            world_id: world_id.into(),
            branch_id: branch_id.into(),
        };
        key.validate()?;
        Ok(key)
    }

    pub fn device_instance_id(&self) -> &str {
        &self.device_instance_id
    }

    pub fn world_id(&self) -> &str {
        &self.world_id
    }

    pub fn branch_id(&self) -> &str {
        &self.branch_id
    }

    pub fn key_digest(&self) -> String {
        hex_digest(&self.canonical_bytes())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>> {
        crate::canonical_json(&json!({
            "branch_id": self.branch_id,
            "device_instance_id": self.device_instance_id,
            "world_id": self.world_id,
        }))
    }

    pub(crate) fn canonical_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for value in [
            self.device_instance_id.as_bytes(),
            self.world_id.as_bytes(),
            self.branch_id.as_bytes(),
        ] {
            bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
            bytes.extend_from_slice(value);
        }
        bytes
    }

    pub(crate) fn sort_key(&self) -> (&str, &str, &str) {
        (self.device_instance_id(), self.world_id(), self.branch_id())
    }

    fn validate(&self) -> Result<()> {
        for value in [
            self.device_instance_id.as_str(),
            self.world_id.as_str(),
            self.branch_id.as_str(),
        ] {
            if !valid_identifier(value) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LocalWriterState {
    Inactive,
    Active,
    Sealing,
    Sealed,
    Released,
    TransferUncertain,
}

pub use LocalWriterState as AuthorityState;

impl LocalWriterState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Inactive => "INACTIVE",
            Self::Active => "ACTIVE",
            Self::Sealing => "SEALING",
            Self::Sealed => "SEALED",
            Self::Released => "RELEASED",
            Self::TransferUncertain => "TRANSFER_UNCERTAIN",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "INACTIVE" => Ok(Self::Inactive),
            "ACTIVE" => Ok(Self::Active),
            "SEALING" => Ok(Self::Sealing),
            "SEALED" => Ok(Self::Sealed),
            "RELEASED" => Ok(Self::Released),
            "TRANSFER_UNCERTAIN" => Ok(Self::TransferUncertain),
            _ => Err(Error::new("CORRUPT_STATE")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DestinationState {
    Empty,
    Offered,
    Staged,
    ActivePaused,
}

impl DestinationState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "EMPTY",
            Self::Offered => "OFFERED",
            Self::Staged => "STAGED",
            Self::ActivePaused => "ACTIVE_PAUSED",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "EMPTY" => Ok(Self::Empty),
            "OFFERED" => Ok(Self::Offered),
            "STAGED" => Ok(Self::Staged),
            "ACTIVE_PAUSED" => Ok(Self::ActivePaused),
            _ => Err(Error::new("CORRUPT_STATE")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransferPhase {
    SourceSealing,
    SourceSealed,
    SourceReleased,
    DestinationOffered,
    DestinationStaged,
    ActivationPending,
    DestinationActivePaused,
    TransferUncertain,
}

impl TransferPhase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::SourceSealing => "SOURCE_SEALING",
            Self::SourceSealed => "SOURCE_SEALED",
            Self::SourceReleased => "SOURCE_RELEASED",
            Self::DestinationOffered => "DESTINATION_OFFERED",
            Self::DestinationStaged => "DESTINATION_STAGED",
            Self::ActivationPending => "ACTIVATION_PENDING",
            Self::DestinationActivePaused => "DESTINATION_ACTIVE_PAUSED",
            Self::TransferUncertain => "TRANSFER_UNCERTAIN",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "SOURCE_SEALING" => Ok(Self::SourceSealing),
            "SOURCE_SEALED" => Ok(Self::SourceSealed),
            "SOURCE_RELEASED" => Ok(Self::SourceReleased),
            "DESTINATION_OFFERED" => Ok(Self::DestinationOffered),
            "DESTINATION_STAGED" => Ok(Self::DestinationStaged),
            "ACTIVATION_PENDING" => Ok(Self::ActivationPending),
            "DESTINATION_ACTIVE_PAUSED" => Ok(Self::DestinationActivePaused),
            "TRANSFER_UNCERTAIN" => Ok(Self::TransferUncertain),
            _ => Err(Error::new("CORRUPT_STATE")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FencePurpose {
    OrdinaryCommit,
    SealPause,
    Activation,
    Recovery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorityBootstrap {
    pub writer_generation: u64,
    pub state: AuthorityState,
}

impl Default for AuthorityBootstrap {
    fn default() -> Self {
        Self {
            writer_generation: 1,
            state: AuthorityState::Active,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationBootstrap {
    pub writer_generation: u64,
}

impl Default for DestinationBootstrap {
    fn default() -> Self {
        Self {
            writer_generation: 1,
        }
    }
}

impl DestinationBootstrap {
    pub fn new(writer_generation: u64) -> Result<Self> {
        if writer_generation == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(Self { writer_generation })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferBinding {
    pub transfer_id: String,
    pub source_instance_id: String,
    pub destination_instance_id: String,
    pub branch_id: String,
    pub offer_nonce: String,
    pub source_generation: u64,
    pub target_generation: u64,
    pub sealed_head: Option<u64>,
    pub semantic_state_hash: Option<String>,
    pub history_hash: Option<String>,
    pub bundle_digest: Option<String>,
}

impl TransferBinding {
    pub fn new(
        transfer_id: impl Into<String>,
        source_instance_id: impl Into<String>,
        destination_instance_id: impl Into<String>,
        branch_id: impl Into<String>,
        offer_nonce: impl Into<String>,
        source_generation: u64,
        target_generation: u64,
    ) -> Result<Self> {
        let binding = Self {
            transfer_id: transfer_id.into(),
            source_instance_id: source_instance_id.into(),
            destination_instance_id: destination_instance_id.into(),
            branch_id: branch_id.into(),
            offer_nonce: offer_nonce.into(),
            source_generation,
            target_generation,
            sealed_head: None,
            semantic_state_hash: None,
            history_hash: None,
            bundle_digest: None,
        };
        binding.validate_basic()?;
        Ok(binding)
    }

    pub fn with_sealed_evidence(
        mut self,
        sealed_head: u64,
        semantic_state_hash: impl Into<String>,
        history_hash: impl Into<String>,
        bundle_digest: impl Into<String>,
    ) -> Result<Self> {
        self.sealed_head = Some(sealed_head);
        self.semantic_state_hash = Some(semantic_state_hash.into());
        self.history_hash = Some(history_hash.into());
        self.bundle_digest = Some(bundle_digest.into());
        self.validate_basic()?;
        Ok(self)
    }

    pub fn with_digest_evidence(
        mut self,
        semantic_state_hash: impl Into<String>,
        history_hash: impl Into<String>,
        bundle_digest: impl Into<String>,
    ) -> Result<Self> {
        self.semantic_state_hash = Some(semantic_state_hash.into());
        self.history_hash = Some(history_hash.into());
        self.bundle_digest = Some(bundle_digest.into());
        self.validate_basic()?;
        Ok(self)
    }

    fn validate_basic(&self) -> Result<()> {
        for value in [
            self.transfer_id.as_str(),
            self.source_instance_id.as_str(),
            self.destination_instance_id.as_str(),
            self.branch_id.as_str(),
            self.offer_nonce.as_str(),
        ] {
            if !valid_identifier(value) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        if self.source_generation == 0 || self.target_generation == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.source_instance_id == self.destination_instance_id {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        match (
            &self.semantic_state_hash,
            &self.history_hash,
            &self.bundle_digest,
        ) {
            (None, None, None) => {}
            (Some(semantic), Some(history), Some(bundle)) => {
                for digest in [semantic, history, bundle] {
                    validate_sha256_digest(digest)?;
                }
            }
            _ => return Err(Error::new("INVALID_SCHEMA")),
        }
        Ok(())
    }

    fn validate_for_key(&self, key: &AuthorityKey) -> Result<()> {
        self.validate_basic()?;
        if self.branch_id != key.branch_id
            || (self.source_instance_id != key.device_instance_id
                && self.destination_instance_id != key.device_instance_id)
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn validate_for_source(&self, key: &AuthorityKey, generation: u64) -> Result<()> {
        self.validate_basic()?;
        if self.branch_id != key.branch_id
            || self.source_instance_id != key.device_instance_id
            || self.source_generation != generation
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn validate_for_destination(&self, key: &AuthorityKey, generation: u64) -> Result<()> {
        self.validate_basic()?;
        if self.branch_id != key.branch_id
            || self.destination_instance_id != key.device_instance_id
            || self.target_generation != generation
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    pub(crate) fn validate_for_fence_key(&self, key: &AuthorityKey) -> Result<()> {
        self.validate_for_key(key)
    }

    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        self.transfer_id == other.transfer_id
            && self.source_instance_id == other.source_instance_id
            && self.destination_instance_id == other.destination_instance_id
            && self.branch_id == other.branch_id
            && self.offer_nonce == other.offer_nonce
            && self.source_generation == other.source_generation
            && self.target_generation == other.target_generation
    }

    fn merge(&self, incoming: &Self) -> Result<Self> {
        if !self.same_identity(incoming) {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        let mut merged = self.clone();
        merge_optional(&mut merged.sealed_head, &incoming.sealed_head)?;
        merge_optional(
            &mut merged.semantic_state_hash,
            &incoming.semantic_state_hash,
        )?;
        merge_optional(&mut merged.history_hash, &incoming.history_hash)?;
        merge_optional(&mut merged.bundle_digest, &incoming.bundle_digest)?;
        merged.validate_basic()?;
        Ok(merged)
    }

    fn with_receipt_evidence(&self, receipt: &ActivationReceipt) -> Result<Self> {
        self.clone().with_sealed_evidence(
            receipt.sealed_head,
            receipt.semantic_state_hash.clone(),
            receipt.history_hash.clone(),
            receipt.bundle_digest.clone(),
        )
    }

    fn has_complete_sealed_evidence(&self) -> bool {
        self.sealed_head.is_some()
            && self.semantic_state_hash.is_some()
            && self.history_hash.is_some()
            && self.bundle_digest.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProbeStatus {
    Paused,
    Imported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePauseProbe {
    transfer_id: String,
    target_instance_id: String,
    pause_probe_operation_id: String,
    run_epoch: u64,
    sealed_head: u64,
    semantic_state_hash: String,
    history_hash: String,
    bundle_digest: String,
}

impl SourcePauseProbe {
    fn from_row(
        transfer_id: String,
        target_instance_id: String,
        status: String,
        pause_probe_operation_id: String,
        run_epoch: String,
        sealed_head: String,
        semantic_state_hash: String,
        history_hash: String,
        bundle_digest: String,
    ) -> Result<Self> {
        if status != "PAUSED" {
            return Err(Error::new("REGISTRY_STATE"));
        }
        let probe = Self {
            transfer_id,
            target_instance_id,
            pause_probe_operation_id,
            run_epoch: run_epoch
                .parse()
                .map_err(|_| Error::new("INVALID_SCHEMA"))?,
            sealed_head: sealed_head
                .parse()
                .map_err(|_| Error::new("INVALID_SCHEMA"))?,
            semantic_state_hash,
            history_hash,
            bundle_digest,
        };
        probe.validate_basic()?;
        Ok(probe)
    }

    fn validate_basic(&self) -> Result<()> {
        for value in [
            self.transfer_id.as_str(),
            self.target_instance_id.as_str(),
            self.pause_probe_operation_id.as_str(),
        ] {
            if !valid_identifier(value) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        if self.run_epoch == 0 || self.sealed_head == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        for digest in [
            &self.semantic_state_hash,
            &self.history_hash,
            &self.bundle_digest,
        ] {
            validate_sha256_digest(digest)?;
        }
        Ok(())
    }

    pub fn read_paused(
        connection: &Connection,
        expected_transfer_id: &str,
        expected_target_instance_id: &str,
        expected_probe_operation_id: &str,
    ) -> Result<Self> {
        let row: Option<(
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        )> = connection
            .query_row(
                "SELECT transfer_id,target_instance_id,status,operation_id,run_epoch,head_seq,\
                        semantic_state_hash,history_hash,bundle_digest \
                 FROM probe_control WHERE id=0",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| Error::new("REGISTRY_STATE"))?;
        let Some((
            transfer_id,
            target_instance_id,
            status,
            operation_id,
            run_epoch,
            sealed_head,
            semantic_state_hash,
            history_hash,
            bundle_digest,
        )) = row
        else {
            return Err(Error::new("REGISTRY_STATE"));
        };
        if transfer_id != expected_transfer_id
            || target_instance_id != expected_target_instance_id
            || operation_id != expected_probe_operation_id
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Self::from_row(
            transfer_id,
            target_instance_id,
            status,
            operation_id,
            run_epoch,
            sealed_head,
            semantic_state_hash,
            history_hash,
            bundle_digest,
        )
    }

    pub fn read_paused_from_path(
        path: impl AsRef<Path>,
        expected_transfer_id: &str,
        expected_target_instance_id: &str,
        expected_probe_operation_id: &str,
    ) -> Result<Self> {
        let connection =
            Connection::open_with_flags(path.as_ref(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| Error::new("REGISTRY_STATE"))?;
        Self::read_paused(
            &connection,
            expected_transfer_id,
            expected_target_instance_id,
            expected_probe_operation_id,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationOffer {
    pub transfer_id: String,
    pub source_instance_id: String,
    pub destination_instance_id: String,
    pub offer_nonce: String,
    pub branch_id: String,
    pub target_generation: u64,
    pub protocol_version: String,
}

impl DestinationOffer {
    pub fn new(
        transfer_id: impl Into<String>,
        source_instance_id: impl Into<String>,
        destination_instance_id: impl Into<String>,
        offer_nonce: impl Into<String>,
        branch_id: impl Into<String>,
        target_generation: u64,
        protocol_version: impl Into<String>,
    ) -> Result<Self> {
        let offer = Self {
            transfer_id: transfer_id.into(),
            source_instance_id: source_instance_id.into(),
            destination_instance_id: destination_instance_id.into(),
            offer_nonce: offer_nonce.into(),
            branch_id: branch_id.into(),
            target_generation,
            protocol_version: protocol_version.into(),
        };
        offer.validate_basic()?;
        Ok(offer)
    }

    fn validate_basic(&self) -> Result<()> {
        for value in [
            self.transfer_id.as_str(),
            self.source_instance_id.as_str(),
            self.destination_instance_id.as_str(),
            self.offer_nonce.as_str(),
            self.branch_id.as_str(),
        ] {
            if !valid_identifier(value) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        if self.source_instance_id == self.destination_instance_id || self.target_generation == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.protocol_version != AUTHORITY_REGISTRY_VERSION {
            return Err(Error::new("UNSUPPORTED_VERSION"));
        }
        Ok(())
    }

    fn validate_for_destination(&self, key: &AuthorityKey, generation: u64) -> Result<()> {
        self.validate_basic()?;
        if self.destination_instance_id != key.device_instance_id
            || self.branch_id != key.branch_id
            || self.target_generation != generation
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn validate_for_source(&self, key: &AuthorityKey, binding: &TransferBinding) -> Result<()> {
        self.validate_basic()?;
        if self.source_instance_id != key.device_instance_id
            || self.transfer_id != binding.transfer_id
            || self.source_instance_id != binding.source_instance_id
            || self.destination_instance_id != binding.destination_instance_id
            || self.branch_id != binding.branch_id
            || self.offer_nonce != binding.offer_nonce
            || self.target_generation != binding.target_generation
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn matches_binding(&self, binding: &TransferBinding) -> bool {
        self.transfer_id == binding.transfer_id
            && self.source_instance_id == binding.source_instance_id
            && self.destination_instance_id == binding.destination_instance_id
            && self.branch_id == binding.branch_id
            && self.offer_nonce == binding.offer_nonce
            && self.target_generation == binding.target_generation
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSealReceipt {
    pub transfer_id: String,
    pub source_sealing_operation_id: String,
    pub source_instance_id: String,
    pub destination_instance_id: String,
    pub branch_id: String,
    pub offer_nonce: String,
    pub source_generation: u64,
    pub target_generation: u64,
    pub pause_probe_operation_id: String,
    pub run_epoch: u64,
    pub sealed_head: u64,
    pub semantic_state_hash: String,
    pub history_hash: String,
    pub bundle_digest: String,
    pub status: ProbeStatus,
}

impl SourceSealReceipt {
    pub fn from_pause_probe(
        probe: &SourcePauseProbe,
        binding: &TransferBinding,
        source_sealing_operation_id: impl Into<String>,
    ) -> Result<Self> {
        probe.validate_basic()?;
        if probe.transfer_id != binding.transfer_id
            || probe.target_instance_id != binding.destination_instance_id
            || binding
                .sealed_head
                .is_some_and(|sealed_head| sealed_head != probe.sealed_head)
            || binding
                .semantic_state_hash
                .as_deref()
                .is_some_and(|digest| digest != probe.semantic_state_hash)
            || binding
                .history_hash
                .as_deref()
                .is_some_and(|digest| digest != probe.history_hash)
            || binding
                .bundle_digest
                .as_deref()
                .is_some_and(|digest| digest != probe.bundle_digest)
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Self::new(
            binding.transfer_id.clone(),
            source_sealing_operation_id,
            binding.source_instance_id.clone(),
            binding.destination_instance_id.clone(),
            binding.branch_id.clone(),
            binding.offer_nonce.clone(),
            binding.source_generation,
            binding.target_generation,
            probe.pause_probe_operation_id.clone(),
            probe.run_epoch,
            probe.sealed_head,
            probe.semantic_state_hash.clone(),
            probe.history_hash.clone(),
            probe.bundle_digest.clone(),
            ProbeStatus::Paused,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        transfer_id: impl Into<String>,
        source_sealing_operation_id: impl Into<String>,
        source_instance_id: impl Into<String>,
        destination_instance_id: impl Into<String>,
        branch_id: impl Into<String>,
        offer_nonce: impl Into<String>,
        source_generation: u64,
        target_generation: u64,
        pause_probe_operation_id: impl Into<String>,
        run_epoch: u64,
        sealed_head: u64,
        semantic_state_hash: impl Into<String>,
        history_hash: impl Into<String>,
        bundle_digest: impl Into<String>,
        status: ProbeStatus,
    ) -> Result<Self> {
        let receipt = Self {
            transfer_id: transfer_id.into(),
            source_sealing_operation_id: source_sealing_operation_id.into(),
            source_instance_id: source_instance_id.into(),
            destination_instance_id: destination_instance_id.into(),
            branch_id: branch_id.into(),
            offer_nonce: offer_nonce.into(),
            source_generation,
            target_generation,
            pause_probe_operation_id: pause_probe_operation_id.into(),
            run_epoch,
            sealed_head,
            semantic_state_hash: semantic_state_hash.into(),
            history_hash: history_hash.into(),
            bundle_digest: bundle_digest.into(),
            status,
        };
        receipt.validate_basic()?;
        Ok(receipt)
    }

    fn validate_basic(&self) -> Result<()> {
        for value in [
            self.transfer_id.as_str(),
            self.source_sealing_operation_id.as_str(),
            self.source_instance_id.as_str(),
            self.destination_instance_id.as_str(),
            self.branch_id.as_str(),
            self.offer_nonce.as_str(),
            self.pause_probe_operation_id.as_str(),
        ] {
            if !valid_identifier(value) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        if self.source_instance_id == self.destination_instance_id
            || self.source_generation == 0
            || self.target_generation == 0
            || self.run_epoch == 0
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.status != ProbeStatus::Paused {
            return Err(Error::new("REGISTRY_STATE"));
        }
        for digest in [
            &self.semantic_state_hash,
            &self.history_hash,
            &self.bundle_digest,
        ] {
            validate_sha256_digest(digest)?;
        }
        Ok(())
    }

    fn validate_for(
        &self,
        key: &AuthorityKey,
        sealing_operation_id: &str,
        binding: &TransferBinding,
    ) -> Result<()> {
        self.validate_basic()?;
        if self.source_sealing_operation_id != sealing_operation_id
            || self.source_instance_id != key.device_instance_id
            || self.transfer_id != binding.transfer_id
            || self.source_instance_id != binding.source_instance_id
            || self.destination_instance_id != binding.destination_instance_id
            || self.branch_id != binding.branch_id
            || self.offer_nonce != binding.offer_nonce
            || self.source_generation != binding.source_generation
            || self.target_generation != binding.target_generation
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn binding(&self) -> Result<TransferBinding> {
        TransferBinding::new(
            self.transfer_id.clone(),
            self.source_instance_id.clone(),
            self.destination_instance_id.clone(),
            self.branch_id.clone(),
            self.offer_nonce.clone(),
            self.source_generation,
            self.target_generation,
        )?
        .with_sealed_evidence(
            self.sealed_head,
            self.semantic_state_hash.clone(),
            self.history_hash.clone(),
            self.bundle_digest.clone(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferGrant {
    pub binding: TransferBinding,
    pub offer: DestinationOffer,
    pub source_seal_operation_id: String,
    pub source_seal_receipt: SourceSealReceipt,
    pub phase: TransferPhase,
}

impl TransferGrant {
    pub fn from_source_seal(
        binding: TransferBinding,
        offer: DestinationOffer,
        source_seal_receipt: SourceSealReceipt,
    ) -> Result<Self> {
        source_seal_receipt.validate_basic()?;
        let evidence_binding = source_seal_receipt.binding()?;
        if !binding.same_identity(&evidence_binding)
            || !offer.matches_binding(&binding)
            || !binding.has_complete_sealed_evidence()
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(Self {
            binding,
            offer,
            source_seal_operation_id: source_seal_receipt.source_sealing_operation_id.clone(),
            source_seal_receipt,
            phase: TransferPhase::SourceSealed,
        })
    }

    fn validate_for_destination(&self, key: &AuthorityKey, generation: u64) -> Result<()> {
        if self.phase != TransferPhase::SourceSealed {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        self.binding.validate_for_destination(key, generation)?;
        self.offer.validate_basic()?;
        if !self.offer.matches_binding(&self.binding)
            || self.source_seal_operation_id != self.source_seal_receipt.source_sealing_operation_id
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        self.source_seal_receipt.validate_basic()?;
        if self.source_seal_receipt.binding()? != self.binding
            || !self.binding.has_complete_sealed_evidence()
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeImportRecord {
    pub transfer_id: String,
    pub activation_operation_id: String,
    pub target_instance_id: String,
    pub status: ProbeStatus,
    pub imported_probe_operation_id: String,
    pub semantic_state_hash: String,
    pub history_hash: String,
    pub bundle_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeImportReadback {
    record: ProbeImportRecord,
}

impl ProbeImportReadback {
    pub fn record(&self) -> &ProbeImportRecord {
        &self.record
    }
}

impl ProbeImportRecord {
    pub fn new(
        transfer_id: impl Into<String>,
        activation_operation_id: impl Into<String>,
        target_instance_id: impl Into<String>,
        status: ProbeStatus,
        imported_probe_operation_id: impl Into<String>,
        semantic_state_hash: impl Into<String>,
        history_hash: impl Into<String>,
        bundle_digest: impl Into<String>,
    ) -> Result<Self> {
        let record = Self {
            transfer_id: transfer_id.into(),
            activation_operation_id: activation_operation_id.into(),
            target_instance_id: target_instance_id.into(),
            status,
            imported_probe_operation_id: imported_probe_operation_id.into(),
            semantic_state_hash: semantic_state_hash.into(),
            history_hash: history_hash.into(),
            bundle_digest: bundle_digest.into(),
        };
        record.validate_basic()?;
        Ok(record)
    }

    fn validate_basic(&self) -> Result<()> {
        for value in [
            self.transfer_id.as_str(),
            self.activation_operation_id.as_str(),
            self.target_instance_id.as_str(),
            self.imported_probe_operation_id.as_str(),
        ] {
            if !valid_identifier(value) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        for digest in [
            &self.semantic_state_hash,
            &self.history_hash,
            &self.bundle_digest,
        ] {
            validate_sha256_digest(digest)?;
        }
        Ok(())
    }

    pub fn read_imported(
        connection: &Connection,
        transfer_id: &str,
        activation_operation_id: &str,
    ) -> Result<ProbeImportReadback> {
        let row: Option<(
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        )> = connection
            .query_row(
                "SELECT transfer_id,activation_operation_id,target_instance_id,status,\
                        imported_probe_operation_id,semantic_state_hash,history_hash,bundle_digest \
                 FROM probe_control WHERE id=0",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| Error::new("REGISTRY_STATE"))?;
        let Some((transfer, activation, target, status, imported, semantic, history, bundle)) = row
        else {
            return Err(Error::new("REGISTRY_STATE"));
        };
        let status = match status.as_str() {
            "IMPORTED" => ProbeStatus::Imported,
            "PAUSED" => ProbeStatus::Paused,
            _ => return Err(Error::new("REGISTRY_STATE")),
        };
        let record = Self::new(
            transfer, activation, target, status, imported, semantic, history, bundle,
        )?;
        if record.status != ProbeStatus::Imported
            || record.transfer_id != transfer_id
            || record.activation_operation_id != activation_operation_id
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(ProbeImportReadback { record })
    }

    pub fn read_imported_from_path(
        path: impl AsRef<Path>,
        transfer_id: &str,
        activation_operation_id: &str,
    ) -> Result<ProbeImportReadback> {
        let connection =
            Connection::open_with_flags(path.as_ref(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| Error::new("REGISTRY_STATE"))?;
        Self::read_imported(&connection, transfer_id, activation_operation_id)
    }

    pub fn commit_import(connection: &Connection, record: &Self) -> Result<Self> {
        record.validate_basic()?;
        if record.status != ProbeStatus::Imported {
            return Err(Error::new("REGISTRY_STATE"));
        }
        connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|_| Error::new("REGISTRY_BUSY"))?;
        let result = (|| {
            let current: Option<(String, String, String, String, String, String, String, String)> = connection
                .query_row(
                    "SELECT transfer_id,activation_operation_id,target_instance_id,status,\
                            imported_probe_operation_id,semantic_state_hash,history_hash,bundle_digest \
                     FROM probe_control WHERE id=0",
                    [],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                        ))
                    },
                )
                .optional()
                .map_err(|_| Error::new("REGISTRY_STATE"))?;
            let Some((transfer, activation, target, status, imported, semantic, history, bundle)) =
                current
            else {
                return Err(Error::new("REGISTRY_STATE"));
            };
            if status == "IMPORTED" {
                if transfer == record.transfer_id
                    && activation == record.activation_operation_id
                    && target == record.target_instance_id
                    && imported == record.imported_probe_operation_id
                    && semantic == record.semantic_state_hash
                    && history == record.history_hash
                    && bundle == record.bundle_digest
                {
                    return Ok(record.clone());
                }
                if transfer == record.transfer_id
                    && activation == record.activation_operation_id
                    && target == record.target_instance_id
                {
                    return Err(Error::new("IDEMPOTENCY_MISMATCH"));
                }
                return Err(Error::new("TRANSFER_MISMATCH"));
            }
            if status != "NEW" {
                return Err(Error::new("REGISTRY_STATE"));
            }
            connection
                .execute(
                    "UPDATE probe_control
                     SET status='IMPORTED',transfer_id=?1,activation_operation_id=?2,
                         target_instance_id=?3,imported_probe_operation_id=?4,
                         semantic_state_hash=?5,history_hash=?6,bundle_digest=?7
                     WHERE id=0",
                    params![
                        record.transfer_id,
                        record.activation_operation_id,
                        record.target_instance_id,
                        record.imported_probe_operation_id,
                        record.semantic_state_hash,
                        record.history_hash,
                        record.bundle_digest,
                    ],
                )
                .map_err(|_| Error::new("REGISTRY_STATE"))?;
            Ok(record.clone())
        })();
        match result {
            Ok(record) => {
                connection
                    .execute_batch("COMMIT")
                    .map_err(|_| Error::new("REGISTRY_STATE"))?;
                Ok(record)
            }
            Err(error) => {
                rollback(connection);
                Err(error)
            }
        }
    }

    pub fn commit_import_to_path(path: impl AsRef<Path>, record: &Self) -> Result<Self> {
        let connection =
            Connection::open(path.as_ref()).map_err(|_| Error::new("REGISTRY_STATE"))?;
        Self::commit_import(&connection, record)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationReceipt {
    pub transfer_id: String,
    pub activation_operation_id: String,
    pub source_instance_id: String,
    pub destination_instance_id: String,
    pub branch_id: String,
    pub offer_nonce: String,
    pub source_generation: u64,
    pub target_generation: u64,
    pub sealed_head: u64,
    pub imported_probe_operation_id: String,
    pub semantic_state_hash: String,
    pub history_hash: String,
    pub bundle_digest: String,
    pub destination_state: DestinationState,
}

impl ActivationReceipt {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        transfer_id: impl Into<String>,
        activation_operation_id: impl Into<String>,
        source_instance_id: impl Into<String>,
        destination_instance_id: impl Into<String>,
        branch_id: impl Into<String>,
        offer_nonce: impl Into<String>,
        source_generation: u64,
        target_generation: u64,
        sealed_head: u64,
        imported_probe_operation_id: impl Into<String>,
        semantic_state_hash: impl Into<String>,
        history_hash: impl Into<String>,
        bundle_digest: impl Into<String>,
    ) -> Result<Self> {
        let receipt = Self {
            transfer_id: transfer_id.into(),
            activation_operation_id: activation_operation_id.into(),
            source_instance_id: source_instance_id.into(),
            destination_instance_id: destination_instance_id.into(),
            branch_id: branch_id.into(),
            offer_nonce: offer_nonce.into(),
            source_generation,
            target_generation,
            sealed_head,
            imported_probe_operation_id: imported_probe_operation_id.into(),
            semantic_state_hash: semantic_state_hash.into(),
            history_hash: history_hash.into(),
            bundle_digest: bundle_digest.into(),
            destination_state: DestinationState::ActivePaused,
        };
        receipt.validate_basic()?;
        Ok(receipt)
    }

    pub fn from_probe_import(probe: &ProbeImportReadback, grant: &TransferGrant) -> Result<Self> {
        let probe = probe.record();
        probe.validate_basic()?;
        if probe.status != ProbeStatus::Imported
            || probe.transfer_id != grant.binding.transfer_id
            || probe.activation_operation_id.is_empty()
            || probe.target_instance_id != grant.binding.destination_instance_id
            || probe.semantic_state_hash
                != grant
                    .binding
                    .semantic_state_hash
                    .clone()
                    .unwrap_or_default()
            || probe.history_hash != grant.binding.history_hash.clone().unwrap_or_default()
            || probe.bundle_digest != grant.binding.bundle_digest.clone().unwrap_or_default()
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Self::new(
            grant.binding.transfer_id.clone(),
            probe.activation_operation_id.clone(),
            grant.binding.source_instance_id.clone(),
            grant.binding.destination_instance_id.clone(),
            grant.binding.branch_id.clone(),
            grant.binding.offer_nonce.clone(),
            grant.binding.source_generation,
            grant.binding.target_generation,
            grant
                .binding
                .sealed_head
                .ok_or_else(|| Error::new("TRANSFER_MISMATCH"))?,
            probe.imported_probe_operation_id.clone(),
            probe.semantic_state_hash.clone(),
            probe.history_hash.clone(),
            probe.bundle_digest.clone(),
        )
    }

    fn validate_for(
        &self,
        key: &AuthorityKey,
        operation_id: &str,
        binding: &TransferBinding,
    ) -> Result<()> {
        self.validate_basic()?;
        if self.transfer_id != binding.transfer_id
            || self.activation_operation_id != operation_id
            || self.destination_instance_id != key.device_instance_id
            || self.source_instance_id != binding.source_instance_id
            || self.destination_instance_id != binding.destination_instance_id
            || self.branch_id != binding.branch_id
            || self.offer_nonce != binding.offer_nonce
            || self.source_generation != binding.source_generation
            || self.target_generation != binding.target_generation
            || self.sealed_head
                != binding
                    .sealed_head
                    .ok_or_else(|| Error::new("TRANSFER_MISMATCH"))?
            || self.destination_state != DestinationState::ActivePaused
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        if binding.semantic_state_hash.as_deref() != Some(self.semantic_state_hash.as_str())
            || binding.history_hash.as_deref() != Some(self.history_hash.as_str())
            || binding.bundle_digest.as_deref() != Some(self.bundle_digest.as_str())
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn validate_for_source(&self, key: &AuthorityKey, binding: &TransferBinding) -> Result<()> {
        self.validate_basic()?;
        if self.source_instance_id != key.device_instance_id
            || self.transfer_id != binding.transfer_id
            || self.source_instance_id != binding.source_instance_id
            || self.destination_instance_id != binding.destination_instance_id
            || self.branch_id != binding.branch_id
            || self.offer_nonce != binding.offer_nonce
            || self.source_generation != binding.source_generation
            || self.target_generation != binding.target_generation
            || self.sealed_head
                != binding
                    .sealed_head
                    .ok_or_else(|| Error::new("TRANSFER_MISMATCH"))?
            || binding.semantic_state_hash.as_deref() != Some(self.semantic_state_hash.as_str())
            || binding.history_hash.as_deref() != Some(self.history_hash.as_str())
            || binding.bundle_digest.as_deref() != Some(self.bundle_digest.as_str())
            || self.destination_state != DestinationState::ActivePaused
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn validate_basic(&self) -> Result<()> {
        for value in [
            self.transfer_id.as_str(),
            self.activation_operation_id.as_str(),
            self.source_instance_id.as_str(),
            self.destination_instance_id.as_str(),
            self.branch_id.as_str(),
            self.offer_nonce.as_str(),
            self.imported_probe_operation_id.as_str(),
        ] {
            if !valid_identifier(value) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        if self.source_instance_id == self.destination_instance_id
            || self.source_generation == 0
            || self.target_generation == 0
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.destination_state != DestinationState::ActivePaused {
            return Err(Error::new("REGISTRY_STATE"));
        }
        for digest in [
            &self.semantic_state_hash,
            &self.history_hash,
            &self.bundle_digest,
        ] {
            validate_sha256_digest(digest)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum TransferEvidence {
    DestinationOffer(DestinationOffer),
    SourceSeal(SourceSealReceipt),
    TransferGrant(TransferGrant),
    ActivationPending {
        grant: TransferGrant,
        expected_probe_operation_id: String,
    },
    Activation(ActivationReceipt),
    Release(ActivationReceipt),
}

impl TransferEvidence {
    fn validate_basic(&self) -> Result<()> {
        match self {
            Self::DestinationOffer(offer) => offer.validate_basic(),
            Self::SourceSeal(receipt) => receipt.validate_basic(),
            Self::TransferGrant(grant) => {
                grant.binding.validate_basic()?;
                grant.offer.validate_basic()?;
                grant.source_seal_receipt.validate_basic()
            }
            Self::ActivationPending {
                grant,
                expected_probe_operation_id,
            } => {
                grant.binding.validate_basic()?;
                grant.offer.validate_basic()?;
                if !valid_identifier(expected_probe_operation_id) {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                grant.source_seal_receipt.validate_basic()
            }
            Self::Activation(receipt) | Self::Release(receipt) => receipt.validate_basic(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriterControl {
    pub writer_generation: u64,
    pub revision: u64,
    pub state: AuthorityState,
    pub destination_state: DestinationState,
    pub transfer_binding: Option<TransferBinding>,
    pub destination_offer: Option<DestinationOffer>,
}

/// Evidence produced by the managed activation publisher after it has
/// independently reopened and verified the private published artifact.  This
/// is deliberately crate-private: callers must not be able to promote a
/// Registry by manufacturing a receipt without first proving the world file,
/// branch record, markers, and independent probe database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedPublishedArtifactProof {
    pub transfer_id: String,
    pub activation_operation_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub destination_instance_id: String,
    pub published_world_path: String,
    pub branch_status: String,
    pub branch_operation_id: String,
    pub run_state: String,
    pub writer_state: String,
    pub writer_generation: u64,
    pub run_epoch: u64,
    pub semantic_state_hash: String,
    pub history_hash: String,
    pub bundle_digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionRequest {
    pub operation_id: String,
    pub expected_generation: u64,
    pub expected_revision: u64,
    pub binding: Option<TransferBinding>,
    pub evidence: Option<TransferEvidence>,
    pub payload: Value,
}

impl TransitionRequest {
    pub fn new(
        operation_id: impl Into<String>,
        expected_generation: u64,
        expected_revision: u64,
        payload: Value,
    ) -> Result<Self> {
        Self::build(
            operation_id.into(),
            expected_generation,
            expected_revision,
            None,
            payload,
        )
    }

    pub fn new_with_binding(
        operation_id: impl Into<String>,
        expected_generation: u64,
        expected_revision: u64,
        binding: TransferBinding,
        payload: Value,
    ) -> Result<Self> {
        Self::build(
            operation_id.into(),
            expected_generation,
            expected_revision,
            Some(binding),
            payload,
        )
    }

    fn build(
        operation_id: String,
        expected_generation: u64,
        expected_revision: u64,
        binding: Option<TransferBinding>,
        payload: Value,
    ) -> Result<Self> {
        if !valid_identifier(&operation_id) || expected_generation == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        crate::canonical_json(&payload)?;
        if let Some(binding) = &binding {
            binding.validate_basic()?;
        }
        Ok(Self {
            operation_id,
            expected_generation,
            expected_revision,
            binding,
            evidence: None,
            payload,
        })
    }

    pub fn with_evidence(mut self, evidence: TransferEvidence) -> Result<Self> {
        evidence.validate_basic()?;
        self.evidence = Some(evidence);
        Ok(self)
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>> {
        let binding =
            serde_json::to_value(&self.binding).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        crate::canonical_json(&json!({
            "binding": binding,
            "evidence": serde_json::to_value(&self.evidence)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?,
            "expected_generation": self.expected_generation.to_string(),
            "expected_revision": self.expected_revision.to_string(),
            "operation_id": self.operation_id,
            "payload": self.payload,
        }))
    }

    pub fn canonical_payload_json(&self) -> Result<Vec<u8>> {
        crate::canonical_json(&self.payload)
    }

    pub(crate) fn validate_structure(&self, require_binding: bool) -> Result<()> {
        if !valid_identifier(&self.operation_id) || self.expected_generation == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        crate::canonical_json(&self.payload)?;
        match (&self.binding, require_binding) {
            (Some(binding), _) => binding.validate_basic()?,
            (None, true) => return Err(Error::new("TRANSFER_MISMATCH")),
            (None, false) => {}
        }
        if let Some(evidence) = &self.evidence {
            evidence.validate_basic()?;
        }
        Ok(())
    }

    pub(crate) fn request_digest(&self) -> Result<String> {
        self.validate_structure(false)?;
        Ok(hex_digest(&self.canonical_json()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionReceipt {
    pub operation_id: String,
    pub request_digest: String,
    pub phase: TransferPhase,
    pub writer_generation: u64,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferOperationRecord {
    pub operation_id: String,
    pub request_digest: String,
    pub phase: TransferPhase,
    pub writer_generation: u64,
    pub revision: u64,
    pub details: Value,
}

#[derive(Debug, Clone)]
pub struct AuthorityRegistry {
    root: PathBuf,
    key: AuthorityKey,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct StoredOperation {
    record: TransferOperationRecord,
    request: TransitionRequest,
    receipt: Option<TransferEvidence>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedTransitionRequest {
    binding: Option<TransferBinding>,
    evidence: Option<TransferEvidence>,
    expected_generation: String,
    expected_revision: String,
    operation_id: String,
    payload: Value,
}

impl AuthorityRegistry {
    pub fn initialize_new_world(
        root: impl AsRef<Path>,
        key: AuthorityKey,
        bootstrap: AuthorityBootstrap,
    ) -> Result<Self> {
        if bootstrap.state != AuthorityState::Active || bootstrap.writer_generation == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Self::initialize(
            root,
            key,
            bootstrap.writer_generation,
            AuthorityState::Active,
            DestinationState::Empty,
        )
    }

    pub fn initialize_destination(
        root: impl AsRef<Path>,
        key: AuthorityKey,
        bootstrap: DestinationBootstrap,
    ) -> Result<Self> {
        if bootstrap.writer_generation == 0 {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Self::initialize(
            root,
            key,
            bootstrap.writer_generation,
            AuthorityState::Inactive,
            DestinationState::Empty,
        )
    }

    fn initialize(
        root: impl AsRef<Path>,
        key: AuthorityKey,
        writer_generation: u64,
        state: AuthorityState,
        destination_state: DestinationState,
    ) -> Result<Self> {
        key.validate()?;
        let root = root.as_ref().to_path_buf();
        if root.exists() {
            if !root.is_dir() {
                return Err(Error::new("STORAGE_ERROR"));
            }
        } else {
            fs::create_dir_all(&root).map_err(|_| Error::new("STORAGE_ERROR"))?;
        }
        let path = root.join(format!("{}.sqlite", key.key_digest()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| {
                if error.kind() == ErrorKind::AlreadyExists {
                    Error::new("ALREADY_EXISTS")
                } else {
                    Error::new("STORAGE_ERROR")
                }
            })?;
        drop(file);

        let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        configure_new(&connection)?;
        connection
            .execute_batch(REGISTRY_SCHEMA_SQL)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        let control = WriterControl {
            writer_generation,
            revision: 0,
            state,
            destination_state,
            transfer_binding: None,
            destination_offer: None,
        };
        let key_json =
            String::from_utf8(key.canonical_json()?).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let control_json =
            serde_json::to_string(&control).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        transaction
            .execute(
                "INSERT INTO registry_meta(id,version,key_digest,key_json) VALUES (0,?1,?2,?3)",
                params![AUTHORITY_REGISTRY_VERSION, key.key_digest(), key_json],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        transaction
            .execute(
                "INSERT INTO writer_control(id,json,source_state,destination_state,writer_generation,revision)
                 VALUES (0,?1,?2,?3,?4,?5)",
                params![
                    control_json,
                    control.state.as_str(),
                    control.destination_state.as_str(),
                    control.writer_generation.to_string(),
                    control.revision.to_string(),
                ],
            )
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        transaction
            .commit()
            .map_err(|_| Error::new("STORAGE_ERROR"))?;

        Ok(Self { root, key, path })
    }

    pub fn open_existing(root: impl AsRef<Path>, key: AuthorityKey) -> Result<Self> {
        key.validate()?;
        let root = root.as_ref().to_path_buf();
        let metadata = fs::symlink_metadata(&root).map_err(|_| Error::new("AUTHORITY_MISSING"))?;
        // An authority root is itself part of the path binding. Reject a
        // linked root before the raw SQLite VFS open, independently of how a
        // particular platform handles NOFOLLOW on a directory component.
        if metadata.file_type().is_symlink() {
            return Err(Error::new("CORRUPT_STATE"));
        }
        if !metadata.is_dir() {
            return Err(Error::new("AUTHORITY_MISSING"));
        }
        let path = root.join(format!("{}.sqlite", key.key_digest()));
        preflight_existing_authority_registry(&path)?;
        let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        configure_existing(&connection)?;
        validate_existing_connection(&connection, &key)?;
        Ok(Self { root, key, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn key(&self) -> &AuthorityKey {
        &self.key
    }

    pub fn key_digest(&self) -> String {
        self.key.key_digest()
    }

    pub fn protocol_version(&self) -> &'static str {
        AUTHORITY_REGISTRY_VERSION
    }

    pub fn read_control(&self) -> Result<WriterControl> {
        let opened = Self::open_existing(&self.root, self.key.clone())?;
        preflight_existing_authority_registry(&opened.path)?;
        let connection =
            Connection::open_with_flags(&opened.path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        configure_existing(&connection)?;
        read_control_connection(&connection, &self.key)
    }

    pub fn read_operation(&self, operation_id: &str) -> Result<Option<TransferOperationRecord>> {
        if !valid_identifier(operation_id) {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let opened = Self::open_existing(&self.root, self.key.clone())?;
        preflight_existing_authority_registry(&opened.path)?;
        let connection =
            Connection::open_with_flags(&opened.path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        configure_existing(&connection)?;
        read_operation_connection(&connection, operation_id)
    }

    pub fn transition_source(
        &self,
        request: &TransitionRequest,
        next: AuthorityState,
    ) -> Result<TransitionReceipt> {
        match next {
            AuthorityState::Sealing => self.transition_source_with_offer(request),
            AuthorityState::Sealed | AuthorityState::Released => Err(Error::new("REGISTRY_STATE")),
            AuthorityState::Inactive
            | AuthorityState::Active
            | AuthorityState::TransferUncertain => Err(Error::new("INVALID_SCHEMA")),
        }
    }

    pub fn transition_source_with_offer(
        &self,
        request: &TransitionRequest,
    ) -> Result<TransitionReceipt> {
        if self.read_control()?.state == AuthorityState::TransferUncertain {
            return Err(Error::new("TRANSFER_UNCERTAIN"));
        }
        let binding = request
            .binding
            .as_ref()
            .ok_or_else(|| Error::new("TRANSFER_MISMATCH"))?;
        let control = self.read_control()?;
        if control.writer_generation != request.expected_generation {
            return Err(Error::new("STALE_EPOCH"));
        }
        binding.validate_for_source(&self.key, control.writer_generation)?;
        let offer = match request.evidence.as_ref() {
            Some(TransferEvidence::DestinationOffer(offer)) => offer,
            _ => return Err(Error::new("REGISTRY_STATE")),
        };
        offer.validate_for_source(&self.key, binding)?;
        self.validate_persisted_destination_offer(offer)?;
        self.apply_transition(request, TransitionKind::SourceSealing)
    }

    pub fn transition_source_sealed(
        &self,
        request: &TransitionRequest,
    ) -> Result<TransitionReceipt> {
        request.validate_structure(true)?;
        let binding = request
            .binding
            .as_ref()
            .ok_or_else(|| Error::new("TRANSFER_MISMATCH"))?;
        let seal = match request.evidence.as_ref() {
            Some(TransferEvidence::SourceSeal(receipt)) => receipt,
            _ => return Err(Error::new("REGISTRY_STATE")),
        };
        let request_digest = request.request_digest()?;
        let connection = self.open_transition_connection()?;
        let result = self.transition_source_sealed_in_transaction(
            &connection,
            request,
            &request_digest,
            binding,
            seal,
        );
        match result {
            Ok(receipt) => {
                connection
                    .execute_batch("COMMIT")
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                Ok(receipt)
            }
            Err(error) => {
                rollback(&connection);
                Err(error)
            }
        }
    }

    pub fn transition_destination(
        &self,
        request: &TransitionRequest,
        next: DestinationState,
        receipt: Option<ActivationReceipt>,
    ) -> Result<TransitionReceipt> {
        match next {
            DestinationState::Offered => {
                if receipt.is_some() {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                self.create_destination_offer(request)
            }
            DestinationState::Staged => {
                if receipt.is_some() {
                    return Err(Error::new("INVALID_SCHEMA"));
                }
                self.stage_destination(request)
            }
            DestinationState::ActivePaused => Err(Error::new("REGISTRY_STATE")),
            DestinationState::Empty => Err(Error::new("INVALID_SCHEMA")),
        }
    }

    /// Legacy probe-only activation is intentionally blocked. A future activation
    /// path must prove durable C2C3 stage binding and perform fenced publication.
    pub fn transition_destination_from_probe(
        &self,
        request: &TransitionRequest,
        next: DestinationState,
        receipt: Option<ActivationReceipt>,
        probe: Option<ProbeImportReadback>,
    ) -> Result<TransitionReceipt> {
        let _ = (self, request, next, receipt, probe);
        Err(Error::new("AUTHORITY_OPERATION_UNSUPPORTED"))
    }

    pub fn create_destination_offer(
        &self,
        request: &TransitionRequest,
    ) -> Result<TransitionReceipt> {
        request.validate_structure(false)?;
        if request.binding.is_some() {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        let offer = match request.evidence.as_ref() {
            Some(TransferEvidence::DestinationOffer(offer)) => offer,
            _ => return Err(Error::new("REGISTRY_STATE")),
        };
        offer.validate_for_destination(&self.key, request.expected_generation)?;
        self.validate_source_registry_for_offer(offer)?;
        self.apply_transition(request, TransitionKind::DestinationOffered)
    }

    pub fn stage_destination(&self, request: &TransitionRequest) -> Result<TransitionReceipt> {
        request.validate_structure(true)?;
        let binding = request
            .binding
            .as_ref()
            .ok_or_else(|| Error::new("TRANSFER_MISMATCH"))?;
        let grant = match request.evidence.as_ref() {
            Some(TransferEvidence::TransferGrant(grant)) => grant,
            _ => return Err(Error::new("REGISTRY_STATE")),
        };
        grant.validate_for_destination(&self.key, request.expected_generation)?;
        if !grant.binding.same_identity(binding) {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        self.apply_transition(request, TransitionKind::DestinationStaged)
    }

    /// Raw pending admission cannot establish a managed-stage proof.
    /// A separately reviewed verified admission API must replace this method.
    pub fn record_activation_pending(
        &self,
        request: &TransitionRequest,
    ) -> Result<TransitionReceipt> {
        let _ = (self, request);
        Err(Error::new("AUTHORITY_OPERATION_UNSUPPORTED"))
    }

    pub(crate) fn record_activation_pending_in_transaction(
        &self,
        connection: &Connection,
        request: &TransitionRequest,
    ) -> Result<TransitionReceipt> {
        request.validate_structure(true)?;
        let request_digest = request.request_digest()?;
        validate_existing_connection(connection, &self.key)?;
        if let Some(existing) = read_stored_operation_connection(connection, &request.operation_id)?
        {
            if existing.record.phase == TransferPhase::ActivationPending {
                return Err(Error::new("REGISTRY_STATE"));
            }
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        if pending_stored_operations(connection)?
            .iter()
            .any(|pending| pending.record.operation_id != request.operation_id)
        {
            return Err(Error::new("WRITER_CONFLICT"));
        }
        self.apply_transition_in_transaction(
            connection,
            request,
            &request_digest,
            TransitionKind::ActivationPending,
        )
    }

    pub fn mark_transfer_uncertain(
        &self,
        request: &TransitionRequest,
    ) -> Result<TransitionReceipt> {
        self.apply_transition(request, TransitionKind::Uncertain)
    }

    fn apply_transition(
        &self,
        request: &TransitionRequest,
        transition: TransitionKind,
    ) -> Result<TransitionReceipt> {
        request.validate_structure(!matches!(transition, TransitionKind::DestinationOffered))?;
        let request_digest = request.request_digest()?;
        let connection = self.open_transition_connection()?;
        let result =
            self.apply_transition_in_transaction(&connection, request, &request_digest, transition);
        match result {
            Ok(receipt) => {
                connection
                    .execute_batch("COMMIT")
                    .map_err(|_| Error::new("STORAGE_ERROR"))?;
                Ok(receipt)
            }
            Err(error) => {
                rollback(&connection);
                Err(error)
            }
        }
    }

    fn apply_transition_in_transaction(
        &self,
        connection: &Connection,
        request: &TransitionRequest,
        request_digest: &str,
        transition: TransitionKind,
    ) -> Result<TransitionReceipt> {
        let phase = transition.phase();
        if let Some(existing) = read_stored_operation_connection(connection, &request.operation_id)?
        {
            if existing.record.request_digest != request_digest || existing.record.phase != phase {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            return Ok(receipt_from_record(&existing.record));
        }

        let mut control = read_control_connection(connection, &self.key)?;
        if control.writer_generation != request.expected_generation {
            return Err(Error::new("STALE_EPOCH"));
        }
        if control.revision != request.expected_revision {
            return Err(Error::new("STALE_REVISION"));
        }
        let binding = request.binding.as_ref();
        if let Some(binding) = binding {
            match transition {
                TransitionKind::SourceSealing => {
                    binding.validate_for_source(&self.key, control.writer_generation)?;
                }
                TransitionKind::DestinationStaged | TransitionKind::ActivationPending => {
                    binding.validate_for_destination(&self.key, control.writer_generation)?;
                }
                TransitionKind::Uncertain => binding.validate_for_key(&self.key)?,
                TransitionKind::DestinationOffered => {
                    return Err(Error::new("TRANSFER_MISMATCH"));
                }
            }
        } else if !matches!(transition, TransitionKind::DestinationOffered) {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }

        if let Some(binding) = binding {
            merge_control_binding(&mut control, binding)?;
        }

        if let TransitionKind::DestinationOffered = transition {
            let offer = match request.evidence.as_ref() {
                Some(TransferEvidence::DestinationOffer(offer)) => offer,
                _ => return Err(Error::new("REGISTRY_STATE")),
            };
            offer.validate_for_destination(&self.key, control.writer_generation)?;
            if let Some(existing) = &control.destination_offer {
                if existing != offer {
                    return Err(Error::new("TRANSFER_MISMATCH"));
                }
            } else {
                control.destination_offer = Some(offer.clone());
            }
        }

        if let TransitionKind::DestinationStaged = transition {
            let grant = match request.evidence.as_ref() {
                Some(TransferEvidence::TransferGrant(grant)) => grant,
                _ => return Err(Error::new("REGISTRY_STATE")),
            };
            if control.destination_offer.as_ref() != Some(&grant.offer) {
                return Err(Error::new("TRANSFER_MISMATCH"));
            }
            control.transfer_binding = Some(match &control.transfer_binding {
                Some(existing) => existing.merge(&grant.binding)?,
                None => grant.binding.clone(),
            });
        }

        if let TransitionKind::ActivationPending = transition {
            let grant = match request.evidence.as_ref() {
                Some(TransferEvidence::ActivationPending { grant, .. }) => grant,
                _ => return Err(Error::new("REGISTRY_STATE")),
            };
            let staged_grant = staged_transfer_grant(connection)?;
            staged_grant.validate_for_destination(&self.key, control.writer_generation)?;
            grant.validate_for_destination(&self.key, control.writer_generation)?;
            if grant != &staged_grant {
                return Err(Error::new("TRANSFER_MISMATCH"));
            }
            let control_binding = control
                .transfer_binding
                .as_ref()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if !control_binding.same_identity(&grant.binding) {
                return Err(Error::new("TRANSFER_MISMATCH"));
            }
        }

        if matches!(transition, TransitionKind::ActivationPending) {
            for pending in pending_stored_operations(connection)? {
                if pending.request.operation_id != request.operation_id {
                    let pending_binding = pending
                        .request
                        .binding
                        .as_ref()
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                    if let Some(binding) = binding {
                        if pending_binding.same_identity(binding) {
                            return Err(Error::new("WRITER_CONFLICT"));
                        }
                    }
                }
            }
        }

        transition.validate_and_apply(&mut control)?;
        control.revision = control
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        let receipt = TransitionReceipt {
            operation_id: request.operation_id.clone(),
            request_digest: request_digest.to_owned(),
            phase,
            writer_generation: control.writer_generation,
            revision: control.revision,
        };
        write_control_connection(connection, &control)?;
        insert_operation(
            connection,
            request,
            request_digest,
            phase,
            control.writer_generation,
            control.revision,
            match transition {
                TransitionKind::DestinationStaged => request.evidence.clone(),
                _ => None,
            },
        )?;
        Ok(receipt)
    }

    pub(crate) fn finalize_activation_verified_in_transaction(
        &self,
        connection: &Connection,
        request: &TransitionRequest,
        request_digest: &str,
        activation_receipt: &ActivationReceipt,
        probe: &ProbeImportReadback,
        proof: &VerifiedPublishedArtifactProof,
    ) -> Result<TransitionReceipt> {
        let control = read_control_connection(connection, &self.key)?;
        if proof.transfer_id != activation_receipt.transfer_id
            || proof.activation_operation_id != activation_receipt.activation_operation_id
            || proof.activation_operation_id != request.operation_id
            || proof.world_id != self.key.world_id()
            || proof.branch_id != self.key.branch_id()
            || proof.destination_instance_id != self.key.device_instance_id()
            || proof.branch_status != "PUBLISHED"
            || proof.branch_operation_id != "genesis"
            || proof.run_state != "PAUSED"
            || proof.writer_state != "ACTIVE"
            || proof.writer_generation != control.writer_generation
            || proof.semantic_state_hash != activation_receipt.semantic_state_hash
            || proof.history_hash != activation_receipt.history_hash
            || proof.bundle_digest != activation_receipt.bundle_digest
            || proof.published_world_path.is_empty()
            || proof.run_epoch == 0
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        self.finalize_activation_in_transaction(
            connection,
            request,
            request_digest,
            activation_receipt,
            probe,
        )
    }

    fn finalize_activation_in_transaction(
        &self,
        connection: &Connection,
        request: &TransitionRequest,
        request_digest: &str,
        activation_receipt: &ActivationReceipt,
        probe: &ProbeImportReadback,
    ) -> Result<TransitionReceipt> {
        let staged_grant = staged_transfer_grant(connection)?;
        staged_grant.validate_for_destination(&self.key, request.expected_generation)?;
        let readback_receipt = ActivationReceipt::from_probe_import(probe, &staged_grant)?;
        if &readback_receipt != activation_receipt {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        let existing = operations_for_id(connection, &request.operation_id)?;
        if let Some(final_record) = existing
            .iter()
            .find(|operation| operation.record.phase == TransferPhase::DestinationActivePaused)
        {
            if final_record.record.request_digest != request_digest {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            if final_record.receipt.as_ref()
                != Some(&TransferEvidence::Activation(activation_receipt.clone()))
            {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            return Ok(receipt_from_record(&final_record.record));
        }

        let pending = existing
            .iter()
            .find(|operation| operation.record.phase == TransferPhase::ActivationPending)
            .ok_or_else(|| Error::new("REGISTRY_STATE"))?;
        if pending.request.operation_id != request.operation_id {
            return Err(Error::new("REGISTRY_STATE"));
        }
        let binding = request
            .binding
            .as_ref()
            .ok_or_else(|| Error::new("TRANSFER_MISMATCH"))?;
        binding.validate_for_destination(&self.key, request.expected_generation)?;

        let (grant, expected_probe_operation_id) = match pending.request.evidence.as_ref() {
            Some(TransferEvidence::ActivationPending {
                grant,
                expected_probe_operation_id,
            }) => (grant, expected_probe_operation_id),
            _ => return Err(Error::new("CORRUPT_STATE")),
        };
        if grant != &staged_grant {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        if !grant.binding.same_identity(binding)
            || activation_receipt.imported_probe_operation_id != *expected_probe_operation_id
            || grant.source_seal_receipt.binding()? != grant.binding
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        activation_receipt.validate_for(&self.key, &request.operation_id, &grant.binding)?;

        let mut control = read_control_connection(connection, &self.key)?;
        if control.writer_generation != request.expected_generation {
            return Err(Error::new("STALE_EPOCH"));
        }
        let final_expected_revision = request
            .expected_revision
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        if control.revision != request.expected_revision
            && control.revision != final_expected_revision
        {
            return Err(Error::new("STALE_REVISION"));
        }
        if control.state != AuthorityState::Inactive
            || control.destination_state != DestinationState::Staged
        {
            return Err(Error::new("REGISTRY_STATE"));
        }
        if pending.record.revision != control.revision {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let pending_binding = pending
            .request
            .binding
            .as_ref()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        if !pending_binding.same_identity(binding) {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        if control.destination_offer.as_ref() != Some(&grant.offer) {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        merge_control_binding(&mut control, binding)?;
        let receipt_binding = control
            .transfer_binding
            .as_ref()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
            .with_receipt_evidence(activation_receipt)?;
        control.transfer_binding = Some(receipt_binding);
        control.state = AuthorityState::Active;
        control.destination_state = DestinationState::ActivePaused;
        control.revision = control
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        write_control_connection(connection, &control)?;
        insert_operation(
            connection,
            request,
            request_digest,
            TransferPhase::DestinationActivePaused,
            control.writer_generation,
            control.revision,
            Some(TransferEvidence::Activation(activation_receipt.clone())),
        )?;
        Ok(TransitionReceipt {
            operation_id: request.operation_id.clone(),
            request_digest: request_digest.to_owned(),
            phase: TransferPhase::DestinationActivePaused,
            writer_generation: control.writer_generation,
            revision: control.revision,
        })
    }

    fn transition_source_sealed_in_transaction(
        &self,
        connection: &Connection,
        request: &TransitionRequest,
        request_digest: &str,
        binding: &TransferBinding,
        seal: &SourceSealReceipt,
    ) -> Result<TransitionReceipt> {
        if let Some(existing) = read_stored_operation_connection(connection, &request.operation_id)?
        {
            if existing.record.phase != TransferPhase::SourceSealed
                || existing.record.request_digest != request_digest
            {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            return Ok(receipt_from_record(&existing.record));
        }
        let mut control = read_control_connection(connection, &self.key)?;
        if control.writer_generation != request.expected_generation {
            return Err(Error::new("STALE_EPOCH"));
        }
        if control.revision != request.expected_revision {
            return Err(Error::new("STALE_REVISION"));
        }
        if control.state != AuthorityState::Sealing
            || control.destination_state != DestinationState::Empty
        {
            return Err(Error::new("REGISTRY_STATE"));
        }
        binding.validate_for_source(&self.key, control.writer_generation)?;
        let sealing =
            read_stored_operation_connection(connection, &seal.source_sealing_operation_id)?
                .ok_or_else(|| Error::new("REGISTRY_STATE"))?;
        if sealing.record.phase != TransferPhase::SourceSealing
            || sealing.request.binding.as_ref() != Some(binding)
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        seal.validate_for(&self.key, &seal.source_sealing_operation_id, binding)?;
        let sealed_binding = binding.clone().with_sealed_evidence(
            seal.sealed_head,
            seal.semantic_state_hash.clone(),
            seal.history_hash.clone(),
            seal.bundle_digest.clone(),
        )?;
        merge_control_binding(&mut control, &sealed_binding)?;
        control.state = AuthorityState::Sealed;
        control.revision = control
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        write_control_connection(connection, &control)?;
        insert_operation(
            connection,
            request,
            request_digest,
            TransferPhase::SourceSealed,
            control.writer_generation,
            control.revision,
            Some(TransferEvidence::SourceSeal(seal.clone())),
        )?;
        Ok(TransitionReceipt {
            operation_id: request.operation_id.clone(),
            request_digest: request_digest.to_owned(),
            phase: TransferPhase::SourceSealed,
            writer_generation: control.writer_generation,
            revision: control.revision,
        })
    }

    pub fn issue_transfer_grant(
        &self,
        source_seal_operation_id: &str,
        offer: DestinationOffer,
    ) -> Result<TransferGrant> {
        let opened = Self::open_existing(&self.root, self.key.clone())?;
        preflight_existing_authority_registry(&opened.path)?;
        let connection =
            Connection::open_with_flags(&opened.path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        configure_existing(&connection)?;
        self.issue_transfer_grant_from_connection(&connection, source_seal_operation_id, offer)
    }

    pub(crate) fn issue_transfer_grant_from_connection(
        &self,
        connection: &Connection,
        source_seal_operation_id: &str,
        offer: DestinationOffer,
    ) -> Result<TransferGrant> {
        let control = read_control_connection(&connection, &self.key)?;
        if control.state != AuthorityState::Sealed {
            return Err(Error::new("REGISTRY_STATE"));
        }
        let binding = control
            .transfer_binding
            .as_ref()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let operation = read_stored_operation_connection(&connection, source_seal_operation_id)?
            .ok_or_else(|| Error::new("REGISTRY_STATE"))?;
        if operation.record.phase != TransferPhase::SourceSealed
            || operation
                .request
                .binding
                .as_ref()
                .is_none_or(|request_binding| !request_binding.same_identity(binding))
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        let seal = match operation.receipt.as_ref() {
            Some(TransferEvidence::SourceSeal(receipt)) => receipt.clone(),
            _ => return Err(Error::new("CORRUPT_STATE")),
        };
        let offer_in_request = match operation.request.evidence.as_ref() {
            Some(TransferEvidence::SourceSeal(_)) => {
                // The source-sealed request carries the seal, while the offer is
                // carried by the preceding source-sealing request.
                let sealing = read_stored_operation_connection(
                    &connection,
                    &seal.source_sealing_operation_id,
                )?
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                match sealing.request.evidence.as_ref() {
                    Some(TransferEvidence::DestinationOffer(offer)) => offer.clone(),
                    _ => return Err(Error::new("CORRUPT_STATE")),
                }
            }
            _ => return Err(Error::new("CORRUPT_STATE")),
        };
        if offer != offer_in_request {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        TransferGrant::from_source_seal(binding.clone(), offer, seal)
    }

    /// A caller-provided receipt alone cannot prove that the destination
    /// durably activated. Source release remains unavailable until a verified
    /// destination-attested release protocol is implemented and accepted.
    pub fn release_source(
        &self,
        request: &TransitionRequest,
        activation_receipt: ActivationReceipt,
    ) -> Result<TransitionReceipt> {
        let _ = (self, request, activation_receipt);
        Err(Error::new("AUTHORITY_OPERATION_UNSUPPORTED"))
    }

    fn release_source_in_transaction(
        &self,
        connection: &Connection,
        request: &TransitionRequest,
        request_digest: &str,
        binding: &TransferBinding,
        activation_receipt: &ActivationReceipt,
    ) -> Result<TransitionReceipt> {
        if let Some(existing) = read_stored_operation_connection(connection, &request.operation_id)?
        {
            if existing.record.phase != TransferPhase::SourceReleased
                || existing.record.request_digest != request_digest
            {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            return Ok(receipt_from_record(&existing.record));
        }
        let mut control = read_control_connection(connection, &self.key)?;
        if control.writer_generation != request.expected_generation {
            return Err(Error::new("STALE_EPOCH"));
        }
        if control.revision != request.expected_revision {
            return Err(Error::new("STALE_REVISION"));
        }
        if control.state != AuthorityState::Sealed {
            return Err(Error::new("REGISTRY_STATE"));
        }
        binding.validate_for_source(&self.key, control.writer_generation)?;
        let control_binding = control
            .transfer_binding
            .as_ref()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        activation_receipt.validate_for_source(&self.key, control_binding)?;
        if !control_binding.same_identity(binding) {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        control.state = AuthorityState::Released;
        control.revision = control
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        write_control_connection(connection, &control)?;
        insert_operation(
            connection,
            request,
            request_digest,
            TransferPhase::SourceReleased,
            control.writer_generation,
            control.revision,
            Some(TransferEvidence::Release(activation_receipt.clone())),
        )?;
        Ok(TransitionReceipt {
            operation_id: request.operation_id.clone(),
            request_digest: request_digest.to_owned(),
            phase: TransferPhase::SourceReleased,
            writer_generation: control.writer_generation,
            revision: control.revision,
        })
    }

    pub(crate) fn release_source_verified_in_transaction(
        &self,
        connection: &Connection,
        request: &TransitionRequest,
        request_digest: &str,
        binding: &TransferBinding,
        activation_receipt: &ActivationReceipt,
        proof: &VerifiedPublishedArtifactProof,
    ) -> Result<TransitionReceipt> {
        request.validate_structure(true)?;
        if request.request_digest()? != request_digest
            || request.binding.as_ref() != Some(binding)
            || request.evidence != Some(TransferEvidence::Release(activation_receipt.clone()))
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        if proof.transfer_id != activation_receipt.transfer_id
            || proof.activation_operation_id != activation_receipt.activation_operation_id
            || proof.world_id != self.key.world_id()
            || proof.branch_id != self.key.branch_id()
            || proof.destination_instance_id != activation_receipt.destination_instance_id
            || proof.published_world_path.is_empty()
            || proof.branch_status != "PUBLISHED"
            || proof.branch_operation_id != "genesis"
            || proof.run_state != "PAUSED"
            || proof.writer_state != "ACTIVE"
            || proof.writer_generation != activation_receipt.target_generation
            || proof.run_epoch == 0
            || proof.semantic_state_hash != activation_receipt.semantic_state_hash
            || proof.history_hash != activation_receipt.history_hash
            || proof.bundle_digest != activation_receipt.bundle_digest
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        activation_receipt.validate_for_source(&self.key, binding)?;
        if let Some(existing) = read_stored_operation_connection(connection, &request.operation_id)?
        {
            if existing.record.phase != TransferPhase::SourceReleased
                || existing.record.request_digest != request_digest
                || existing.request != *request
                || existing.receipt.as_ref()
                    != Some(&TransferEvidence::Release(activation_receipt.clone()))
            {
                return Err(Error::new("IDEMPOTENCY_MISMATCH"));
            }
            return Ok(receipt_from_record(&existing.record));
        }
        self.release_source_in_transaction(
            connection,
            request,
            request_digest,
            binding,
            activation_receipt,
        )
    }

    fn validate_persisted_destination_offer(&self, offer: &DestinationOffer) -> Result<()> {
        let destination_key = AuthorityKey::new(
            offer.destination_instance_id.clone(),
            self.key.world_id().to_owned(),
            offer.branch_id.clone(),
        )?;
        let destination = match Self::open_existing(&self.root, destination_key) {
            Ok(destination) => destination,
            Err(_error) => return Err(Error::new("TRANSFER_MISMATCH")),
        };
        let control = destination.read_control()?;
        if control.destination_offer.as_ref() != Some(offer) {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn validate_source_registry_for_offer(&self, offer: &DestinationOffer) -> Result<()> {
        let source_key = AuthorityKey::new(
            offer.source_instance_id.clone(),
            self.key.world_id().to_owned(),
            offer.branch_id.clone(),
        )?;
        let source = match Self::open_existing(&self.root, source_key) {
            Ok(source) => source,
            Err(_error) => {
                return Err(Error::new("TRANSFER_MISMATCH"));
            }
        };
        let control = source.read_control()?;
        if control.state != AuthorityState::Active
            || control.destination_state != DestinationState::Empty
        {
            return Err(Error::new("TRANSFER_MISMATCH"));
        }
        Ok(())
    }

    fn open_transition_connection(&self) -> Result<Connection> {
        let opened = Self::open_existing(&self.root, self.key.clone())?;
        preflight_existing_authority_registry(&opened.path)?;
        let connection =
            Connection::open_with_flags(&opened.path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        configure_existing(&connection)?;
        connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|_| Error::new("REGISTRY_BUSY"))?;
        if let Err(error) = validate_existing_connection(&connection, &self.key) {
            rollback(&connection);
            return Err(error);
        }
        Ok(connection)
    }
}

#[derive(Debug, Clone, Copy)]
enum TransitionKind {
    SourceSealing,
    DestinationOffered,
    DestinationStaged,
    ActivationPending,
    Uncertain,
}

impl TransitionKind {
    fn phase(self) -> TransferPhase {
        match self {
            Self::SourceSealing => TransferPhase::SourceSealing,
            Self::DestinationOffered => TransferPhase::DestinationOffered,
            Self::DestinationStaged => TransferPhase::DestinationStaged,
            Self::ActivationPending => TransferPhase::ActivationPending,
            Self::Uncertain => TransferPhase::TransferUncertain,
        }
    }

    fn validate_and_apply(self, control: &mut WriterControl) -> Result<()> {
        if control.state == AuthorityState::TransferUncertain && !matches!(self, Self::Uncertain) {
            return Err(Error::new("TRANSFER_UNCERTAIN"));
        }
        match self {
            Self::SourceSealing => {
                let valid = control.state == AuthorityState::Active
                    && control.destination_state == DestinationState::Empty;
                if !valid {
                    return Err(Error::new("REGISTRY_STATE"));
                }
                control.state = AuthorityState::Sealing;
            }
            Self::DestinationOffered => {
                let valid = control.state == AuthorityState::Inactive
                    && control.destination_state == DestinationState::Empty;
                if !valid {
                    return Err(Error::new("REGISTRY_STATE"));
                }
                control.destination_state = DestinationState::Offered;
            }
            Self::DestinationStaged => {
                let valid = control.state == AuthorityState::Inactive
                    && control.destination_state == DestinationState::Offered;
                if !valid {
                    return Err(Error::new("REGISTRY_STATE"));
                }
                control.destination_state = DestinationState::Staged;
            }
            Self::ActivationPending => {
                if control.state != AuthorityState::Inactive
                    || control.destination_state != DestinationState::Staged
                {
                    return Err(Error::new("REGISTRY_STATE"));
                }
            }
            Self::Uncertain => {
                if control.state == AuthorityState::TransferUncertain {
                    return Err(Error::new("TRANSFER_UNCERTAIN"));
                }
                if control.destination_state == DestinationState::ActivePaused {
                    return Err(Error::new("REGISTRY_STATE"));
                }
                control.state = AuthorityState::TransferUncertain;
            }
        }
        Ok(())
    }
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn validate_sha256_digest(value: &str) -> Result<()> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(Error::new("INVALID_SCHEMA"));
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    Ok(())
}

fn merge_optional<T: PartialEq + Clone>(
    current: &mut Option<T>,
    incoming: &Option<T>,
) -> Result<()> {
    match (current.as_ref(), incoming.as_ref()) {
        (Some(current), Some(incoming)) if current != incoming => {
            Err(Error::new("TRANSFER_MISMATCH"))
        }
        (None, Some(incoming)) => {
            *current = Some(incoming.clone());
            Ok(())
        }
        _ => Ok(()),
    }
}

fn merge_control_binding(control: &mut WriterControl, binding: &TransferBinding) -> Result<()> {
    control.transfer_binding = Some(match &control.transfer_binding {
        Some(existing) => existing.merge(binding)?,
        None => binding.clone(),
    });
    Ok(())
}

fn hex_digest(bytes: &[u8]) -> String {
    format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn configure_new(connection: &Connection) -> Result<()> {
    connection
        .busy_timeout(Duration::from_millis(AUTHORITY_BUSY_TIMEOUT_MS))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    connection
        .pragma_update(None, "journal_mode", REGISTRY_JOURNAL_MODE)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    connection
        .pragma_update(None, "synchronous", REGISTRY_SYNCHRONOUS)
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

pub(crate) fn configure_existing(connection: &Connection) -> Result<()> {
    connection
        .busy_timeout(Duration::from_millis(AUTHORITY_BUSY_TIMEOUT_MS))
        .map_err(|_| Error::new("STORAGE_ERROR"))
}

pub(crate) fn validate_existing_connection(
    connection: &Connection,
    key: &AuthorityKey,
) -> Result<()> {
    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    if !journal_mode.eq_ignore_ascii_case(REGISTRY_JOURNAL_MODE) {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let synchronous: i64 = connection
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    if synchronous != 2 {
        return Err(Error::new("CORRUPT_STATE"));
    }

    let mut statement = connection
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let table_names: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .map_err(|_| Error::new("CORRUPT_STATE"))?
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    if table_names
        != vec![
            "registry_meta".to_owned(),
            "transfer_operations".to_owned(),
            "writer_control".to_owned(),
        ]
    {
        return Err(Error::new("CORRUPT_STATE"));
    }

    let meta: Option<(String, String, String)> = connection
        .query_row(
            "SELECT version,key_digest,key_json FROM registry_meta WHERE id=0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let Some((version, stored_digest, stored_key_json)) = meta else {
        return Err(Error::new("AUTHORITY_MISSING"));
    };
    let meta_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM registry_meta", [], |row| row.get(0))
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    if meta_count != 1 {
        return Err(Error::new("CORRUPT_STATE"));
    }
    if version != AUTHORITY_REGISTRY_VERSION {
        return Err(Error::new("UNSUPPORTED_VERSION"));
    }
    let expected_key_json = String::from_utf8(
        key.canonical_json()
            .map_err(|_| Error::new("CORRUPT_STATE"))?,
    )
    .map_err(|_| Error::new("CORRUPT_STATE"))?;
    if stored_digest != key.key_digest() || stored_key_json != expected_key_json {
        return Err(Error::new("CORRUPT_STATE"));
    }

    let control = read_control_connection(connection, key)?;
    let operations = read_stored_operations(connection)?;
    validate_operation_set(&control, &operations, key)
}

pub(crate) fn read_control_connection(
    connection: &Connection,
    key: &AuthorityKey,
) -> Result<WriterControl> {
    let row: Option<(String, String, String, String, String)> = connection
        .query_row(
            "SELECT json,source_state,destination_state,writer_generation,revision
             FROM writer_control WHERE id=0",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let Some((json_text, source_state, destination_state, generation, revision)) = row else {
        return Err(Error::new("AUTHORITY_MISSING"));
    };
    let json_value = crate::wire::parse_json_persisted(json_text.as_bytes())
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let control: WriterControl =
        serde_json::from_value(json_value).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let parsed_source = LocalWriterState::parse(&source_state)?;
    let parsed_destination = DestinationState::parse(&destination_state)?;
    let parsed_generation = parse_counter(&generation)?;
    let parsed_revision = parse_counter(&revision)?;
    if control.state != parsed_source
        || control.destination_state != parsed_destination
        || control.writer_generation != parsed_generation
        || control.revision != parsed_revision
        || control.writer_generation == 0
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    validate_control_shape(&control, key)?;
    Ok(control)
}

fn validate_control_shape(control: &WriterControl, key: &AuthorityKey) -> Result<()> {
    match &control.transfer_binding {
        Some(binding) => binding.validate_for_key(key)?,
        None => {
            if !matches!(
                (control.state, control.destination_state),
                (AuthorityState::Active, DestinationState::Empty)
                    | (AuthorityState::Inactive, DestinationState::Empty)
                    | (AuthorityState::Inactive, DestinationState::Offered)
            ) {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
    }
    match &control.destination_offer {
        Some(offer) => offer
            .validate_for_destination(key, control.writer_generation)
            .map_err(|_| Error::new("CORRUPT_STATE"))?,
        None if matches!(
            control.destination_state,
            DestinationState::Offered | DestinationState::Staged | DestinationState::ActivePaused
        ) =>
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        None => {}
    }
    match (control.state, control.destination_state) {
        (AuthorityState::Active, DestinationState::Empty)
        | (AuthorityState::Active, DestinationState::ActivePaused)
        | (AuthorityState::Inactive, DestinationState::Empty)
        | (AuthorityState::Inactive, DestinationState::Offered)
        | (AuthorityState::Inactive, DestinationState::Staged)
        | (AuthorityState::Sealing, DestinationState::Empty)
        | (AuthorityState::Sealed, DestinationState::Empty)
        | (AuthorityState::Released, DestinationState::Empty)
        | (AuthorityState::TransferUncertain, DestinationState::Empty)
        | (AuthorityState::TransferUncertain, DestinationState::Offered)
        | (AuthorityState::TransferUncertain, DestinationState::Staged) => Ok(()),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}

fn write_control_connection(connection: &Connection, control: &WriterControl) -> Result<()> {
    let json_text = serde_json::to_string(control).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    connection
        .execute(
            "UPDATE writer_control
             SET json=?1,source_state=?2,destination_state=?3,writer_generation=?4,revision=?5
             WHERE id=0",
            params![
                json_text,
                control.state.as_str(),
                control.destination_state.as_str(),
                control.writer_generation.to_string(),
                control.revision.to_string(),
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn insert_operation(
    connection: &Connection,
    request: &TransitionRequest,
    request_digest: &str,
    phase: TransferPhase,
    writer_generation: u64,
    revision: u64,
    receipt: Option<TransferEvidence>,
) -> Result<()> {
    let request_json =
        String::from_utf8(request.canonical_json()?).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let details_json = String::from_utf8(request.canonical_payload_json()?)
        .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let receipt_json = receipt
        .as_ref()
        .map(canonical_evidence_json)
        .transpose()?
        .map(|bytes| String::from_utf8(bytes).map_err(|_| Error::new("SERIALIZE_ERROR")))
        .transpose()?;
    connection
        .execute(
            "INSERT INTO transfer_operations
             (operation_id,request_digest,phase,writer_generation,revision,details_json,request_json,receipt_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                request.operation_id,
                request_digest,
                phase.as_str(),
                writer_generation.to_string(),
                revision.to_string(),
                details_json,
                request_json,
                receipt_json,
            ],
        )
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    Ok(())
}

fn canonical_evidence_json(evidence: &TransferEvidence) -> Result<Vec<u8>> {
    let value = serde_json::to_value(evidence).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    crate::canonical_json(&value)
}

fn decode_persisted_request(raw: &str) -> Result<TransitionRequest> {
    let value = crate::wire::parse_json_persisted(raw.as_bytes())
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let persisted: PersistedTransitionRequest =
        serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let expected_generation =
        parse_counter(&persisted.expected_generation).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let expected_revision =
        parse_counter(&persisted.expected_revision).map_err(|_| Error::new("CORRUPT_STATE"))?;
    let request = TransitionRequest::build(
        persisted.operation_id,
        expected_generation,
        expected_revision,
        persisted.binding,
        persisted.payload,
    )
    .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let request = if let Some(evidence) = persisted.evidence {
        request
            .with_evidence(evidence)
            .map_err(|_| Error::new("CORRUPT_STATE"))?
    } else {
        request
    };
    if request
        .canonical_json()
        .map_err(|_| Error::new("CORRUPT_STATE"))?
        != raw.as_bytes()
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    Ok(request)
}

fn decode_persisted_receipt(raw: &str) -> Result<TransferEvidence> {
    let value = crate::wire::parse_json_persisted(raw.as_bytes())
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let receipt: TransferEvidence =
        serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_STATE"))?;
    if canonical_evidence_json(&receipt).map_err(|_| Error::new("CORRUPT_STATE"))? != raw.as_bytes()
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    receipt
        .validate_basic()
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    Ok(receipt)
}

fn read_stored_operations(connection: &Connection) -> Result<Vec<StoredOperation>> {
    let mut statement = connection
        .prepare(
            "SELECT operation_id,request_digest,phase,writer_generation,revision,details_json,request_json,receipt_json
             FROM transfer_operations ORDER BY revision,phase,operation_id",
        )
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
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
        .map_err(|_| Error::new("CORRUPT_STATE"))?;
    let mut operations = Vec::new();
    for row in rows {
        let (
            operation_id,
            request_digest,
            phase_text,
            generation_text,
            revision_text,
            details_text,
            request_text,
            receipt_text,
        ) = row.map_err(|_| Error::new("CORRUPT_STATE"))?;
        let phase = TransferPhase::parse(&phase_text)?;
        let writer_generation = parse_counter(&generation_text)?;
        let revision = parse_counter(&revision_text)?;
        let request = decode_persisted_request(&request_text)?;
        if request.operation_id != operation_id {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let details = crate::wire::parse_json_persisted(details_text.as_bytes())
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if crate::canonical_json(&details).map_err(|_| Error::new("CORRUPT_STATE"))?
            != details_text.as_bytes()
            || details != request.payload
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let receipt = receipt_text
            .as_deref()
            .map(decode_persisted_receipt)
            .transpose()?;
        operations.push(StoredOperation {
            record: TransferOperationRecord {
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

fn operations_for_id(connection: &Connection, operation_id: &str) -> Result<Vec<StoredOperation>> {
    Ok(read_stored_operations(connection)?
        .into_iter()
        .filter(|operation| operation.record.operation_id == operation_id)
        .collect())
}

fn read_stored_operation_connection(
    connection: &Connection,
    operation_id: &str,
) -> Result<Option<StoredOperation>> {
    Ok(operations_for_id(connection, operation_id)?
        .into_iter()
        .max_by_key(|operation| operation.record.revision))
}

pub(crate) fn read_operation_connection(
    connection: &Connection,
    operation_id: &str,
) -> Result<Option<TransferOperationRecord>> {
    Ok(read_stored_operation_connection(connection, operation_id)?
        .map(|operation| operation.record))
}

fn pending_stored_operations(connection: &Connection) -> Result<Vec<StoredOperation>> {
    Ok(read_stored_operations(connection)?
        .into_iter()
        .filter(|operation| operation.record.phase == TransferPhase::ActivationPending)
        .collect())
}

fn staged_transfer_grant(connection: &Connection) -> Result<TransferGrant> {
    let staged = read_stored_operations(connection)?
        .into_iter()
        .find(|operation| operation.record.phase == TransferPhase::DestinationStaged)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    match staged.receipt {
        Some(TransferEvidence::TransferGrant(grant)) => Ok(grant),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}

pub(crate) fn latest_operation_for_fence(
    connection: &Connection,
    operation_id: &str,
) -> Result<Option<(TransferPhase, TransferBinding)>> {
    Ok(
        read_stored_operation_connection(connection, operation_id)?.map(|operation| {
            (
                operation.record.phase,
                operation
                    .request
                    .binding
                    .expect("validated operation binding"),
            )
        }),
    )
}

pub(crate) fn pending_bindings_for_fence(
    connection: &Connection,
) -> Result<Vec<(String, TransferBinding)>> {
    Ok(pending_stored_operations(connection)?
        .into_iter()
        .map(|operation| {
            (
                operation.record.operation_id,
                operation
                    .request
                    .binding
                    .expect("validated operation binding"),
            )
        })
        .collect())
}

fn validate_operation_set(
    control: &WriterControl,
    operations: &[StoredOperation],
    key: &AuthorityKey,
) -> Result<()> {
    // Bound the work by the number of rows before inspecting the persisted
    // revision counter.  In particular, never allocate a set from
    // `1..=control.revision` when the counter may be corrupt.
    if operations.len() as u64 != control.revision {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let mut merged_binding: Option<TransferBinding> = None;
    let mut pending: Vec<&StoredOperation> = Vec::new();
    let mut finals: Vec<&StoredOperation> = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        if operation.record.writer_generation != control.writer_generation
            || operation.request.expected_generation != control.writer_generation
            || operation.record.revision != (index as u64).saturating_add(1)
            || operation.record.request_digest
                != operation
                    .request
                    .request_digest()
                    .map_err(|_| Error::new("CORRUPT_STATE"))?
        {
            return Err(Error::new("CORRUPT_STATE"));
        }
        let expected_revision = match operation.record.phase {
            TransferPhase::DestinationActivePaused => {
                let first = operation
                    .request
                    .expected_revision
                    .checked_add(1)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                let second = operation
                    .request
                    .expected_revision
                    .checked_add(2)
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if operation.record.revision == first || operation.record.revision == second {
                    operation.record.revision
                } else {
                    return Err(Error::new("CORRUPT_STATE"));
                }
            }
            _ => operation
                .request
                .expected_revision
                .checked_add(1)
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?,
        };
        if expected_revision != operation.record.revision {
            return Err(Error::new("CORRUPT_STATE"));
        }
        match operation.record.phase {
            TransferPhase::SourceSealing => {
                let binding = operation
                    .request
                    .binding
                    .as_ref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                binding
                    .validate_for_source(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                if !matches!(
                    operation.request.evidence,
                    Some(TransferEvidence::DestinationOffer(_))
                ) || operation.receipt.is_some()
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                merged_binding = Some(match merged_binding {
                    Some(existing) => existing
                        .merge(binding)
                        .map_err(|_| Error::new("CORRUPT_STATE"))?,
                    None => binding.clone(),
                });
            }
            TransferPhase::SourceSealed => {
                let binding = operation
                    .request
                    .binding
                    .as_ref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                binding
                    .validate_for_source(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                let seal = match operation.request.evidence.as_ref() {
                    Some(TransferEvidence::SourceSeal(receipt)) => receipt,
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                let stored_seal = match operation.receipt.as_ref() {
                    Some(TransferEvidence::SourceSeal(receipt)) => receipt,
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                if seal != stored_seal
                    || seal.source_sealing_operation_id.is_empty()
                    || seal
                        .validate_for(key, &seal.source_sealing_operation_id, binding)
                        .is_err()
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                let matching_sealing = operations.iter().find(|candidate| {
                    candidate.record.phase == TransferPhase::SourceSealing
                        && candidate.record.operation_id == seal.source_sealing_operation_id
                        && candidate
                            .request
                            .binding
                            .as_ref()
                            .is_some_and(|candidate_binding| {
                                candidate_binding.same_identity(binding)
                            })
                });
                if matching_sealing.is_none() {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                let sealed_binding = binding
                    .clone()
                    .with_sealed_evidence(
                        seal.sealed_head,
                        seal.semantic_state_hash.clone(),
                        seal.history_hash.clone(),
                        seal.bundle_digest.clone(),
                    )
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                merged_binding = Some(match merged_binding {
                    Some(existing) => existing
                        .merge(&sealed_binding)
                        .map_err(|_| Error::new("CORRUPT_STATE"))?,
                    None => sealed_binding,
                });
            }
            TransferPhase::SourceReleased => {
                let binding = operation
                    .request
                    .binding
                    .as_ref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                binding
                    .validate_for_source(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                let receipt = match operation.receipt.as_ref() {
                    Some(TransferEvidence::Release(receipt)) => receipt,
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                if !matches!(
                    operation.request.evidence,
                    Some(TransferEvidence::Release(_))
                ) || merged_binding
                    .as_ref()
                    .is_none_or(|current| receipt.validate_for_source(key, current).is_err())
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                if let Some(existing) = &merged_binding {
                    if existing.merge(binding).is_err() {
                        return Err(Error::new("CORRUPT_STATE"));
                    }
                }
            }
            TransferPhase::DestinationOffered => {
                if operation.request.binding.is_some() || operation.receipt.is_some() {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                let offer = match operation.request.evidence.as_ref() {
                    Some(TransferEvidence::DestinationOffer(offer)) => offer,
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                offer
                    .validate_for_destination(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
            }
            TransferPhase::DestinationStaged => {
                let binding = operation
                    .request
                    .binding
                    .as_ref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                binding
                    .validate_for_destination(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                let grant = match operation.request.evidence.as_ref() {
                    Some(TransferEvidence::TransferGrant(grant)) => grant,
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                if !grant.binding.same_identity(binding)
                    || !matches!(operation.receipt, Some(TransferEvidence::TransferGrant(_)))
                    || operation.receipt.as_ref()
                        != Some(&TransferEvidence::TransferGrant(grant.clone()))
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                grant
                    .validate_for_destination(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                merged_binding = Some(grant.binding.clone());
            }
            TransferPhase::ActivationPending => {
                let binding = operation
                    .request
                    .binding
                    .as_ref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                binding
                    .validate_for_destination(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                let grant = match operation.request.evidence.as_ref() {
                    Some(TransferEvidence::ActivationPending { grant, .. }) => grant,
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                if !grant.binding.same_identity(binding) || operation.receipt.is_some() {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                let staged_grant = operations
                    .iter()
                    .find(|candidate| candidate.record.phase == TransferPhase::DestinationStaged)
                    .and_then(|candidate| match candidate.receipt.as_ref() {
                        Some(TransferEvidence::TransferGrant(grant)) => Some(grant),
                        _ => None,
                    })
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if grant != staged_grant
                    || grant
                        .validate_for_destination(key, control.writer_generation)
                        .is_err()
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                if merged_binding
                    .as_ref()
                    .is_none_or(|current| !current.same_identity(&grant.binding))
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                pending.push(operation);
            }
            TransferPhase::DestinationActivePaused => {
                let binding = operation
                    .request
                    .binding
                    .as_ref()
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                binding
                    .validate_for_destination(key, control.writer_generation)
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                let receipt = match operation.receipt.as_ref() {
                    Some(TransferEvidence::Activation(receipt)) => receipt,
                    _ => return Err(Error::new("CORRUPT_STATE")),
                };
                let validation_binding = pending
                    .iter()
                    .find(|candidate| {
                        candidate.record.operation_id == operation.record.operation_id
                    })
                    .and_then(|candidate| match candidate.request.evidence.as_ref() {
                        Some(TransferEvidence::ActivationPending { grant, .. }) => {
                            Some(&grant.binding)
                        }
                        _ => None,
                    })
                    .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
                if !matches!(
                    operation.request.evidence,
                    Some(TransferEvidence::Activation(_))
                        | Some(TransferEvidence::ActivationPending { .. })
                ) || receipt
                    .validate_for(key, &operation.record.operation_id, validation_binding)
                    .is_err()
                {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                let receipt_binding = validation_binding
                    .clone()
                    .with_sealed_evidence(
                        receipt.sealed_head,
                        receipt.semantic_state_hash.clone(),
                        receipt.history_hash.clone(),
                        receipt.bundle_digest.clone(),
                    )
                    .map_err(|_| Error::new("CORRUPT_STATE"))?;
                merged_binding = Some(
                    merged_binding
                        .take()
                        .ok_or_else(|| Error::new("CORRUPT_STATE"))?
                        .merge(&receipt_binding)
                        .map_err(|_| Error::new("CORRUPT_STATE"))?,
                );
                finals.push(operation);
            }
            TransferPhase::TransferUncertain => {
                if operation.receipt.is_some() {
                    return Err(Error::new("CORRUPT_STATE"));
                }
                if let Some(binding) = operation.request.binding.as_ref() {
                    binding
                        .validate_for_key(key)
                        .map_err(|_| Error::new("CORRUPT_STATE"))?;
                    merged_binding = Some(match merged_binding {
                        Some(existing) => existing
                            .merge(binding)
                            .map_err(|_| Error::new("CORRUPT_STATE"))?,
                        None => binding.clone(),
                    });
                }
            }
        }
    }
    if pending.len() > 1 {
        return Err(Error::new("CORRUPT_STATE"));
    }
    for final_operation in &finals {
        let matching_pending = pending.iter().find(|candidate| {
            candidate.record.operation_id == final_operation.record.operation_id
                && (candidate.record.revision == final_operation.request.expected_revision
                    || candidate.record.revision
                        == final_operation.request.expected_revision.saturating_add(1))
                && candidate.request.binding == final_operation.request.binding
                && candidate.request == final_operation.request
                && candidate.record.request_digest == final_operation.record.request_digest
        });
        if matching_pending.is_none() {
            return Err(Error::new("CORRUPT_STATE"));
        }
    }
    if finals.len() > 1 {
        return Err(Error::new("CORRUPT_STATE"));
    }
    validate_phase_sequence(operations, control)?;
    if control.transfer_binding != merged_binding {
        return Err(Error::new("CORRUPT_STATE"));
    }
    match (control.state, control.destination_state) {
        (AuthorityState::Active, DestinationState::Empty) => {
            if !operations.is_empty() {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        (AuthorityState::Inactive, DestinationState::Empty) => {
            if !operations.is_empty() {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        (AuthorityState::Inactive, DestinationState::Offered) => {
            if pending.len() != 0 || finals.len() != 0 {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        (AuthorityState::Inactive, DestinationState::Staged) => {
            if finals.len() != 0 {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        (AuthorityState::Active, DestinationState::ActivePaused) => {
            if finals.len() != 1 || pending.len() != 1 {
                return Err(Error::new("CORRUPT_STATE"));
            }
        }
        (AuthorityState::Sealing, DestinationState::Empty)
        | (AuthorityState::Sealed, DestinationState::Empty)
        | (AuthorityState::Released, DestinationState::Empty)
        | (AuthorityState::TransferUncertain, _) => {}
        _ => return Err(Error::new("CORRUPT_STATE")),
    }
    Ok(())
}

fn validate_phase_sequence(operations: &[StoredOperation], control: &WriterControl) -> Result<()> {
    if operations.is_empty() {
        return if matches!(
            (control.state, control.destination_state),
            (AuthorityState::Active, DestinationState::Empty)
                | (AuthorityState::Inactive, DestinationState::Empty)
        ) {
            Ok(())
        } else {
            Err(Error::new("CORRUPT_STATE"))
        };
    }
    let phases: Vec<TransferPhase> = operations
        .iter()
        .map(|operation| operation.record.phase)
        .collect();
    let uncertain_count = phases
        .iter()
        .filter(|phase| **phase == TransferPhase::TransferUncertain)
        .count();
    if uncertain_count > 1
        || phases
            .iter()
            .position(|phase| *phase == TransferPhase::TransferUncertain)
            .is_some_and(|position| position + 1 != phases.len())
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    let non_uncertain: Vec<TransferPhase> = phases
        .iter()
        .copied()
        .filter(|phase| *phase != TransferPhase::TransferUncertain)
        .collect();
    let source: Vec<TransferPhase> = non_uncertain
        .iter()
        .copied()
        .filter(|phase| {
            matches!(
                phase,
                TransferPhase::SourceSealing
                    | TransferPhase::SourceSealed
                    | TransferPhase::SourceReleased
            )
        })
        .collect();
    let destination: Vec<TransferPhase> = non_uncertain
        .iter()
        .copied()
        .filter(|phase| {
            matches!(
                phase,
                TransferPhase::DestinationOffered
                    | TransferPhase::DestinationStaged
                    | TransferPhase::ActivationPending
                    | TransferPhase::DestinationActivePaused
            )
        })
        .collect();
    if !source.is_empty() && !destination.is_empty() {
        return Err(Error::new("CORRUPT_STATE"));
    }
    if !source.is_empty()
        && source
            != [
                TransferPhase::SourceSealing,
                TransferPhase::SourceSealed,
                TransferPhase::SourceReleased,
            ][..source.len()]
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    if !destination.is_empty()
        && destination
            != [
                TransferPhase::DestinationOffered,
                TransferPhase::DestinationStaged,
                TransferPhase::ActivationPending,
                TransferPhase::DestinationActivePaused,
            ][..destination.len()]
    {
        return Err(Error::new("CORRUPT_STATE"));
    }
    match (
        control.state,
        control.destination_state,
        phases.last().copied(),
    ) {
        (AuthorityState::TransferUncertain, _, Some(TransferPhase::TransferUncertain)) => Ok(()),
        (AuthorityState::Sealing, DestinationState::Empty, Some(TransferPhase::SourceSealing))
        | (AuthorityState::Sealed, DestinationState::Empty, Some(TransferPhase::SourceSealed))
        | (
            AuthorityState::Released,
            DestinationState::Empty,
            Some(TransferPhase::SourceReleased),
        )
        | (
            AuthorityState::Inactive,
            DestinationState::Offered,
            Some(TransferPhase::DestinationOffered),
        )
        | (
            AuthorityState::Inactive,
            DestinationState::Staged,
            Some(TransferPhase::DestinationStaged),
        )
        | (
            AuthorityState::Inactive,
            DestinationState::Staged,
            Some(TransferPhase::ActivationPending),
        )
        | (
            AuthorityState::Active,
            DestinationState::ActivePaused,
            Some(TransferPhase::DestinationActivePaused),
        ) => Ok(()),
        _ => Err(Error::new("CORRUPT_STATE")),
    }
}

fn receipt_from_record(record: &TransferOperationRecord) -> TransitionReceipt {
    TransitionReceipt {
        operation_id: record.operation_id.clone(),
        request_digest: record.request_digest.clone(),
        phase: record.phase,
        writer_generation: record.writer_generation,
        revision: record.revision,
    }
}

fn parse_counter(value: &str) -> Result<u64> {
    crate::parse_counter(value)
}

pub(crate) fn rollback(connection: &Connection) {
    let _ = connection.execute_batch("ROLLBACK");
}
