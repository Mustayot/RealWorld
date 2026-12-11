use super::{
    BundleImportError, RegistryOperationSnapshot, RegistrySnapshot,
    read_registry_operations_connection, read_registry_snapshot, read_registry_snapshot_connection,
    registry_family,
};
use crate::authority_fence::ActivationAdmissionLocks;
use crate::{AuthorityRegistry, AuthorityState, DestinationOffer, TransferGrant, WriterControl};
use rusqlite::Connection;
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum RegistrySide {
    Source,
    Destination,
}

use RegistrySide::{Destination, Source};

pub(super) enum StagedVerificationReads<'a> {
    Fresh {
        source: &'a AuthorityRegistry,
        destination: &'a AuthorityRegistry,
    },
    Reserved(&'a ReservedStageReads<'a>),
}

/// A checked registry pair and the live reservation used by every guarded read.
pub(super) struct ReservedStageReads<'a> {
    source: &'a AuthorityRegistry,
    destination: &'a AuthorityRegistry,
    locks: &'a ActivationAdmissionLocks,
    journals: &'a registry_family::JournalPins,
}

pub(super) struct PublicationReads<'a> {
    reserved: &'a ReservedStageReads<'a>,
    source_control: WriterControl,
    destination: RegistrySnapshot,
}

impl<'a> ReservedStageReads<'a> {
    pub(super) fn new(
        source: &'a AuthorityRegistry,
        destination: &'a AuthorityRegistry,
        locks: &'a ActivationAdmissionLocks,
        journals: &'a registry_family::JournalPins,
    ) -> Result<Self, BundleImportError> {
        if !locks.matches_registries(source, destination) {
            return Err(BundleImportError::new("TRANSFER_MISMATCH"));
        }
        Ok(Self {
            source,
            destination,
            locks,
            journals,
        })
    }

    fn registry(&self, side: RegistrySide) -> &AuthorityRegistry {
        match side {
            Source => self.source,
            Destination => self.destination,
        }
    }

    fn connection(&self, side: RegistrySide) -> &Connection {
        match side {
            Source => self.locks.source_connection(),
            Destination => self.locks.destination_connection(),
        }
    }

    pub(super) fn control(&self, side: RegistrySide) -> Result<WriterControl, BundleImportError> {
        crate::authority_registry::read_control_connection(
            self.connection(side),
            self.registry(side).key(),
        )
        .map_err(|error| BundleImportError::new(error.code()))
    }

    pub(super) fn destination_operations(
        &self,
    ) -> Result<Vec<RegistryOperationSnapshot>, BundleImportError> {
        read_registry_operations_connection(self.connection(Destination))
    }

    pub(super) fn capture_publication(&self) -> Result<PublicationReads<'_>, BundleImportError> {
        let source_control = self.control(Source)?;
        let control = self.control(Destination)?;
        if source_control.state == AuthorityState::TransferUncertain
            || control.state == AuthorityState::TransferUncertain
        {
            return Err(BundleImportError::new("TRANSFER_UNCERTAIN"));
        }
        let operations = self.destination_operations()?;
        Ok(PublicationReads {
            reserved: self,
            source_control,
            destination: RegistrySnapshot {
                control,
                operations,
            },
        })
    }
}

impl PublicationReads<'_> {
    pub(super) fn source_control(&self) -> &WriterControl {
        &self.source_control
    }

    pub(super) fn destination_snapshot(&self) -> &RegistrySnapshot {
        &self.destination
    }

    pub(super) fn staged(&self) -> StagedVerificationReads<'_> {
        StagedVerificationReads::Reserved(self.reserved)
    }
}

impl StagedVerificationReads<'_> {
    pub(super) fn registry(&self, side: RegistrySide) -> &AuthorityRegistry {
        match self {
            Self::Fresh {
                source,
                destination,
            } => match side {
                Source => source,
                Destination => destination,
            },
            Self::Reserved(reserved) => reserved.registry(side),
        }
    }

    pub(super) fn snapshot(
        &self,
        side: RegistrySide,
    ) -> Result<RegistrySnapshot, BundleImportError> {
        let registry = self.registry(side);
        match self {
            Self::Fresh { .. } => read_registry_snapshot(registry),
            Self::Reserved(reserved) => {
                read_registry_snapshot_connection(reserved.connection(side), registry.key())
            }
        }
    }

    pub(super) fn family_sha256(&self, side: RegistrySide) -> Result<String, BundleImportError> {
        let path = self.registry(side).path();
        match self {
            Self::Fresh { .. } => registry_family::fresh_sha256(path),
            Self::Reserved(reserved) => registry_family::reserved_sha256(
                path,
                reserved.connection(side),
                reserved.journals,
                side,
            ),
        }
    }

    pub(super) fn prove_grant(
        &self,
        source_db: &Path,
        candidate_dir: &Path,
        source_sealing_operation_id: &str,
        source_sealed_operation_id: &str,
        offer: &DestinationOffer,
    ) -> Result<TransferGrant, BundleImportError> {
        let source = self.registry(Source);
        match self {
            Self::Fresh { .. } => crate::bundle::issue_managed_transfer_grant_verified(
                source_db,
                candidate_dir,
                source,
                source_sealing_operation_id,
                source_sealed_operation_id,
                offer.clone(),
            ),
            Self::Reserved(reserved) => {
                crate::bundle::issue_managed_transfer_grant_verified_reserved_source(
                    source_db,
                    candidate_dir,
                    source,
                    &reserved.locks.source_guard(),
                    source_sealing_operation_id,
                    source_sealed_operation_id,
                    offer.clone(),
                )
            }
        }
        .map_err(|error| BundleImportError::new(error.code()))
    }
}
