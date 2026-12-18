//! Executes a plan. Consecutive parallel-safe items (file copies, file deletes) run on a
//! worker pool; directory creation/removal and renames run in order.
//! Native path: CopyFile2 per file (keeps attributes, timestamps, ADS). A custom chunked
//! engine replaces it only with benchmark proof (CLAUDE.md rule 6).

use crate::journal::{Item, Journal, Kind};
use crate::raw;
use common::wide;
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    GetLastError, BOOL, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND,
    ERROR_PATH_NOT_FOUND,
};
use windows_sys::Win32::Storage::FileSystem::{
    CopyFile2, CreateDirectoryExW, DeleteFileW, MoveFileExW, RemoveDirectoryW, SetFileAttributesW,
    COPYFILE2_CALLBACK_CHUNK_FINISHED, COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE,
    COPYFILE2_MESSAGE_ACTION, COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE,
    FILE_ATTRIBUTE_NORMAL, MOVEFILE_REPLACE_EXISTING,
};
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, FOF_ALLOWUNDO, FOF_NO_UI, FO_DELETE, SHFILEOPSTRUCTW,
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
    /// Ask the user in the progress window (needs the window).
    Ask,
    /// Copy under a free name ("a (2).txt"): pasting into the source folder.
    KeepBoth,
}

/// Answer to a conflict question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Replace,
    Skip,
    KeepBoth,
}

#[derive(Clone, Debug)]
pub struct Question {
    pub src: PathBuf,
    pub dst: PathBuf,
}

#[derive(Default)]
struct AskState {
    q: Option<Question>,
    answer: Option<(Choice, bool)>,
    /// "Do this for all conflicts".
    all: Option<Choice>,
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
    /// Set by the job before running (progress UI).
    pub total_bytes: AtomicU64,
    pub total_items: AtomicU64,
    /// Job ended (window closes itself).
    pub finished: AtomicBool,
    current: Mutex<String>,
    ask: Mutex<AskState>,
    answered: Condvar,
    /// One question at a time across workers.
    asking: Mutex<()>,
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
    pub fn is_paused(&self) -> bool {
        self.paused.lock().map(|g| *g).unwrap_or(false)
    }
    pub fn set_current(&self, name: &str) {
        if let Ok(mut c) = self.current.lock() {
            c.clear();
            c.push_str(name);
        }
    }
    pub fn current(&self) -> String {
        self.current.lock().map(|c| c.clone()).unwrap_or_default()
    }
    pub fn items_done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
            + self.skipped.load(Ordering::Relaxed)
            + self.failed.load(Ordering::Relaxed)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.resume.notify_all();
        drop(self.ask.lock()); // no lost wakeup for a worker about to wait
        self.answered.notify_all();
    }
    /// The open conflict question, if a worker waits for one (UI polls this).
    pub fn question(&self) -> Option<Question> {
        self.ask.lock().ok()?.q.clone()
    }
    pub fn answer(&self, c: Choice, all: bool) {
        if let Ok(mut a) = self.ask.lock() {
            if a.q.is_some() {
                a.answer = Some((c, all));
            }
        }
        self.answered.notify_all();
    }
    /// Blocks the calling worker until the user answers (or cancels: Skip).
    fn ask(&self, src: &Path, dst: &Path) -> Choice {
        let _turn = self.asking.lock();
        let Ok(mut a) = self.ask.lock() else {
            return Choice::Skip;
        };
        if let Some(c) = a.all {
            return c;
        }
        a.q = Some(Question {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
        });
        a.answer = None;
        while a.answer.is_none() && !self.cancel.load(Ordering::Relaxed) {
            a = match self.answered.wait(a) {
                Ok(g) => g,
                Err(_) => return Choice::Skip,
            };
        }
        a.q = None;
        let (c, all) = a.answer.take().unwrap_or((Choice::Skip, false));
        if all {
            a.all = Some(c);
        }
        c
    }
}

/// `name (2).ext`, `name (3).ext`, ... : first name not taken.
pub fn free_name(dst: &Path) -> PathBuf {
    let stem = dst
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dst
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| dst.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| dst.to_path_buf())
}

