//! Fast path for small plain files: one open of the source, one read into a
//! per-thread buffer, one create + write of the destination, timestamps set on the
//! open handle. CopyFile2 does more round trips per file, which dominates when
//! files are a few KB. Anything special (alternate data streams such as the
//! "downloaded from the internet" mark, encryption, compression, sparse, reparse
//! points, files that change while read) returns `None` before the destination is
//! touched, and the caller uses CopyFile2.
//! Own implementation; the general idea (read/write instead of the copy API) is the
//! one FastCopy and others use.

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DeleteFileW, FileStreamInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, ReadFile, SetFileTime, WriteFile, BY_HANDLE_FILE_INFORMATION,
    CREATE_ALWAYS, CREATE_NEW, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED,
    FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_SEQUENTIAL_SCAN,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_STREAM_INFO, OPEN_EXISTING,
};

/// Files up to this size take the fast path.
pub const SMALL_MAX: u64 = 1 << 20;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const SPECIAL: u32 = FILE_ATTRIBUTE_ENCRYPTED
    | FILE_ATTRIBUTE_COMPRESSED
    | FILE_ATTRIBUTE_SPARSE_FILE
    | FILE_ATTRIBUTE_REPARSE_POINT;
const KEEP: u32 = FILE_ATTRIBUTE_READONLY
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

thread_local! {
    static BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

struct H(HANDLE);
impl Drop for H {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub enum Raw {
    Done(u64),
    Exists,
    Failed(i32),
}

fn last() -> i32 {
    unsafe { GetLastError() as i32 }
}

/// `None`: not a plain small file, use CopyFile2 (nothing was written).
pub fn copy(src: &[u16], dst: &[u16], overwrite: bool) -> Option<Raw> {
    unsafe {
        let hs = CreateFileW(
            src.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_SEQUENTIAL_SCAN,
            null_mut(),
        );
        if hs == INVALID_HANDLE_VALUE {
            return None; // let CopyFile2 report the error the usual way
        }
        let hs = H(hs);
        let mut fi: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(hs.0, &mut fi) == 0 || fi.dwFileAttributes & SPECIAL != 0 {
            return None;
        }
        let size = (fi.nFileSizeHigh as u64) << 32 | fi.nFileSizeLow as u64;
        if size > SMALL_MAX {
            return None;
        }
        // More than the unnamed data stream (e.g. Zone.Identifier): CopyFile2 copies those.
        let mut sbuf = [0u64; 128];
        if GetFileInformationByHandleEx(
            hs.0,
            FileStreamInfo,
            sbuf.as_mut_ptr().cast(),
            std::mem::size_of_val(&sbuf) as u32,
        ) == 0
        {
            return None;
        }
        let si = &*(sbuf.as_ptr() as *const FILE_STREAM_INFO);
        if si.NextEntryOffset != 0 {
            return None;
        }
        BUF.with(|b| {
            let mut b = b.borrow_mut();
            b.resize(size as usize + 1, 0);
            // Read the whole file (one extra byte detects growth while reading).
            let mut got = 0usize;
            loop {
                let mut n = 0u32;
                if ReadFile(
                    hs.0,
                    b.as_mut_ptr().add(got),
                    (b.len() - got) as u32,
                    &mut n,
                    null_mut(),
                ) == 0
                {
                    return None;
                }
                if n == 0 {
                    break;
                }
                got += n as usize;
                if got == b.len() {
                    return None; // grew while reading
                }
            }
            if got as u64 != size {
                return None; // shrank while reading
            }
            let attrs = match fi.dwFileAttributes & KEEP {
                0 => FILE_ATTRIBUTE_NORMAL,
                a => a,
            };
            let hd = CreateFileW(
                dst.as_ptr(),
                GENERIC_WRITE,
                0,
                null(),
                if overwrite { CREATE_ALWAYS } else { CREATE_NEW },
                attrs,
                null_mut(),
            );
            if hd == INVALID_HANDLE_VALUE {
                let e = last();
                return Some(
                    if (e == ERROR_FILE_EXISTS as i32 || e == ERROR_ALREADY_EXISTS as i32)
                        && !overwrite
                    {
                        Raw::Exists
                    } else {
                        Raw::Failed(e)
                    },
                );
            }
            let hd = H(hd);
            let mut off = 0usize;
            while off < got {
                let mut n = 0u32;
                if WriteFile(
                    hd.0,
                    b.as_ptr().add(off),
                    (got - off) as u32,
                    &mut n,
                    null_mut(),
                ) == 0
                    || n == 0
                {
                    let e = last();
                    drop(hd);
                    DeleteFileW(dst.as_ptr());
                    return Some(Raw::Failed(e));
                }
                off += n as usize;
            }
            if SetFileTime(
                hd.0,
                &fi.ftCreationTime,
                &fi.ftLastAccessTime,
                &fi.ftLastWriteTime,
            ) == 0
            {
                let e = last();
                drop(hd);
                DeleteFileW(dst.as_ptr());
                return Some(Raw::Failed(e));
            }
            Some(Raw::Done(size))
        })
    }
}

/// Fast path on unless `TB_FILEOPS_NO_RAW` is set (A/B benchmarks).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TB_FILEOPS_NO_RAW").is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::wide;
    use std::os::windows::fs::MetadataExt;

    #[test]
    fn copies_content_attrs_and_times() {
        let d = std::env::temp_dir().join(format!("tbraw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (s, t) = (d.join("a.bin"), d.join("b.bin"));
        let data: Vec<u8> = (0..70_000u32).map(|i| (i * 7) as u8).collect();
        std::fs::write(&s, &data).unwrap();
        let (sw, tw) = (wide(&s.to_string_lossy()), wide(&t.to_string_lossy()));
        assert!(matches!(copy(&sw, &tw, false), Some(Raw::Done(70_000))));
        assert_eq!(std::fs::read(&t).unwrap(), data);
        let (ms, mt) = (
            std::fs::metadata(&s).unwrap(),
            std::fs::metadata(&t).unwrap(),
        );
        assert_eq!(ms.last_write_time(), mt.last_write_time());
        // Second copy without overwrite: exists, content untouched.
        std::fs::write(&s, b"other").unwrap();
        assert!(matches!(copy(&sw, &tw, false), Some(Raw::Exists)));
        assert_eq!(std::fs::read(&t).unwrap(), data);
        assert!(matches!(copy(&sw, &tw, true), Some(Raw::Done(5))));
        assert_eq!(std::fs::read(&t).unwrap(), b"other");
        // Alternate data stream: falls back.
        std::fs::write(
            d.join("a.bin:Zone.Identifier"),
            b"[ZoneTransfer]\r\nZoneId=3\r\n",
        )
        .unwrap();
        assert!(copy(&sw, &wide(&d.join("c.bin").to_string_lossy()), false).is_none());
        assert!(!d.join("c.bin").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
