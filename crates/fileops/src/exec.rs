//! Executes a plan. Consecutive parallel-safe items (file copies, file deletes) run on a
//! worker pool; directory creation/removal and renames run in order.
//! Native path: CopyFile2 per file (keeps attributes, timestamps, ADS). A custom chunked
//! engine replaces it only with benchmark proof (CLAUDE.md rule 6).

use crate::journal::{Item, Journal, Kind};
use common::wide;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{GetLastError, BOOL, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows_sys::Win32::Storage::FileSystem::{
    CopyFile2, CreateDirectoryExW, DeleteFileW, MoveFileExW, RemoveDirectoryW, SetFileAttributesW, COPYFILE2_CALLBACK_CHUNK_FINISHED,
    COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE, COPYFILE2_MESSAGE_ACTION, COPYFILE2_PROGRESS_CANCEL,
    COPYFILE2_PROGRESS_CONTINUE, FILE_ATTRIBUTE_NORMAL, MOVEFILE_REPLACE_EXISTING,
};

const COPY_FILE_COPY_SYMLINK: u32 = 0x800;
const COPY_FILE_NO_BUFFERING: u32 = 0x1000;
const COPY_FILE_FAIL_IF_EXISTS: u32 = 0x1;
/// Files at least this big bypass the cache (no cache pollution, faster on big files).
const UNBUFFERED_MIN: u64 = 256 << 20;
/// Win32 error for a cancelled CopyFile2 (HRESULT_FROM_WIN32(ERROR_REQUEST_ABORTED)).
const ERROR_REQUEST_ABORTED: i32 = 1235;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Skip,
    Overwrite,
}

/// Shared control and counters (read by the UI/IPC side).
#[derive(Default)]
pub struct Ctl {
    pub cancel: AtomicBool,
    paused: Mutex<bool>,
    resume: Condvar,
    pub bytes: AtomicU64,
    pub done: AtomicU64,
    pub failed: AtomicU64,
    pub skipped: AtomicU64,
}

impl Ctl {
    pub fn set_paused(&self, p: bool) {
        if let Ok(mut g) = self.paused.lock() {
            *g = p;
        }
        self.resume.notify_all();
    }
    /// Blocks while paused (no polling: condvar). Returns false if cancelled.
    fn gate(&self) -> bool {
        if let Ok(mut g) = self.paused.lock() {
            while *g && !self.cancel.load(Ordering::Relaxed) {
                g = match self.resume.wait(g) {
                    Ok(g) => g,
                    Err(_) => break,
                };
            }
        }
        !self.cancel.load(Ordering::Relaxed)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.resume.notify_all();
    }
}

pub struct Opts {
    pub threads: usize,
    pub conflict: Conflict,
}

fn w(p: &Path) -> Vec<u16> {
    wide(&p.to_string_lossy())
}

fn last_err() -> i32 {
    unsafe { GetLastError() as i32 }
}

/// Win32 code from an HRESULT (FACILITY_WIN32) or the raw value.
fn hr_code(hr: i32) -> i32 {
    if (hr as u32) & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

struct CopyCtx<'a> {
    ctl: &'a Ctl,
    last: AtomicU64,
}

unsafe extern "system" fn progress(msg: *const COPYFILE2_MESSAGE, ctx: *const c_void) -> COPYFILE2_MESSAGE_ACTION {
    let c = &*(ctx as *const CopyCtx);
    if (*msg).Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        let total = (*msg).Info.ChunkFinished.uliTotalBytesTransferred;
        let prev = c.last.swap(total, Ordering::Relaxed);
        c.ctl.bytes.fetch_add(total.saturating_sub(prev), Ordering::Relaxed);
    }
    if c.ctl.gate() {
        COPYFILE2_PROGRESS_CONTINUE
    } else {
        COPYFILE2_PROGRESS_CANCEL
    }
}

enum Outcome {
    Done,
    Skipped,
    Failed(i32),
}

/// Files are written directly under their final name (user decision, DECISIONS.md).
/// A `B` journal record precedes the write, so on resume an existing dst of a started
/// item is known to be our partial file and is overwritten, while a pre-existing file
/// of a never-started item still follows the conflict policy.
fn copy_file(i: usize, it: &Item, j: &Journal, ctl: &Ctl, conflict: Conflict, started: bool) -> Outcome {
    let overwrite = conflict == Conflict::Overwrite || started;
    if !overwrite && it.dst.exists() {
        return Outcome::Skipped;
    }
    let size = std::fs::symlink_metadata(&it.src).map(|m| m.len()).unwrap_or(0);
    let ctx = CopyCtx { ctl, last: AtomicU64::new(0) };
    let mut cancel: BOOL = 0;
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_COPY_SYMLINK
            | if size >= UNBUFFERED_MIN { COPY_FILE_NO_BUFFERING } else { 0 }
            | if overwrite { 0 } else { COPY_FILE_FAIL_IF_EXISTS },
        pfCancel: &mut cancel,
        pProgressRoutine: Some(progress),
        pvCallbackContext: &ctx as *const CopyCtx as *mut c_void,
    };
    let (s, d) = (w(&it.src), w(&it.dst));
    j.begin(i);
    let hr = unsafe { CopyFile2(s.as_ptr(), d.as_ptr(), &params) };
    if hr >= 0 {
        return Outcome::Done;
    }
    let code = hr_code(hr);
    if code == ERROR_FILE_EXISTS as i32 || code == ERROR_ALREADY_EXISTS as i32 {
        return Outcome::Skipped; // appeared after our check: not ours, keep it
    }
    // Partial file of ours (cancel, disk full, read error): remove it.
    let _ = std::fs::remove_file(&it.dst);
    ctl.bytes.fetch_sub(ctx.last.load(Ordering::Relaxed), Ordering::Relaxed);
    Outcome::Failed(code)
}