pub struct Opts {
    pub threads: usize,
    pub conflict: Conflict,
    /// File sizes per item from the plan (empty on resume: stat instead).
    pub sizes: Vec<u64>,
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

unsafe extern "system" fn progress(
    msg: *const COPYFILE2_MESSAGE,
    ctx: *const c_void,
) -> COPYFILE2_MESSAGE_ACTION {
    let c = &*(ctx as *const CopyCtx);
    if (*msg).Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        let total = (*msg).Info.ChunkFinished.uliTotalBytesTransferred;
        let prev = c.last.swap(total, Ordering::Relaxed);
        c.ctl
            .bytes
            .fetch_add(total.saturating_sub(prev), Ordering::Relaxed);
    }
    if c.ctl.gate() {
        COPYFILE2_PROGRESS_CONTINUE
    } else {
        COPYFILE2_PROGRESS_CANCEL
    }
}

enum Outcome {
    Done,
    /// Mkdir that made a new, empty directory.
    Created,
    Skipped,
    Failed(i32),
}

/// Files are written directly under their final name (user decision, DECISIONS.md).
/// The caller journals a `B` record before this runs (see `chunk`).
fn copy_file(it: &Item, ctl: &Ctl, overwrite: bool, size: Option<u64>) -> Outcome {
    let size = size.unwrap_or_else(|| {
        std::fs::symlink_metadata(&it.src)
            .map(|m| m.len())
            .unwrap_or(0)
    });
    let (s, d) = (w(&it.src), w(&it.dst));
    if size <= raw::SMALL_MAX && raw::enabled() {
        match raw::copy(&s, &d, overwrite) {
            Some(raw::Raw::Done(n)) => {
                ctl.bytes.fetch_add(n, Ordering::Relaxed);
                return Outcome::Done;
            }
            Some(raw::Raw::Exists) => return Outcome::Skipped, // not ours, keep it
            Some(raw::Raw::Failed(c)) => return Outcome::Failed(c),
            None => {} // special file: CopyFile2 below
        }
    }
    let ctx = CopyCtx {
        ctl,
        last: AtomicU64::new(0),
    };
    let mut cancel: BOOL = 0;
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_COPY_SYMLINK
            | if size >= UNBUFFERED_MIN {
                COPY_FILE_NO_BUFFERING
            } else {
                0
            }
            | if overwrite {
                0
            } else {
                COPY_FILE_FAIL_IF_EXISTS
            },
        pfCancel: &mut cancel,
        pProgressRoutine: Some(progress),
        pvCallbackContext: &ctx as *const CopyCtx as *mut c_void,
    };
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
    ctl.bytes
        .fetch_sub(ctx.last.load(Ordering::Relaxed), Ordering::Relaxed);
    Outcome::Failed(code)
}

/// Shell paths: SHFileOperation does not accept the `\\?\` verbatim prefix.
fn shell_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{r}")
    } else {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
    }
}

/// Recycle Bin via the shell (no UI: the progress window is ours).
fn recycle(p: &Path) -> Outcome {
    if !p.exists() {
        return Outcome::Done; // already recycled before a crash
    }
    let s = shell_path(p);
    if s.len() >= 260 {
        return Outcome::Failed(206); // ERROR_FILENAME_EXCED_RANGE: the bin needs short paths
    }
    // Double NUL terminated list.
    let from: Vec<u16> = s.encode_utf16().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NO_UI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: null(),
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r == 0 && op.fAnyOperationsAborted == 0 {
        Outcome::Done
    } else {
        Outcome::Failed(if r != 0 {
            r
        } else {
            1223 /* ERROR_CANCELLED */
        })
    }
}

/// Created, accessed and modified times of directory `src` onto `dst`.
fn copy_times(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let m = std::fs::metadata(src)?;
    let f = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dst)?;
    let t = std::fs::FileTimes::new()
        .set_modified(m.modified()?)
        .set_accessed(m.accessed()?)
        .set_created(m.created()?);
    f.set_times(t)
}

