//! Fast NTFS indexing: the technique used by Everything, WizFile and similar tools.
//!
//! Instead of opening millions of folders one by one, we ask NTFS for its Master File
//! Table (MFT), the internal list of every file and folder on the drive, using
//! `FSCTL_ENUM_USN_DATA`. Each record gives a file's name, its id (file reference
//! number) and its parent folder's id, which is all we need to rebuild every path.
//! This reads a whole drive in seconds and never opens a single file.
//!
//! After that, a background thread reads the NTFS change journal (`FSCTL_READ_USN_JOURNAL`)
//! to see creates, deletes, renames and moves as they happen, so the index stays live
//! without rescanning.
//!
//! Opening a volume handle requires administrator rights.

use crate::index::{Index, NO_PARENT};
use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::*;

const DRIVE_FIXED: u32 = 3;
const BUF_BYTES: usize = 1 << 20; // 1 MiB per DeviceIoControl call
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const WATCH_REASONS: u32 = USN_REASON_FILE_CREATE
    | USN_REASON_FILE_DELETE
    | USN_REASON_RENAME_NEW_NAME
    | USN_REASON_RENAME_OLD_NAME;

/// A 1 MiB buffer with 8-byte alignment (NTFS control codes can reject misaligned buffers).
fn aligned_buf() -> Vec<u64> {
    vec![0u64; BUF_BYTES / 8]
}
fn as_bytes(b: &mut [u64]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, b.len() * 8) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Fixed (internal) drives, each tagged with whether it is formatted NTFS.
pub fn fixed_drives() -> Vec<(char, bool)> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = wide(&format!("{letter}:\\"));
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            continue;
        }
        let mut fs = [0u16; 32];
        let ok = unsafe {
            GetVolumeInformationW(root.as_ptr(), null_mut(), 0, null_mut(), null_mut(),
                                  null_mut(), fs.as_mut_ptr(), fs.len() as u32)
        };
        let name = String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0).unwrap_or(0)]);
        out.push((letter, ok != 0 && name == "NTFS"));
    }
    out
}

/// An open volume handle (closed on drop).
struct Volume(HANDLE);
unsafe impl Send for Volume {}
impl Drop for Volume {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn open_volume(letter: char) -> io::Result<Volume> {
    let path = wide(&format!("\\\\.\\{letter}:"));
    let h = unsafe {
        CreateFileW(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, null(),
                    OPEN_EXISTING, 0, null_mut())
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(Volume(h))
}

fn ioctl<I>(v: &Volume, code: u32, input: Option<&I>, out: &mut [u8]) -> io::Result<usize> {
    let mut returned = 0u32;
    let (ip, isz) = match input {
        Some(i) => (i as *const I as *const _, size_of::<I>() as u32),
        None => (null(), 0),
    };
    let ok = unsafe {
        DeviceIoControl(v.0, code, ip, isz, out.as_mut_ptr() as *mut _, out.len() as u32,
                        &mut returned, null_mut())
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(returned as usize) }
}

/// One USN_RECORD_V2 parsed out of a raw buffer.
struct Record {
    frn: u64,
    parent: u64,
    reason: u32,
    is_dir: bool,
    name: String,
}

/// Walks the USN_RECORD_V2 entries in `buf` (after the leading 8-byte cursor).
/// Layout per Microsoft docs: RecordLength@0 u32, MajorVersion@4 u16,
/// FileReferenceNumber@8 u64, ParentFileReferenceNumber@16 u64, Reason@40 u32,
/// FileAttributes@52 u32, FileNameLength@56 u16, FileNameOffset@58 u16.
fn records(buf: &[u8], mut f: impl FnMut(Record)) {
    let rd32 = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
    let rd16 = |o: usize| u16::from_le_bytes(buf[o..o + 2].try_into().unwrap());
    let rd64 = |o: usize| u64::from_le_bytes(buf[o..o + 8].try_into().unwrap());
    let mut off = 8;
    while off + 60 <= buf.len() {
        let len = rd32(off) as usize;
        if len == 0 || off + len > buf.len() {
            break;
        }
        if rd16(off + 4) == 2 {
            let noff = off + rd16(off + 58) as usize;
            let nlen = rd16(off + 56) as usize;
            if noff + nlen <= off + len {
                let units: Vec<u16> = buf[noff..noff + nlen]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                f(Record {
                    frn: rd64(off + 8),
                    parent: rd64(off + 16),
                    reason: rd32(off + 40),
                    is_dir: rd32(off + 52) & FILE_ATTRIBUTE_DIRECTORY != 0,
                    name: String::from_utf16_lossy(&units),
                });
            }
        }
        off += len;
    }
}

/// What the live-update thread needs to keep following a volume.
pub struct Watch {
    vol: Volume,
    vol_id: u8,
    journal_id: u64,
    next_usn: i64,
    pub letter: char,
}

/// Reads every file record from a drive's MFT into the index.
/// Returns the number of entries added and, if the drive has a change journal,
/// a handle for live updates.
pub fn index_volume(idx: &mut Index, letter: char, progress: &AtomicUsize)
    -> io::Result<(usize, Option<Watch>)> {
    let vol = open_volume(letter)?;
    let mut raw = aligned_buf();
    let buf = as_bytes(&mut raw);

    // The journal tells us where "now" is, so live updates start exactly where the
    // snapshot ends. A drive without a journal can still be indexed, just not watched.
    let journal = match ioctl::<()>(&vol, FSCTL_QUERY_USN_JOURNAL, None, buf) {
        Ok(n) if n >= size_of::<USN_JOURNAL_DATA_V0>() => {
            let j: USN_JOURNAL_DATA_V0 = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const _) };
            Some(j)
        }
        _ => None,
    };