fn del_file(it: &Item) -> Outcome {
    // Move across volumes: only delete the source once its copy is really there.
    if !it.dst.as_os_str().is_empty() {
        let same = match (std::fs::symlink_metadata(&it.src), std::fs::symlink_metadata(&it.dst)) {
            // CopyFile2 keeps the write time: size + mtime identify our copy (a skipped
            // conflict leaves a different file there, and the source must survive).
            (Ok(a), Ok(b)) => a.len() == b.len() && a.modified().ok() == b.modified().ok(),
            (Err(_), Ok(_)) => return Outcome::Done, // already deleted before a crash
            _ => false,
        };
        if !same {
            return Outcome::Skipped;
        }
    }
    let p = w(&it.src);
    unsafe {
        if DeleteFileW(p.as_ptr()) != 0 {
            return Outcome::Done;
        }
        let e = last_err();
        if e == ERROR_FILE_NOT_FOUND as i32 || e == ERROR_PATH_NOT_FOUND as i32 {
            return Outcome::Done;
        }
        // Read-only files: clear the attribute and retry once.
        if e == 5 && SetFileAttributesW(p.as_ptr(), FILE_ATTRIBUTE_NORMAL) != 0 && DeleteFileW(p.as_ptr()) != 0 {
            return Outcome::Done;
        }
        Outcome::Failed(e)
    }
}

fn run_one(i: usize, it: &Item, j: &Journal, ctl: &Ctl, conflict: Conflict, started: bool) -> Outcome {
    match it.kind {
        Kind::Copy => copy_file(i, it, j, ctl, conflict, started),
        Kind::DelFile => del_file(it),
        Kind::Mkdir => {
            let (s, d) = (w(&it.src), w(&it.dst));
            // Template = source dir: copies its attributes. Falls back to a plain dir.
            let ok = unsafe { CreateDirectoryExW(if it.src.as_os_str().is_empty() { null() } else { s.as_ptr() }, d.as_ptr(), null()) } != 0;
            let e = last_err();
            if ok || e == ERROR_ALREADY_EXISTS as i32 || it.dst.is_dir() {
                Outcome::Done
            } else {
                Outcome::Failed(e)
            }
        }
        Kind::DelDir => {
            let p = w(&it.src);
            if unsafe { RemoveDirectoryW(p.as_ptr()) } != 0 || !it.src.exists() {
                Outcome::Done
            } else {
                // Not empty (e.g. a file kept because its copy failed): keep it.
                Outcome::Failed(last_err())
            }
        }
        Kind::Rename => {
            let (s, d) = (w(&it.src), w(&it.dst));
            let flags = if conflict == Conflict::Overwrite { MOVEFILE_REPLACE_EXISTING } else { 0 };
            if unsafe { MoveFileExW(s.as_ptr(), d.as_ptr(), flags) } != 0 || (!it.src.exists() && it.dst.exists()) {
                Outcome::Done
            } else {
                Outcome::Failed(last_err())
            }
        }
    }
}

fn record(i: usize, o: Outcome, ctl: &Ctl, j: &Journal, errors: &Mutex<Vec<(usize, i32)>>) {
    match o {
        Outcome::Done => {
            ctl.done.fetch_add(1, Ordering::Relaxed);
            j.done(i);
        }
        Outcome::Skipped => {
            ctl.skipped.fetch_add(1, Ordering::Relaxed);
            j.done(i);
        }
        Outcome::Failed(code) if code == ERROR_REQUEST_ABORTED && ctl.cancel.load(Ordering::Relaxed) => {}
        Outcome::Failed(code) => {
            ctl.failed.fetch_add(1, Ordering::Relaxed);
            j.failed(i, code);
            if let Ok(mut e) = errors.lock() {
                e.push((i, code));
            }
        }
    }
}

pub struct Report {
    pub elapsed: Duration,
    pub errors: Vec<(usize, i32)>,
    pub cancelled: bool,
}

/// Run every item with `pending[i] == true`, in plan order. `started` comes from a resumed journal.
pub fn run(items: &[Item], pending: &[bool], started: &[bool], j: &Journal, ctl: &Ctl, o: &Opts) -> Report {
    let t0 = Instant::now();
    let errors = Mutex::new(Vec::new());
    let mut i = 0;
    while i < items.len() && ctl.gate() {
        let kind = items[i].kind;
        let mut end = i + 1;
        if kind.parallel() {
            while end < items.len() && items[end].kind == kind {
                end += 1;
            }
        }
        let todo: Vec<usize> = (i..end).filter(|&k| pending.get(k).copied().unwrap_or(false)).collect();
        if todo.len() > 1 && o.threads > 1 {
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..o.threads.min(todo.len()) {
                    s.spawn(|| loop {
                        let n = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&k) = todo.get(n) else { break };
                        if !ctl.gate() {
                            break;
                        }
                        record(k, run_one(k, &items[k], j, ctl, o.conflict, started.get(k).copied().unwrap_or(false)), ctl, j, &errors);
                    });
                }
            });
        } else {
            for k in todo {
                if !ctl.gate() {
                    break;
                }
                record(k, run_one(k, &items[k], j, ctl, o.conflict, started.get(k).copied().unwrap_or(false)), ctl, j, &errors);
            }
        }
        i = end;
    }
    j.sync();
    Report { elapsed: t0.elapsed(), errors: errors.into_inner().unwrap_or_default(), cancelled: ctl.cancel.load(Ordering::Relaxed) }
}
