//! tb-fileops: headless copy/move/delete with a disk journal.
//!
//! Service mode (no args, started by host): resumes unfinished journals, then serves IPC.
//! CLI mode (testing, benchmarks):
//!   tb-fileops copy|move [--threads N] [--overwrite] SRC... DSTDIR
//!   tb-fileops delete PATH...            (Recycle Bin)
//!   tb-fileops delete-permanent PATH...
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod exec;
mod journal;
mod plan;
mod raw;
mod ui;

use common::slog;
use exec::{Conflict, Ctl, Opts};
use journal::{Journal, Loaded};
use plan::Op;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

static JOB_SEQ: AtomicU32 = AtomicU32::new(0);

fn journal_dir() -> PathBuf {
    common::data_dir().join("fileops")
}

fn new_journal_path() -> PathBuf {
    let n = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    journal_dir().join(format!("{t}-{}-{n}.journal", std::process::id()))
}

/// Canonical paths start with a verbatim prefix (`\\?\C:`, `\\?\UNC\srv\share`).
fn same_volume(a: &Path, b: &Path) -> bool {
    let pre = |p: &Path| match p.components().next() {
        Some(Component::Prefix(x)) => Some(x.as_os_str().to_ascii_lowercase()),
        _ => None,
    };
    pre(a).is_some() && pre(a) == pre(b)
}

fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16)
}

/// Resume every journal left by a crash. A locked journal belongs to a running job, or
/// to a process that is still exiting (killed CLI, crashed instance being torn down):
/// those are retried with backoff for ~30 s, then left to that job or the next start.
fn resume_all() {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let mut delay = std::time::Duration::from_millis(250);
    let mut waited = std::time::Duration::ZERO;
    loop {
        let locked = resume_pass(ERROR_SHARING_VIOLATION);
        if !locked || waited >= std::time::Duration::from_secs(30) {
            return;
        }
        std::thread::sleep(delay);
        waited += delay;
        delay = (delay * 2).min(std::time::Duration::from_secs(8));
    }
}

/// One pass over the journal folder. Returns true if any journal was locked.
fn resume_pass(sharing_violation: i32) -> bool {
    let Ok(rd) = std::fs::read_dir(journal_dir()) else {
        return false;
    };
    let mut locked = false;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map_or(true, |x| x != "journal") {
            continue;
        }
        let (j, loaded) = match Journal::open_existing(&p) {
            Ok(x) => x,
            Err(e) => {
                locked |= e.raw_os_error() == Some(sharing_violation);
                continue;
            }
        };
        match loaded {
            Some(Loaded::Resume {
                items,
                pending,
                started,
            }) => {
                let left = pending.iter().filter(|&&x| x).count();
                slog!("resume {} ({left} of {} items)", p.display(), items.len());
                let ctl = Ctl::default();
                let r = exec::run(
                    &items,
                    &pending,
                    &started,
                    &j,
                    &ctl,
                    &Opts {
                        threads: default_threads(),
                        conflict: Conflict::Skip,
                        sizes: Vec::new(),
                    },
                );
                slog!(
                    "resumed: {} done, {} failed, {:?}",
                    ctl.done.load(Ordering::Relaxed),
                    r.errors.len(),
                    r.elapsed
                );
                let _ = j.finish();
            }
            // Plan never completed (nothing ran) or unreadable: drop it.
            _ => {
                slog!("discard journal {}", p.display());
                let _ = j.finish();
            }
        }
    }
    locked
}

