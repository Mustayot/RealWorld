//! Synchronous raw reads through the bundled SQLite VFS. No SQL, transaction
//! or pager recovery is performed. Closing a SQLite main-file handle respects
//! the VFS's Unix inode lock accounting, even for a separate local connection.

use rusqlite::{Connection, OpenFlags, ffi};
use std::path::Path;

pub(crate) fn open_raw(path: &Path) -> Option<Connection> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()
}

pub(crate) fn header(path: &Path) -> Option<[u8; 100]> {
    let conn = open_raw(path)?;
    let mut bytes = [0; 100];
    let f = file(&conn, ffi::SQLITE_FCNTL_FILE_POINTER)??;
    f.read_at(0, &mut bytes)?;
    Some(bytes)
}

/// Feed raw file bytes to a caller's digest without transferring the descriptor.
pub(crate) fn main_bytes(conn: &Connection, len: u64, digest: &mut sha2::Sha256) -> Option<()> {
    use sha2::Digest;
    file(conn, ffi::SQLITE_FCNTL_FILE_POINTER)??.visit(len, |b| digest.update(b))
}

/// A known closed journal (inner None) differs from an unavailable control.
pub(crate) fn journal_bytes(
    conn: &Connection,
    len: u64,
    digest: &mut sha2::Sha256,
) -> Option<Option<()>> {
    use sha2::Digest;
    match file(conn, ffi::SQLITE_FCNTL_JOURNAL_POINTER)? {
        Some(f) => f.visit(len, |b| digest.update(b)).map(Some),
        None => Some(None),
    }
}

pub(crate) fn read_bytes(conn: &Connection, len: u64) -> Option<Vec<u8>> {
    let f = file(conn, ffi::SQLITE_FCNTL_FILE_POINTER)??;
    let mut out = Vec::new();
    out.try_reserve_exact(len.try_into().ok()?).ok()?;
    f.visit(len, |b| out.extend_from_slice(b))?;
    Some(out)
}

struct VfsFile<'c> {
    raw: std::ptr::NonNull<ffi::sqlite3_file>,
    _owner: std::marker::PhantomData<&'c Connection>,
}
fn file(conn: &Connection, control: i32) -> Option<Option<VfsFile<'_>>> {
    let mut ptr: *mut ffi::sqlite3_file = std::ptr::null_mut();
    // SAFETY: these controls write one borrowed pointer to the supplied slot.
    // The private view never escapes these synchronous functions or outlives conn.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            control,
            (&mut ptr as *mut *mut ffi::sqlite3_file).cast(),
        )
    };
    if rc != ffi::SQLITE_OK {
        return None;
    }
    let raw = std::ptr::NonNull::new(ptr)?;
    // SAFETY: SQLite owns a live file object. A null method table denotes an
    // unopened journal, not evidence that the on-disk path is absent.
    Some(
        (!unsafe { raw.as_ref() }.pMethods.is_null()).then_some(VfsFile {
            raw,
            _owner: std::marker::PhantomData,
        }),
    )
}
impl VfsFile<'_> {
    fn size(&self) -> Option<u64> {
        // SAFETY: raw and its methods are owned by the borrowed connection.
        unsafe {
            let methods = self.raw.as_ref().pMethods.as_ref()?;
            if methods.iVersion < 1 {
                return None;
            }
            let mut size = 0;
            (methods.xFileSize?(self.raw.as_ptr(), &mut size) == ffi::SQLITE_OK)
                .then(|| u64::try_from(size).ok())
                .flatten()
        }
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Option<()> {
        // SAFETY: v1 xRead writes at most the supplied slice length; SHORT_READ
        // is failure, never a valid zero-extended image.
        unsafe {
            let methods = self.raw.as_ref().pMethods.as_ref()?;
            if methods.iVersion < 1 {
                return None;
            }
            (methods.xRead?(
                self.raw.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len().try_into().ok()?,
                offset.try_into().ok()?,
            ) == ffi::SQLITE_OK)
                .then_some(())
        }
    }
    fn visit(&self, expected_len: u64, mut consume: impl FnMut(&[u8])) -> Option<()> {
        if self.size()? != expected_len {
            return None;
        }
        let mut buffer = [0; 64 * 1024];
        let mut offset = 0;
        while offset < expected_len {
            let n = (expected_len - offset).min(buffer.len() as u64) as usize;
            self.read_at(offset, &mut buffer[..n])?;
            consume(&buffer[..n]);
            offset += n as u64;
        }
        (self.size()? == expected_len).then_some(())
    }
}

#[cfg(unix)]
pub(crate) fn still_at_path(conn: &Connection) -> bool {
    let mut moved: std::ffi::c_int = 0;
    // SAFETY: HAS_MOVED writes one integer through its last argument.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_HAS_MOVED,
            (&mut moved as *mut std::ffi::c_int).cast(),
        )
    };
    rc == ffi::SQLITE_OK && moved == 0
}