fn del_file(it: &Item) -> Outcome {
    // Move across volumes: only delete the source once its copy is really there.
    if !it.dst.as_os_str().is_empty() {
        let same = match (
            std::fs::symlink_metadata(&it.src),
            std::fs::symlink_metadata(&it.dst),
        ) {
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
        if e == 5
            && SetFileAttributesW(p.as_ptr(), FILE_ATTRIBUTE_NORMAL) != 0
            && DeleteFileW(p.as_ptr()) != 0
        {
            return Outcome::Done;
        }
        Outcome::Failed(e)
    }
}

/// Everything but copies (those need the batch journal record, see `Run::chunk`).
fn run_one(it: &Item, conflict: Conflict) -> Outcome {
    match it.kind {
        Kind::Copy => Outcome::Failed(-1), // unreachable: routed by Run::chunk
        Kind::DelFile => del_file(it),
        Kind::Mkdir => {
            let (s, d) = (w(&it.src), w(&it.dst));
            // Template = source dir: copies its attributes. Falls back to a plain dir.
            let ok = unsafe {
                CreateDirectoryExW(
                    if it.src.as_os_str().is_empty() {
                        null()
                    } else {
                        s.as_ptr()
                    },
                    d.as_ptr(),
                    null(),
                )
            } != 0;
            let e = last_err();
            if ok {
                Outcome::Created
            } else if e == ERROR_ALREADY_EXISTS as i32 || it.dst.is_dir() {
                Outcome::Done
            } else {
                Outcome::Failed(e)
            }
        }
        Kind::Recycle => recycle(&it.src),
        Kind::DirTime => match copy_times(&it.src, &it.dst) {
            Ok(()) => Outcome::Done,
            Err(e) => Outcome::Failed(e.raw_os_error().unwrap_or(-1)),
        },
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
            let flags = if conflict == Conflict::Overwrite {
                MOVEFILE_REPLACE_EXISTING
            } else {
                0
            };
            if unsafe { MoveFileExW(s.as_ptr(), d.as_ptr(), flags) } != 0
                || (!it.src.exists() && it.dst.exists())
            {
                Outcome::Done
            } else {
                Outcome::Failed(last_err())
            }
        }
    }
}

pub struct Report {
    pub elapsed: Duration,
    pub errors: Vec<(usize, i32)>,
    pub cancelled: bool,
}

/// Items per journal batch. One `B` line before and one `D` line after each batch
/// instead of two locked writes per file.
const CHUNK: usize = 16;

struct Run<'a> {
    items: &'a [Item],
    started: &'a [bool],
    j: &'a Journal,
    ctl: &'a Ctl,
    o: &'a Opts,
    errors: Mutex<Vec<(usize, i32)>>,
    /// Directories this run created empty: files going there need no existence check.
    fresh: RwLock<HashSet<PathBuf>>,
}

impl Run<'_> {
    fn in_fresh(&self, dst: &Path) -> bool {
        let Some(parent) = dst.parent() else {
            return false;
        };
        self.fresh
            .read()
            .map(|f| f.contains(parent))
            .unwrap_or(false)
    }

    /// Run a batch. Existence checks happen before the `B` record, so `B` only ever
    /// marks copies whose dst is ours to (over)write. A lost `D` (crash) just redoes
    /// the item over our own file.
    fn chunk(&self, ks: &[usize]) {
        let mut fin = Vec::with_capacity(ks.len());
        let mut go = Vec::with_capacity(ks.len());
        for &k in ks {
            let it = &self.items[k];
            let overwrite = self.o.conflict == Conflict::Overwrite
                || self.started.get(k).copied().unwrap_or(false);
            if it.kind == Kind::Copy && !overwrite && !self.in_fresh(&it.dst) && it.dst.exists() {
                let c = match self.o.conflict {
                    Conflict::Ask => self.ctl.ask(&it.src, &it.dst),
                    Conflict::KeepBoth => Choice::KeepBoth,
                    _ => Choice::Skip,
                };
                match c {
                    Choice::Skip => {
                        self.ctl.skipped.fetch_add(1, Ordering::Relaxed);
                        fin.push(k);
                    }
                    Choice::Replace => go.push((k, true, None)),
                    // Not journaled as started: a resume must never overwrite the user's file.
                    Choice::KeepBoth => go.push((k, false, Some(free_name(&it.dst)))),
                }
            } else {
                go.push((k, overwrite, None));
            }
        }
        let copies: Vec<usize> = go
            .iter()
            .filter(|(k, _, alt)| alt.is_none() && self.items[*k].kind == Kind::Copy)
            .map(|(k, _, _)| *k)
            .collect();
        self.j.begin_many(&copies);
        for (k, overwrite, alt) in go {
            if !self.ctl.gate() {
                break;
            }
            let renamed;
            let it = match alt {
                Some(d) => {
                    renamed = Item {
                        dst: d,
                        ..self.items[k].clone()
                    };
                    &renamed
                }
                None => &self.items[k],
            };
            if let Some(n) = it.src.file_name() {
                self.ctl.set_current(&n.to_string_lossy());
            }
            let out = if it.kind == Kind::Copy {
                copy_file(it, self.ctl, overwrite, self.o.sizes.get(k).copied())
            } else {
                run_one(it, self.o.conflict)
            };
            match out {
                Outcome::Created => {
                    if let Ok(mut f) = self.fresh.write() {
                        f.insert(it.dst.clone());
                    }
                    self.ctl.done.fetch_add(1, Ordering::Relaxed);
                    fin.push(k);
                }
                Outcome::Done => {
                    self.ctl.done.fetch_add(1, Ordering::Relaxed);
                    fin.push(k);
                }
                Outcome::Skipped => {
                    self.ctl.skipped.fetch_add(1, Ordering::Relaxed);
                    fin.push(k);
                }
                Outcome::Failed(code)
                    if code == ERROR_REQUEST_ABORTED && self.ctl.cancel.load(Ordering::Relaxed) => {
                }
                Outcome::Failed(code) => {
                    self.ctl.failed.fetch_add(1, Ordering::Relaxed);
                    self.j.failed(k, code);
                    if let Ok(mut e) = self.errors.lock() {
                        e.push((k, code));
                    }
                }
            }
        }
        self.j.done_many(&fin);
    }
}

