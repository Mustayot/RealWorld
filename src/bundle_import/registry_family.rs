use super::BundleImportError;
use rusqlite::Connection;
#[cfg(unix)]
use rusqlite::ffi;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn fresh_sha256(path: &Path) -> Result<String, BundleImportError> {
    family_sha256(path, |member, _, _| {
        fs::read(member).map_err(|_| BundleImportError::new("MANAGED_PREPARE_INVALID"))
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
) -> Result<String, BundleImportError> {
    family_sha256(path, |_, suffix, stat_len| {
        read_reserved_member(connection, suffix, stat_len)
    })
}

/// On Windows a transient read cannot release another handle's locks.
#[cfg(not(unix))]
pub(super) fn reserved_sha256(
    path: &Path,
    _connection: &Connection,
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
/// A rollback journal needs a live journal handle. WAL and shared memory are
/// rejected by authority preflight and SQLite provides no file control for them.
#[cfg(unix)]
fn read_reserved_member(
    connection: &Connection,
    suffix: &str,
    stat_len: u64,
) -> Result<Vec<u8>, BundleImportError> {
    if sqlite_main_has_moved(connection) != Some(false) {
        return Err(BundleImportError::new("MANAGED_PREPARE_INVALID"));
    }
    let file = match suffix {
        "" => sqlite_main_file(connection),
        "-journal" => sqlite_journal_file(connection),
        _ => None,
    };
    let bytes = file
        .and_then(|file| sqlite_file_bytes(file, stat_len))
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
