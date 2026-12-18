//! Whole-volume file name index, like Everything: one pass over the NTFS master file
//! table (FSCTL_ENUM_USN_DATA, seconds for a full drive), then the USN change journal
//! keeps it current. Needs administrator rights (volume handle).
//!
//! Memory: records are indexed by MFT record number (dense), 12 bytes each, and names
//! live in one UTF-8 arena, so ~25 bytes per file.

use common::{slog, wide};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00B3;
const FSCTL_READ_USN_JOURNAL: u32 = 0x0009_00BB;
const FSCTL_QUERY_USN_JOURNAL: u32 = 0x0009_00F4;
const FSCTL_CREATE_USN_JOURNAL: u32 = 0x0009_00E7;
const GENERIC_READ: u32 = 0x8000_0000;
const ROOT: u32 = 5;
const DIR: u16 = 1;
const HIDDEN: u16 = 2;
const REASON_DELETE: u32 = 0x200;
const REASON_RENAME_OLD: u32 = 0x1000;

#[derive(Clone, Copy, Default)]
struct Rec {
    parent: u32,
    name: u32,
    len: u16,
    flags: u16,
}

pub struct Volume {
    pub letter: char,
    h: HANDLE,
    recs: Vec<Rec>,
    names: Vec<u8>,
    journal: u64,
    pub next_usn: i64,
    pub count: usize,
}

unsafe impl Send for Volume {}

fn ioctl(h: HANDLE, code: u32, input: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut got = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            code,
            input.as_ptr() as _,
            input.len() as u32,
            out.as_mut_ptr() as _,
            out.len() as u32,
            &mut got,
            null_mut(),
        )
    };
    (ok != 0).then_some(got as usize)
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// One USN_RECORD_V2: (record no, parent record no, name, attributes, reason).
fn parse(b: &[u8]) -> Option<(u32, u32, String, u32, u32)> {
    if b.len() < 60 || u16_at(b, 4) != 2 {
        return None;
    }
    let frn = (u64_at(b, 8) & 0xFFFF_FFFF_FFFF) as u32;
    let parent = (u64_at(b, 16) & 0xFFFF_FFFF_FFFF) as u32;
    let reason = u32_at(b, 40);
    let attrs = u32_at(b, 52);
    let (nl, no) = (u16_at(b, 56) as usize, u16_at(b, 58) as usize);
    if no + nl > b.len() {
        return None;
    }
    let w: Vec<u16> = b[no..no + nl]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some((frn, parent, String::from_utf16_lossy(&w), attrs, reason))
}

