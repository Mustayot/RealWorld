use crate::{
    Error, Result,
    authority_registry::{
        AuthorityKey, AuthorityRegistry, AuthorityState, DestinationState, FencePurpose,
        TransferPhase, WriterControl, configure_existing, latest_operation_for_fence,
        pending_bindings_for_fence, preflight_existing_authority_registry, read_control_connection,
        rollback, validate_existing_connection,
    },
};
use rusqlite::{Connection, OpenFlags};
use std::{fmt, fs, marker::PhantomData, path::PathBuf};

pub struct AuthorityFence {
    conn: Option<Connection>,
    key: AuthorityKey,
    purpose: FencePurpose,
    operation_id: Option<String>,
}

pub struct AuthorityToken<'a> {
    generation: u64,
    purpose: FencePurpose,
    _fence: PhantomData<&'a AuthorityFence>,
}

pub(crate) struct ActivationAdmissionLocks {
    source: AdmissionLockedRegistry,
    destination: AdmissionLockedRegistry,
}

struct AdmissionLockedRegistry {
    connection: Option<Connection>,
    key: AuthorityKey,
    path: PathBuf,
}

pub(crate) struct AdmissionSourceGuard<'a> {
    connection: &'a Connection,
    key: &'a AuthorityKey,
}

impl fmt::Debug for AuthorityFence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthorityFence")
            .field("key", &self.key)
            .field("purpose", &self.purpose)
            .field("operation_id", &self.operation_id)
            .field("held", &self.conn.is_some())
            .finish()
    }
}

impl<'a> fmt::Debug for AuthorityToken<'a> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthorityToken")
            .field("generation", &self.generation)
            .field("purpose", &self.purpose)
            .finish()
    }
}

impl ActivationAdmissionLocks {
    pub(crate) fn acquire(
        source_registry: &AuthorityRegistry,
        destination_registry: &AuthorityRegistry,
    ) -> Result<Self> {
        let root = canonical_admission_root(source_registry.root())?;
        if canonical_admission_root(destination_registry.root())? != root
            || source_registry.key() == destination_registry.key()
            || source_registry.key().world_id() != destination_registry.key().world_id()
            || source_registry.key().branch_id() != destination_registry.key().branch_id()
        {
            return Err(Error::new("UNSUPPORTED_AUTHORITY_SCOPE"));
        }

        let mut ordered = [source_registry, destination_registry];
        ordered.sort_by_key(|registry| registry.key().sort_key());
        let first = AdmissionLockedRegistry::acquire(ordered[0])?;
        let second = match AdmissionLockedRegistry::acquire(ordered[1]) {
            Ok(locked) => locked,
            Err(error) => {
                drop(first);
                return Err(error);
            }
        };
        if ordered[0].key() == source_registry.key() {
            Ok(Self {
                source: first,
                destination: second,
            })
        } else {
            Ok(Self {
                source: second,
                destination: first,
            })
        }
    }

    pub(crate) fn matches_registries(
        &self,
        source: &AuthorityRegistry,
        destination: &AuthorityRegistry,
    ) -> bool {
        self.source.key == *source.key()
            && self.source.path == source.path()
            && self.destination.key == *destination.key()
            && self.destination.path == destination.path()
    }

    pub(crate) fn source_guard(&self) -> AdmissionSourceGuard<'_> {
        AdmissionSourceGuard {
            connection: self
                .source
                .connection
                .as_ref()
                .expect("live source admission lock"),
            key: &self.source.key,
        }
    }

    pub(crate) fn source_connection(&self) -> &Connection {
        self.source
            .connection
            .as_ref()
            .expect("live source admission lock")
    }

    pub(crate) fn destination_connection(&self) -> &Connection {
        self.destination
            .connection
            .as_ref()
            .expect("live destination admission lock")
    }

    pub(crate) fn commit_destination(mut self) -> Result<()> {
        let destination = self
            .destination
            .connection
            .take()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        if destination.execute_batch("COMMIT").is_err() {
            let _ = destination.execute_batch("ROLLBACK");
            return Err(Error::new("STORAGE_ERROR"));
        }
        let source = self
            .source
            .connection
            .take()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        source
            .execute_batch("ROLLBACK")
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }

    pub(crate) fn commit_source(mut self) -> Result<()> {
        let source = self
            .source
            .connection
            .take()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        if source.execute_batch("COMMIT").is_err() {
            let _ = source.execute_batch("ROLLBACK");
            return Err(Error::new("STORAGE_ERROR"));
        }
        let destination = self
            .destination
            .connection
            .take()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        destination
            .execute_batch("ROLLBACK")
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }
}

