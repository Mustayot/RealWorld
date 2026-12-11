use super::BundleImportError;
use super::staged_verification_reads::RegistrySide;
use crate::foundation::sqlite_file;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Pin only journals already present before either writer reservation. On Unix,
/// keeping the handles outside (and longer-lived than) both reservations avoids
/// opening or closing a descriptor on a locked registry inode during hashing.
pub(super) struct JournalPins {
    #[cfg(any(unix, windows))]
    pins: [Option<ColdJournal>; 2],
}

impl JournalPins {
    pub(super) fn capture(source: &Path, destination: &Path) -> Self {
        #[cfg(any(unix, windows))]
        {
            let registries = [source, destination];
            Self {
                pins: registries.map(|path| ColdJournal::pin(path, &registries)),
            }
        }
        #[cfg(not(any(unix, windows)))]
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
        let file = sqlite_file::open_raw(path)?;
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
            && sqlite_file::still_at_path(&self.file)
    }

    fn read(&self, path: &Path, len: u64, registry: &Connection) -> Option<Vec<u8>> {
        if !self.bound_to(path) {
            return None;
        }
        let bytes = sqlite_file::read_bytes(&self.file, len)?;
        if !recognized_for_registry(&bytes, registry) || !self.bound_to(path) {
            return None;
        }
        Some(bytes)
    }
}

#[cfg(windows)]
mod windows_journal;
#[cfg(windows)]
use windows_journal::ColdJournal;

fn recognized_for_registry(bytes: &[u8], registry: &Connection) -> bool {
    let page = registry.pragma_query_value(None, "page_size", |row| row.get(0));
    let pages = registry.pragma_query_value(None, "page_count", |row| row.get(0));
    matches!((page, pages), (Ok(page), Ok(pages)) if matches_unsynced_records(bytes, page, pages))
}

/// Recognize only a complete first, unsynced segment from the bundled SQLite
/// rollback pager. This is a format/integrity check, not proof of authorship.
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

pub(super) fn fresh_sha256(path: &Path) -> Result<String, BundleImportError> {
    family_sha256(path, |member, _, len, digest| {
        let connection = sqlite_file::open_raw(member)?;
        if !main_path_is_bound(&connection) {
            return None;
        }
        sqlite_file::main_bytes(&connection, len, digest)?;
        main_path_is_bound(&connection).then_some(())
    })
}

#[cfg(unix)]
fn main_path_is_bound(connection: &Connection) -> bool {
    sqlite_file::still_at_path(connection)
}

#[cfg(windows)]
fn main_path_is_bound(_: &Connection) -> bool {
    // Bundled winOpen uses FILE_SHARE_READ | FILE_SHARE_WRITE, not DELETE.
    // The opened main file cannot be renamed or replaced while it is held.
    true
}

#[cfg(not(any(unix, windows)))]
fn main_path_is_bound(_: &Connection) -> bool {
    false
}

/// Called before the reserved connection's first write. Use its own file view,
/// or an individually recognized, bound inactive journal; never assume absence.
pub(super) fn reserved_sha256(
    path: &Path,
    connection: &Connection,
    pins: &JournalPins,
    side: RegistrySide,
) -> Result<String, BundleImportError> {
    if !main_path_is_bound(connection) {
        return Err(invalid());
    }
    let result = family_sha256(path, |member, suffix, len, digest| match suffix {
        "" => sqlite_file::main_bytes(connection, len, digest),
        "-journal" => match sqlite_file::journal_bytes(connection, len, digest)? {
            Some(()) => Some(()),
            None => {
                #[cfg(any(unix, windows))]
                {
                    let index = match side {
                        RegistrySide::Source => 0,
                        RegistrySide::Destination => 1,
                    };
                    let bytes = pins.pins[index].as_ref()?.read(member, len, connection)?;
                    digest.update(&bytes);
                    Some(())
                }
                #[cfg(not(any(unix, windows)))]
                {
                    let _ = (pins, side, member);
                    None
                }
            }
        },
        _ => None,
    })?;
    if !main_path_is_bound(connection) {
        return Err(invalid());
    }
    Ok(result)
}

fn invalid() -> BundleImportError {
    BundleImportError::new("MANAGED_PREPARE_INVALID")
}

/// Preserve the original byte framing, including absent-member delimiters.
/// Append suffixes to the native OS path, not a lossy display string. Feed the
/// hash incrementally rather than allocating a second copy of the whole family.
fn family_sha256(
    path: &Path,
    mut read: impl FnMut(&Path, &str, u64, &mut Sha256) -> Option<()>,
) -> Result<String, BundleImportError> {
    let mut digest = Sha256::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut member = path.as_os_str().to_owned();
        member.push(suffix);
        let member = PathBuf::from(member);
        digest.update(suffix.as_bytes());
        digest.update([0]);
        match fs::symlink_metadata(&member) {
            Ok(m) if m.is_file() => {
                read(&member, suffix, m.len(), &mut digest).ok_or_else(invalid)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !suffix.is_empty() => (),
            _ => return Err(invalid()),
        }
        digest.update([0]);
    }
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&digest.finalize())
    ))
}
