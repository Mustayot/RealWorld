use super::BundleImportError;
use super::staged_verification_reads::RegistrySide;
use rusqlite::Connection;
#[cfg(unix)]
use rusqlite::{OpenFlags, ffi};
use sha2::{Digest, Sha256};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(super) fn fresh_sha256(path: &Path) -> Result<String, BundleImportError> {
    family_sha256(path, |member, _, _| {
        fs::read(member).map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))
    })
}

/// Pin only journals already present before either writer reservation. On Unix,
/// keeping the handles outside (and longer-lived than) both reservations avoids
/// opening or closing a descriptor on a locked registry inode during hashing.
pub(super) struct JournalPins {
    #[cfg(unix)]
    pins: [Option<ColdJournal>; 2],
}

impl JournalPins {
    pub(super) fn capture(source: &Path, destination: &Path) -> Self {
        #[cfg(unix)]
        {
            let registries = [source, destination];
            Self {
                pins: registries.map(|path| ColdJournal::pin(path, &registries)),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (source, destination);
            Self {}
        }
    }
}

#[cfg(unix)]
struct ColdJournal {
    file: Connection,
    identity: fs::Metadata,
}

#[cfg(unix)]
impl ColdJournal {
    fn pin(registry: &Path, pair: &[&Path; 2]) -> Option<Self> {
        let mut name = registry.as_os_str().to_owned();
        name.push("-journal");
        let path = Path::new(&name);
        let identity = fs::symlink_metadata(path).ok()?;
        if !identity.is_file() || identity.nlink() != 1 {
            return None;
        }
        for registry in pair {
            let authority = fs::symlink_metadata(registry).ok()?;
            if (authority.dev(), authority.ino()) == (identity.dev(), identity.ino()) {
                return None;
            }
        }
        // A read-only SQLite VFS main-file handle participates in the Unix VFS's
        // inode accounting. No SQL or journal recovery is performed on this
        // handle; it only supplies raw xRead and a handle-to-path binding check.
        let file = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .ok()?;
        let pinned = Self { file, identity };
        pinned.bound_to(path).then_some(pinned)
    }

    fn bound_to(&self, path: &Path) -> bool {
        let Ok(now) = fs::symlink_metadata(path) else {
            return false;
        };
        let old = &self.identity;
        now.is_file()
            && now.nlink() == 1
            && (now.dev(), now.ino(), now.len()) == (old.dev(), old.ino(), old.len())
            && (now.mtime(), now.mtime_nsec()) == (old.mtime(), old.mtime_nsec())
            && (now.ctime(), now.ctime_nsec()) == (old.ctime(), old.ctime_nsec())
            && sqlite_main_has_moved(&self.file) == Some(false)
    }