impl AdmissionSourceGuard<'_> {
    pub(crate) fn connection(&self) -> &Connection {
        self.connection
    }

    pub(crate) fn key(&self) -> &AuthorityKey {
        self.key
    }
}

impl AdmissionLockedRegistry {
    fn acquire(registry: &AuthorityRegistry) -> Result<Self> {
        let _ = AuthorityRegistry::open_existing(registry.root(), registry.key().clone())?;
        preflight_existing_authority_registry(registry.path())?;
        let connection =
            Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        configure_existing(&connection)?;
        connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|_| Error::new("REGISTRY_BUSY"))?;
        if let Err(error) = validate_existing_connection(&connection, registry.key()) {
            rollback(&connection);
            return Err(error);
        }
        Ok(Self {
            connection: Some(connection),
            key: registry.key().clone(),
            path: registry.path().to_path_buf(),
        })
    }
}

impl Drop for AdmissionLockedRegistry {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            let _ = connection.execute_batch("ROLLBACK");
        }
    }
}

fn canonical_admission_root(root: &std::path::Path) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(root).map_err(|_| Error::new("AUTHORITY_MISSING"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(Error::new("UNSUPPORTED_AUTHORITY_SCOPE"));
    }
    fs::canonicalize(root).map_err(|_| Error::new("UNSUPPORTED_AUTHORITY_SCOPE"))
}

impl AuthorityRegistry {
    pub fn acquire_fence(&self, purpose: FencePurpose) -> Result<AuthorityFence> {
        AuthorityFence::acquire(self, purpose, None)
    }

    pub fn acquire_activation_fence(&self, operation_id: &str) -> Result<AuthorityFence> {
        AuthorityFence::acquire(self, FencePurpose::Activation, Some(operation_id))
    }

    pub fn acquire_seal_fence(&self, operation_id: &str) -> Result<AuthorityFence> {
        AuthorityFence::acquire(self, FencePurpose::SealPause, Some(operation_id))
    }

    pub fn acquire_recovery_fence(&self, operation_id: &str) -> Result<AuthorityFence> {
        AuthorityFence::acquire(self, FencePurpose::Recovery, Some(operation_id))
    }
}

impl AuthorityFence {
    fn acquire(
        registry: &AuthorityRegistry,
        purpose: FencePurpose,
        operation_id: Option<&str>,
    ) -> Result<Self> {
        if purpose != FencePurpose::OrdinaryCommit {
            let Some(operation_id) = operation_id else {
                return Err(Error::new("REGISTRY_STATE"));
            };
            if !valid_operation_id(operation_id) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        let _ = AuthorityRegistry::open_existing(registry.root(), registry.key().clone())?;
        preflight_existing_authority_registry(registry.path())?;
        let connection =
            Connection::open_with_flags(registry.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
        configure_existing(&connection)?;
        connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|_| Error::new("REGISTRY_BUSY"))?;
        if let Err(error) = validate_existing_connection(&connection, registry.key()) {
            rollback(&connection);
            return Err(error);
        }
        let control = match read_control_connection(&connection, registry.key()) {
            Ok(control) => control,
            Err(error) => {
                rollback(&connection);
                return Err(error);
            }
        };
        if let Err(error) =
            validate_purpose(&connection, registry.key(), &control, purpose, operation_id)
        {
            rollback(&connection);
            return Err(error);
        }
        Ok(Self {
            conn: Some(connection),
            key: registry.key().clone(),
            purpose,
            operation_id: operation_id.map(str::to_owned),
        })
    }

    pub fn authorize(
        &self,
        expected_generation: u64,
        purpose: FencePurpose,
    ) -> Result<AuthorityToken<'_>> {
        let connection = self
            .conn
            .as_ref()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        if self.purpose != purpose {
            return Err(Error::new("REGISTRY_STATE"));
        }
        let control = read_control_connection(connection, &self.key)?;
        if control.writer_generation != expected_generation {
            return Err(Error::new("STALE_EPOCH"));
        }
        validate_purpose(
            connection,
            &self.key,
            &control,
            purpose,
            self.operation_id.as_deref(),
        )?;
        Ok(AuthorityToken {
            generation: control.writer_generation,
            purpose,
            _fence: PhantomData,
        })
    }