fn attach_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn cli(args: &[String]) -> i32 {
    attach_console();
    let op = match args[0].as_str() {
        "copy" => Op::Copy,
        "move" => Op::Move,
        "delete" => Op::Recycle,
        "delete-permanent" => Op::Delete,
        _ => {
            println!("usage: tb-fileops copy|move [--threads N] [--overwrite] SRC... DSTDIR | delete|delete-permanent PATH...");
            return 2;
        }
    };
    let mut threads = default_threads();
    let mut conflict = Conflict::Skip;
    let mut show = false;
    let mut paths = Vec::new();
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--threads" => {
                threads = it
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(threads)
                    .clamp(1, 64)
            }
            "--overwrite" => conflict = Conflict::Overwrite,
            "--ask" => conflict = Conflict::Ask,
            "--keep-both" => conflict = Conflict::KeepBoth,
            "--ui" => show = true,
            _ => paths.push(a.clone()),
        }
    }
    let dest = if matches!(op, Op::Delete | Op::Recycle) {
        None
    } else {
        paths.pop()
    };
    if paths.is_empty() || (!matches!(op, Op::Delete | Op::Recycle) && dest.is_none()) {
        println!("missing paths");
        return 2;
    }
    let canon = |p: &str| std::fs::canonicalize(p).map_err(|e| println!("{p}: {e}"));
    let Ok(sources) = paths
        .iter()
        .map(|p| canon(p))
        .collect::<Result<Vec<_>, _>>()
    else {
        return 1;
    };
    let dest = match dest.as_deref().map(canon) {
        Some(Ok(d)) => Some(d),
        Some(Err(())) => return 1,
        None => None,
    };
    match execute(op, &sources, dest.as_deref(), threads, conflict, show) {
        Ok(s) => {
            println!("{}", s.line);
            for e in &s.errors {
                println!("  {e}");
            }
            i32::from(!s.errors.is_empty())
        }
        Err(e) => {
            println!("{e}");
            if show {
                // With a window the user started this from a GUI: say why nothing happens.
                let (t, c) = (
                    common::wide(&format!("Could not start: {e}")),
                    common::wide("Copy"),
                );
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                        std::ptr::null_mut(),
                        t.as_ptr(),
                        c.as_ptr(),
                        0x10,
                    )
                };
            }
            1
        }
    }
}

struct Summary {
    line: String,
    errors: Vec<String>,
}

/// Plan, journal and run one job. Paths must be canonical.
fn execute(
    op: Op,
    sources: &[PathBuf],
    dest: Option<&Path>,
    threads: usize,
    conflict: Conflict,
    show: bool,
) -> Result<Summary, String> {
    // Without a window nobody can answer.
    let conflict = if conflict == Conflict::Ask && !show {
        Conflict::Skip
    } else {
        conflict
    };
    let t0 = std::time::Instant::now();
    let mut plan = plan::build(op, sources, dest, same_volume).map_err(|e| format!("plan: {e}"))?;
    let scan = t0.elapsed();
    let j =
        Journal::create(&new_journal_path(), &plan.items).map_err(|e| format!("journal: {e}"))?;
    let ctl = Arc::new(Ctl::default());
    ctl.total_bytes.store(plan.bytes, Ordering::Relaxed);
    ctl.total_items
        .store(plan.items.len() as u64, Ordering::Relaxed);
    let win = show.then(|| {
        let (title, sub) = titles(op, sources, dest, &plan);
        ui::spawn(title, sub, ctl.clone())
    });
    let pending = vec![true; plan.items.len()];
    let sizes = std::mem::take(&mut plan.sizes);
    let r = exec::run(
        &plan.items,
        &pending,
        &[],
        &j,
        &ctl,
        &Opts {
            threads,
            conflict,
            sizes,
        },
    );
    let _ = j.finish();
    ctl.finished.store(true, Ordering::Relaxed);
    if let Some(w) = win {
        let _ = w.join();
    }
    let secs = (scan + r.elapsed).as_secs_f64().max(1e-6);
    let mb = ctl.bytes.load(Ordering::Relaxed) as f64 / 1048576.0;
    let files = plan
        .items
        .iter()
        .filter(|i| i.kind == journal::Kind::Copy)
        .count();
    let line = format!(
        "{:?}: {} items, {} done, {} skipped, {} failed, {} links skipped | {:.1} MB in {:.2} s (scan {:.2} s) = {:.1} MB/s, {:.0} files/s, {} threads",
        op,
        plan.items.len(),
        ctl.done.load(Ordering::Relaxed),
        ctl.skipped.load(Ordering::Relaxed),
        ctl.failed.load(Ordering::Relaxed),
        plan.skipped.len(),
        mb,
        secs,
        scan.as_secs_f64(),
        mb / secs,
        files as f64 / secs,
        threads
    );
    let errors = r
        .errors
        .iter()
        .take(10)
        .map(|(i, code)| format!("error {code}: {}", plan.items[*i].src.display()))
        .collect();
    Ok(Summary { line, errors })
}