    let vol_id = idx.add_root(&format!("{letter}:"));
    let mut med = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: journal.as_ref().map(|j| j.NextUsn).unwrap_or(i64::MAX),
    };

    // Pass 1: read all records. Records arrive in MFT order, so a file can show up
    // before its folder; remember the parent's id and link everything up afterwards.
    let mut parents: Vec<u64> = Vec::new();
    let base_count = progress.load(Ordering::Relaxed);
    loop {
        let n = match ioctl(&vol, FSCTL_ENUM_USN_DATA, Some(&med), buf) {
            Ok(n) => n,
            Err(e) if e.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) => break,
            Err(e) => return Err(e),
        };
        if n <= 8 {
            break;
        }
        records(&buf[..n], |r| {
            // The drive root lists itself as its own parent; it's represented by the
            // "C:" prefix instead of being an entry.
            if r.frn == r.parent {
                return;
            }
            let id = idx.push(vol_id, NO_PARENT, &r.name, r.is_dir);
            idx.key_map.insert((vol_id, r.frn), id);
            parents.push(r.parent);
        });
        med.StartFileReferenceNumber = u64::from_le_bytes(buf[..8].try_into().unwrap());
        progress.store(base_count + parents.len(), Ordering::Relaxed);
    }

    // Pass 2: link each entry to its parent folder. The drive root itself is not
    // returned, so its children keep NO_PARENT and get "C:" as their prefix.
    let base = idx.entries.len() - parents.len();
    for (i, pfrn) in parents.iter().enumerate() {
        if let Some(&p) = idx.key_map.get(&(vol_id, *pfrn)) {
            idx.set_parent((base + i) as u32, p);
        }
    }

    let watch = journal.map(|j| Watch {
        vol,
        vol_id,
        journal_id: j.UsnJournalID,
        next_usn: j.NextUsn,
        letter,
    });
    Ok((parents.len(), watch))
}

/// Applies one change-journal record to the index.
fn apply(idx: &mut Index, vol: u8, r: Record) {
    let key = (vol, r.frn);
    if r.frn == r.parent {
        return;
    }
    if r.reason & USN_REASON_FILE_DELETE != 0 {
        if let Some(id) = idx.key_map.remove(&key) {
            idx.delete(id);
        }
    } else if r.reason & (USN_REASON_FILE_CREATE | USN_REASON_RENAME_NEW_NAME) != 0 {
        let parent = idx.key_map.get(&(vol, r.parent)).copied().unwrap_or(NO_PARENT);
        match idx.key_map.get(&key) {
            Some(&id) => idx.update(id, parent, &r.name, r.is_dir),
            None => {
                let id = idx.push(vol, parent, &r.name, r.is_dir);
                idx.key_map.insert(key, id);
            }
        }
    }
    // RENAME_OLD_NAME needs no action: the matching RENAME_NEW_NAME record follows.
}

/// Starts a background thread that follows the drive's change journal and keeps the
/// index up to date. The thread blocks inside Windows until changes arrive, so it
/// uses no CPU while nothing is happening.
pub fn spawn_watcher(w: Watch, index: Arc<RwLock<Index>>) {
    std::thread::spawn(move || {
        let mut raw = aligned_buf();
        let buf = as_bytes(&mut raw);
        let mut rd = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: w.next_usn,
            ReasonMask: WATCH_REASONS,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 1, // block until at least one record is available
            UsnJournalID: w.journal_id,
        };
        loop {
            let n = match ioctl(&w.vol, FSCTL_READ_USN_JOURNAL, Some(&rd), buf) {
                Ok(n) if n >= 8 => n,
                _ => {
                    eprintln!("\n[live updates stopped for {}: — restart fastfind to re-index]", w.letter);
                    return;
                }
            };
            rd.StartUsn = i64::from_le_bytes(buf[..8].try_into().unwrap());
            if n > 8 {
                let mut idx = index.write().unwrap();
                records(&buf[..n], |r| apply(&mut idx, w.vol_id, r));
            }
        }
    });
}