    pub fn key(&self) -> &AuthorityKey {
        &self.key
    }

    pub fn purpose(&self) -> FencePurpose {
        self.purpose
    }

    pub fn release(mut self) -> Result<()> {
        let connection = self
            .conn
            .take()
            .ok_or_else(|| Error::new("STORAGE_ERROR"))?;
        connection
            .execute_batch("ROLLBACK")
            .map_err(|_| Error::new("STORAGE_ERROR"))
    }
}

impl Drop for AuthorityFence {
    fn drop(&mut self) {
        if let Some(connection) = self.conn.take() {
            let _ = connection.execute_batch("ROLLBACK");
        }
    }
}

pub fn acquire_fences(
    registries: &[&AuthorityRegistry],
    purpose: FencePurpose,
) -> Result<Vec<AuthorityFence>> {
    let mut ordered = registries.to_vec();
    ordered.sort_by_key(|registry| registry.key().sort_key());
    for pair in ordered.windows(2) {
        if pair[0].key() == pair[1].key() {
            return Err(Error::new("WRITER_CONFLICT"));
        }
    }
    let mut fences = Vec::with_capacity(ordered.len());
    for registry in ordered {
        fences.push(registry.acquire_fence(purpose)?);
    }
    Ok(fences)
}

fn validate_purpose(
    connection: &Connection,
    key: &AuthorityKey,
    control: &WriterControl,
    purpose: FencePurpose,
    operation_id: Option<&str>,
) -> Result<()> {
    if control.state == AuthorityState::TransferUncertain {
        return Err(Error::new("TRANSFER_UNCERTAIN"));
    }
    match purpose {
        FencePurpose::OrdinaryCommit if control.state == AuthorityState::Active => Ok(()),
        FencePurpose::SealPause if control.state == AuthorityState::Sealing => {
            validate_bound_operation(
                connection,
                key,
                control,
                operation_id,
                TransferPhase::SourceSealing,
            )
        }
        FencePurpose::Activation
            if control.state == AuthorityState::Inactive
                && control.destination_state == DestinationState::Staged =>
        {
            let Some(operation_id) = operation_id else {
                return Err(Error::new("REGISTRY_STATE"));
            };
            let pending = pending_bindings_for_fence(connection)?;
            if pending.len() != 1 || pending[0].0 != operation_id {
                return Err(Error::new("REGISTRY_STATE"));
            }
            let control_binding = control
                .transfer_binding
                .as_ref()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            if !control_binding.same_identity(&pending[0].1) {
                return Err(Error::new("TRANSFER_MISMATCH"));
            }
            Ok(())
        }
        FencePurpose::Recovery
            if matches!(
                control.state,
                AuthorityState::Sealing | AuthorityState::Sealed
            ) =>
        {
            let phase = if control.state == AuthorityState::Sealing {
                TransferPhase::SourceSealing
            } else {
                TransferPhase::SourceSealed
            };
            validate_bound_operation(connection, key, control, operation_id, phase)
        }
        _ => Err(Error::new("REGISTRY_STATE")),
    }
}

fn validate_bound_operation(
    connection: &Connection,
    key: &AuthorityKey,
    control: &WriterControl,
    operation_id: Option<&str>,
    expected_phase: TransferPhase,
) -> Result<()> {
    let Some(operation_id) = operation_id else {
        return Err(Error::new("REGISTRY_STATE"));
    };
    let Some((phase, binding)) = latest_operation_for_fence(connection, operation_id)? else {
        return Err(Error::new("REGISTRY_STATE"));
    };
    if phase != expected_phase {
        return Err(Error::new("REGISTRY_STATE"));
    }
    binding.validate_for_fence_key(key)?;
    let control_binding = control
        .transfer_binding
        .as_ref()
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    if !control_binding.same_identity(&binding) {
        return Err(Error::new("TRANSFER_MISMATCH"));
    }
    Ok(())
}

fn valid_operation_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}
