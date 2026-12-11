//! Windows must not hold a pre-reservation journal handle across SQLite's hot
//! journal rollback/deletion. Capture its OS identity, generation metadata and
//! digest instead. Verify them again through a new *non-write/non-delete-shared*
//! handle under both SQLite reservations; drop it before SQLite's first write.

use super::{Connection, Path, recognized_for_registry};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, GetFileInformationByHandle,
};

#[derive(PartialEq, Eq)]
pub(super) struct ColdJournal {
    volume: u32,
    index: u64,
    created: u64,
    modified: u64,
    length: u64,
    digest: [u8; 32],
}

fn open_stable(path: &Path) -> Option<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()
}

impl ColdJournal {
    fn observe(f: &mut File, mut copy: Option<&mut Vec<u8>>) -> Option<Self> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: f owns the live handle; info is writable for the whole call.
        if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
        {
            return None;
        }
        let pair = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
        let length = pair(info.nFileSizeHigh, info.nFileSizeLow);
        let index = pair(info.nFileIndexHigh, info.nFileIndexLow);
        if index == 0 {
            return None;
        }
        if let Some(out) = copy.as_mut() {
            out.try_reserve_exact(length.try_into().ok()?).ok()?;
        }
        let mut sum = Sha256::new();
        let mut buf = [0; 64 * 1024];
        let mut seen: u64 = 0;
        while seen < length {
            let n = ((length - seen).min(buf.len() as u64)) as usize;
            f.read_exact(&mut buf[..n]).ok()?;
            sum.update(&buf[..n]);
            if let Some(out) = copy.as_mut() {
                out.extend_from_slice(&buf[..n]);
            }
            seen += n as u64;
        }
        Some(Self {
            volume: info.dwVolumeSerialNumber,
            index,
            created: pair(
                info.ftCreationTime.dwHighDateTime,
                info.ftCreationTime.dwLowDateTime,
            ),
            modified: pair(
                info.ftLastWriteTime.dwHighDateTime,
                info.ftLastWriteTime.dwLowDateTime,
            ),
            length,
            digest: sum.finalize().into(),
        })
    }
    pub(super) fn pin(registry: &Path, _: &[&Path; 2]) -> Option<Self> {
        let mut name = registry.as_os_str().to_owned();
        name.push("-journal");
        Self::observe(&mut open_stable(Path::new(&name))?, None)
    }
    pub(super) fn read(&self, path: &Path, len: u64, registry: &Connection) -> Option<Vec<u8>> {
        if self.length != len {
            return None;
        }
        let mut bytes = Vec::new();
        let current = Self::observe(&mut open_stable(path)?, Some(&mut bytes))?;
        (current == *self && recognized_for_registry(&bytes, registry)).then_some(bytes)
    }
}