/// Run every item with `pending[i] == true`, in plan order. `started` comes from a resumed journal.
/// Chunks of `size`, ordered round-robin across destination folders, so the
/// workers write into different folders at the same time instead of queueing on
/// one folder's lock (measured: 8 threads in one folder were no faster than 1).
fn spread<'a>(items: &[Item], todo: &'a [usize], size: usize) -> Vec<&'a [usize]> {
    let mut groups: Vec<Vec<&'a [usize]>> = Vec::new();
    let mut start = 0;
    for i in 1..=todo.len() {
        if i == todo.len() || items[todo[i]].dst.parent() != items[todo[start]].dst.parent() {
            groups.push(todo[start..i].chunks(size).collect());
            start = i;
        }
    }
    let longest = groups.iter().map(Vec::len).max().unwrap_or(0);
    (0..longest)
        .flat_map(|r| groups.iter().filter_map(move |g| g.get(r).copied()))
        .collect()
}

pub fn run(
    items: &[Item],
    pending: &[bool],
    started: &[bool],
    j: &Journal,
    ctl: &Ctl,
    o: &Opts,
) -> Report {
    let t0 = Instant::now();
    let r = Run {
        items,
        started,
        j,
        ctl,
        o,
        errors: Mutex::new(Vec::new()),
        fresh: RwLock::new(HashSet::new()),
    };
    let mut i = 0;
    while i < items.len() && ctl.gate() {
        let kind = items[i].kind;
        let mut end = i + 1;
        if kind.parallel() {
            while end < items.len() && items[end].kind == kind {
                end += 1;
            }
        }
        let todo: Vec<usize> = (i..end)
            .filter(|&k| pending.get(k).copied().unwrap_or(false))
            .collect();
        if todo.len() > 1 && o.threads > 1 {
            // Small chunks when there are few items, so every thread gets work.
            let size = (todo.len() / o.threads).clamp(1, CHUNK);
            let chunks = spread(items, &todo, size);
            let next = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..o.threads.min(chunks.len()) {
                    s.spawn(|| {
                        while let Some(c) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                            if !ctl.gate() {
                                break;
                            }
                            r.chunk(c);
                        }
                    });
                }
            });
        } else {
            for c in todo.chunks(CHUNK) {
                if !ctl.gate() {
                    break;
                }
                r.chunk(c);
            }
        }
        i = end;
    }
    j.sync();
    Report {
        elapsed: t0.elapsed(),
        errors: r.errors.into_inner().unwrap_or_default(),
        cancelled: ctl.cancel.load(Ordering::Relaxed),
    }
}