    fn read(&self, path: &Path, len: u64, registry: &Connection) -> Option<Vec<u8>> {
        if !self.bound_to(path) {
            return None;
        }
        let bytes = sqlite_file_bytes(sqlite_main_file(&self.file)?, len)?;
        // DELETE/FULL writes an unsynced rollback header with zero magic and
        // zero record count. SQLite ignores it when recovering a crashed writer.
        // Do not interpret a hot, truncated, or otherwise unknown sidecar here.
        let registry_page: u32 = registry
            .pragma_query_value(None, "page_size", |row| row.get(0))
            .ok()?;
        let registry_pages: u32 = registry
            .pragma_query_value(None, "page_count", |row| row.get(0))
            .ok()?;
        if !matches_unsynced_records(&bytes, registry_page, registry_pages) || !self.bound_to(path)
        {
            return None;
        }
        Some(bytes)
    }
}

/// Recognize only a complete first, unsynced segment from the bundled SQLite
/// rollback pager. This is a format/integrity check, not proof of authorship.
#[cfg(unix)]
fn matches_unsynced_records(bytes: &[u8], page: u32, pages: u32) -> bool {
    let Some(header) = bytes.get(..28) else {
        return false;
    };
    let word = |b: &[u8]| u32::from_be_bytes(b.try_into().expect("four-byte journal word"));
    let sector = word(&header[20..24]);
    if header[..12] != [0; 12]
        || pages == 0
        || word(&header[16..20]) != pages
        || word(&header[24..28]) != page
        || !sector.is_power_of_two()
        || !(32..=65536).contains(&sector)
        || !page.is_power_of_two()
        || !(512..=65536).contains(&page)
    {
        return false;
    }
    let Some(records) = bytes.get(sector as usize..) else {
        return false;
    };
    let record_len = page as usize + 8;
    if records.is_empty() || !records.len().is_multiple_of(record_len) {
        return false;
    }
    let seed = word(&header[12..16]);
    // SQLite reserves the page containing its one-GiB pending lock byte.
    let lock_page = 0x4000_0000 / page + 1;
    records.chunks_exact(record_len).all(|record| {
        let number = word(&record[..4]);
        if number == 0 || number > pages || number == lock_page {
            return false;
        }
        let data = &record[4..4 + page as usize];
        let mut sum = seed;
        let mut i = data.len();
        // pager_cksum samples offsets pageSize - 200, -400, ... strictly above zero.
        // Unchecked bytes are still included in the existing family SHA-256.
        while i > 200 {
            i -= 200;
            sum = sum.wrapping_add(u32::from(data[i]));
        }
        sum == word(&record[4 + data.len()..])
    })
}

/// Before the first write on the reserved connection, the on-disk bytes are
/// the committed image an ordinary reader sees. On Unix, closing a separate
/// descriptor would release the process's POSIX locks on that inode. Read
/// through SQLite's file objects, using only descriptor-free path metadata.
/// The connection is borrowed throughout and is not Sync, so no concurrent
/// operation can close or mutate those objects while they are being read.
#[cfg(unix)]
pub(super) fn reserved_sha256(
    path: &Path,
    connection: &Connection,
    pins: &JournalPins,
    side: RegistrySide,
) -> Result<String, BundleImportError> {
    let journal = &pins.pins[match side {
        RegistrySide::Source => 0,
        RegistrySide::Destination => 1,
    }];
    family_sha256(path, |member, suffix, stat_len| {
        read_reserved_member(connection, member, suffix, stat_len, journal.as_ref())
    })
}

/// On Windows a transient read cannot release another handle's locks.
#[cfg(not(unix))]
pub(super) fn reserved_sha256(
    path: &Path,
    _connection: &Connection,
    _pins: &JournalPins,
    _side: RegistrySide,
) -> Result<String, BundleImportError> {
    fresh_sha256(path)
}

/// Hash the same ordered family members and absence markers in both modes.
fn family_sha256(
    path: &Path,
    mut read_member: impl FnMut(&Path, &str, u64) -> Result<Vec<u8>, BundleImportError>,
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
        let member_bytes = read_member(&member, suffix, metadata.len())?;
        bytes.extend_from_slice(&member_bytes);
        bytes.push(0);
    }
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

/// Check the binding before and after reading, including same-size replacements.
/// An inactive cold journal needs a verifiable pre-reservation pin. Authority
/// preflight rejects WAL and shared memory; neither is supported here.
#[cfg(unix)]
fn read_reserved_member(
    connection: &Connection,
    member: &Path,
    suffix: &str,
    stat_len: u64,
    pin: Option<&ColdJournal>,
) -> Result<Vec<u8>, BundleImportError> {
    if sqlite_main_has_moved(connection) != Some(false) {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    let bytes = match suffix {
        "" => sqlite_main_file(connection).and_then(|file| sqlite_file_bytes(file, stat_len)),
        "-journal" => sqlite_journal_file(connection).and_then(|file| {
            // SAFETY: the parent connection owns the journal object and is
            // immutably borrowed throughout this synchronous check.
            if unsafe { (*file).pMethods.is_null() } {
                pin.and_then(|journal| journal.read(member, stat_len, connection))
            } else {
                sqlite_file_bytes(file, stat_len)
            }
        }),
        _ => None,
    }
    .ok_or_else(|| BundleImportError::new("MANAGED_PREPARE_INVALID"))?;
    if sqlite_main_has_moved(connection) != Some(false) {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    Ok(bytes)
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
/// call, so the connection borrow bounds its lifetime. The connection cannot be
/// used concurrently while the file pointer is live.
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