/// Window texts, W7/11 style: "Copying 20,101 items" / "from small to out".
fn titles(op: Op, sources: &[PathBuf], dest: Option<&Path>, plan: &plan::Plan) -> (String, String) {
    let files = plan
        .items
        .iter()
        .filter(|i| {
            matches!(
                i.kind,
                journal::Kind::Copy | journal::Kind::Rename | journal::Kind::DelFile
            )
        })
        .count()
        .max(sources.len());
    let verb = match op {
        Op::Copy => "Copying",
        Op::Move => "Moving",
        Op::Delete | Op::Recycle => "Deleting",
    };
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    let from = if sources.len() == 1 {
        name(&sources[0])
    } else {
        sources[0].parent().map(name).unwrap_or_default()
    };
    let title = format!(
        "{verb} {} item{}",
        ui::fmt_count(files as u64),
        if files == 1 { "" } else { "s" }
    );
    let sub = match dest {
        Some(d) => format!("from {from} to {}", name(d)),
        None => format!("from {from}"),
    };
    (title, sub)
}

/// Validate an IPC job (untrusted input) into canonical paths.
fn validate_job(
    op: u8,
    conflict: u8,
    sources: &[String],
    dest: &str,
) -> Result<(Op, Conflict, Vec<PathBuf>, Option<PathBuf>), String> {
    let op = match op {
        0 => Op::Copy,
        1 => Op::Move,
        2 => Op::Delete,
        3 => Op::Recycle,
        _ => return Err(format!("bad op {op}")),
    };
    let conflict = match conflict {
        0 => Conflict::Skip,
        1 => Conflict::Overwrite,
        2 => Conflict::Ask,
        _ => return Err(format!("bad conflict {conflict}")),
    };
    if sources.is_empty() || sources.len() > 100_000 {
        return Err("bad source count".into());
    }
    let canon = |s: &str| -> Result<PathBuf, String> {
        let p = Path::new(s);
        if s.chars().any(|c| (c as u32) < 32) || !p.is_absolute() {
            return Err(format!("bad path {s:?}"));
        }
        std::fs::canonicalize(p).map_err(|e| format!("{s}: {e}"))
    };
    let sources = sources
        .iter()
        .map(|s| canon(s))
        .collect::<Result<Vec<_>, _>>()?;
    let dest = if matches!(op, Op::Delete | Op::Recycle) {
        None
    } else {
        Some(canon(dest)?)
    };
    Ok((op, conflict, sources, dest))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(cli(&args));
    }
    common::log::init(common::Role::FileOps.name());
    std::thread::spawn(resume_all);
    common::child::run(common::Role::FileOps, |m| {
        if let common::Msg::Job {
            op,
            conflict,
            sources,
            dest,
        } = m
        {
            match validate_job(op, conflict, &sources, &dest) {
                // One thread per job; the progress window will attach to it.
                Ok((op, conflict, sources, dest)) => {
                    std::thread::spawn(move || {
                        match execute(
                            op,
                            &sources,
                            dest.as_deref(),
                            default_threads(),
                            conflict,
                            true,
                        ) {
                            Ok(s) => {
                                slog!("job {}", s.line);
                                for e in s.errors {
                                    slog!("  {e}");
                                }
                            }
                            Err(e) => slog!("job failed: {e}"),
                        }
                    });
                }
                Err(e) => slog!("job rejected: {e}"),
            }
        }
    })
}