impl Volume {
    /// Opens `X:` and reads its whole MFT. None if not NTFS / no rights.
    pub fn open(letter: char) -> Option<Volume> {
        let path = wide(&format!("\\\\.\\{letter}:"));
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            slog!("{letter}: cannot open volume");
            return None;
        }
        let mut v = Volume {
            letter,
            h,
            recs: Vec::new(),
            names: Vec::new(),
            journal: 0,
            next_usn: 0,
            count: 0,
        };
        if !v.query_journal() {
            // No journal yet: create one (32 MB, as Windows does), then query again.
            let mut create = [0u8; 16];
            create[0..8].copy_from_slice(&(32u64 << 20).to_le_bytes());
            create[8..16].copy_from_slice(&(8u64 << 20).to_le_bytes());
            ioctl(h, FSCTL_CREATE_USN_JOURNAL, &create, &mut []);
            if !v.query_journal() {
                slog!("{letter}: no USN journal");
                unsafe { CloseHandle(h) };
                return None;
            }
        }
        v.read_mft();
        Some(v)
    }

    fn query_journal(&mut self) -> bool {
        let mut out = [0u8; 56];
        if ioctl(self.h, FSCTL_QUERY_USN_JOURNAL, &[], &mut out).is_none() {
            return false;
        }
        self.journal = u64_at(&out, 0);
        self.next_usn = u64_at(&out, 16) as i64;
        true
    }

    fn read_mft(&mut self) {
        let t = std::time::Instant::now();
        let mut buf = vec![0u8; 1 << 20];
        // MFT_ENUM_DATA_V0: StartFileReferenceNumber, LowUsn, HighUsn
        let mut input = [0u8; 24];
        input[16..24].copy_from_slice(&self.next_usn.to_le_bytes());
        while let Some(got) = ioctl(self.h, FSCTL_ENUM_USN_DATA, &input, &mut buf) {
            if got <= 8 {
                break;
            }
            input[0..8].copy_from_slice(&buf[0..8]);
            let mut o = 8;
            while o + 4 <= got {
                let len = u32_at(&buf, o) as usize;
                if len == 0 || o + len > got {
                    break;
                }
                if let Some((frn, parent, name, attrs, _)) = parse(&buf[o..o + len]) {
                    self.set(frn, parent, &name, attrs);
                }
                o += len;
            }
        }
        self.names.shrink_to_fit();
        self.recs.shrink_to_fit();
        slog!(
            "{}: {} entries in {} ms, {} KB",
            self.letter,
            self.count,
            t.elapsed().as_millis(),
            self.bytes() / 1024
        );
    }

    pub fn bytes(&self) -> usize {
        self.recs.capacity() * std::mem::size_of::<Rec>() + self.names.capacity()
    }

    fn set(&mut self, frn: u32, parent: u32, name: &str, attrs: u32) {
        let i = frn as usize;
        if i >= self.recs.len() {
            self.recs.resize(i + 1, Rec::default());
        }
        if self.recs[i].len == 0 {
            self.count += 1;
        }
        let mut flags = 0;
        if attrs & 0x10 != 0 {
            flags |= DIR;
        }
        if attrs & 0x6 != 0 || name.starts_with('$') {
            flags |= HIDDEN; // hidden/system, NTFS metadata
        }
        let n = name.as_bytes();
        let len = n.len().min(u16::MAX as usize);
        // Same name again (journal repeats): reuse the arena slot.
        let r = self.recs[i];
        let off = if r.len as usize == len
            && self.names[r.name as usize..r.name as usize + len] == n[..len]
        {
            r.name
        } else {
            let o = self.names.len() as u32;
            self.names.extend_from_slice(&n[..len]);
            o
        };
        self.recs[i] = Rec {
            parent,
            name: off,
            len: len as u16,
            flags,
        };
    }

    fn remove(&mut self, frn: u32) {
        if let Some(r) = self.recs.get_mut(frn as usize) {
            if r.len != 0 {
                r.len = 0;
                self.count -= 1;
            }
        }
    }

    /// What a journal reader needs, so it can wait without holding the index lock.
    pub fn reader(&self) -> (isize, u64, i64) {
        (self.h as isize, self.journal, self.next_usn)
    }

    /// Blocks until the journal has news (or `timeout_ms`). None if the journal is
    /// gone (deleted/recreated): the caller re-opens the volume.
    pub fn wait_changes(
        (h, journal, next_usn): (isize, u64, i64),
        timeout_ms: u64,
    ) -> Option<Vec<u8>> {
        // READ_USN_JOURNAL_DATA_V0
        let mut input = [0u8; 40];
        input[0..8].copy_from_slice(&next_usn.to_le_bytes());
        input[8..12].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        input[16..24].copy_from_slice(&(timeout_ms * 10_000).to_le_bytes()); // 100 ns units
        input[24..32].copy_from_slice(&1u64.to_le_bytes()); // wait for data
        input[32..40].copy_from_slice(&journal.to_le_bytes());
        let mut buf = vec![0u8; 64 * 1024];
        let got = ioctl(h as HANDLE, FSCTL_READ_USN_JOURNAL, &input, &mut buf)?;
        buf.truncate(got);
        Some(buf)
    }

    pub fn apply(&mut self, buf: &[u8]) {
        if buf.len() < 8 {
            return;
        }
        self.next_usn = u64_at(buf, 0) as i64;
        let mut o = 8;
        while o + 4 <= buf.len() {
            let len = u32_at(buf, o) as usize;
            if len == 0 || o + len > buf.len() {
                break;
            }
            if let Some((frn, parent, name, attrs, reason)) = parse(&buf[o..o + len]) {
                if reason & REASON_DELETE != 0 {
                    self.remove(frn);
                } else if reason & REASON_RENAME_OLD == 0 {
                    self.set(frn, parent, &name, attrs);
                }
            }
            o += len;
        }
    }

    pub fn name(&self, i: u32) -> &str {
        let r = self.recs[i as usize];
        std::str::from_utf8(&self.names[r.name as usize..r.name as usize + r.len as usize])
            .unwrap_or("")
    }

    pub fn path(&self, mut i: u32) -> String {
        let mut parts = Vec::new();
        for _ in 0..256 {
            if i == ROOT || i as usize >= self.recs.len() || self.recs[i as usize].len == 0 {
                break;
            }
            parts.push(self.name(i));
            i = self.recs[i as usize].parent;
        }
        let mut s = format!("{}:", self.letter);
        for p in parts.iter().rev() {
            s.push('\\');
            s.push_str(p);
        }
        s
    }

    /// Records whose name contains every word of `words` (lowercase), ASCII-case-
    /// insensitively. Hidden/system entries only if `hidden`.
    pub fn find(&self, words: &[Vec<u8>], hidden: bool, out: &mut Vec<(u32, bool)>, cap: usize) {
        for (i, r) in self.recs.iter().enumerate() {
            if r.len == 0 || (!hidden && r.flags & HIDDEN != 0) {
                continue;
            }
            let n = &self.names[r.name as usize..r.name as usize + r.len as usize];
            if words.iter().all(|w| contains_ci(n, w)) {
                out.push((i as u32, r.flags & DIR != 0));
                if out.len() >= cap {
                    return;
                }
            }
        }
    }
}

impl Drop for Volume {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

/// `needle` is lowercase.
pub fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    let first = needle[0];
    'outer: for s in 0..=hay.len() - needle.len() {
        if hay[s].to_ascii_lowercase() != first {
            continue;
        }
        for k in 1..needle.len() {
            if hay[s + k].to_ascii_lowercase() != needle[k] {
                continue 'outer;
            }
        }
        return true;
    }
    false
}

/// Fixed NTFS drives.
pub fn ntfs_drives() -> Vec<char> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|b| mask & (1 << b) != 0)
        .map(|b| (b'A' + b as u8) as char)
        .filter(|&c| {
            let root = wide(&format!("{c}:\\"));
            if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
                return false; // DRIVE_FIXED
            }
            let mut fs = [0u16; 32];
            let ok = unsafe {
                GetVolumeInformationW(
                    root.as_ptr(),
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    fs.as_mut_ptr(),
                    32,
                )
            };
            ok != 0 && String::from_utf16_lossy(&fs).trim_end_matches('\0') == "NTFS"
        })
        .collect()
}
