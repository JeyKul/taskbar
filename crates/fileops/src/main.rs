//! tb-fileops: headless copy/move/delete with a disk journal.
//!
//! Service mode (no args, started by host): resumes unfinished journals, then serves IPC.
//! CLI mode (testing, benchmarks):
//!   tb-fileops copy|move [--threads N] [--overwrite] SRC... DSTDIR
//!   tb-fileops delete [--threads N] PATH...
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod exec;
mod journal;
mod plan;

use common::slog;
use exec::{Conflict, Ctl, Opts};
use journal::{Journal, Loaded};
use plan::Op;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static JOB_SEQ: AtomicU32 = AtomicU32::new(0);

fn journal_dir() -> PathBuf {
    common::data_dir().join("fileops")
}

fn new_journal_path() -> PathBuf {
    let n = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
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
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 16)
}

/// Resume every journal left by a crash. Skips journals of running jobs (locked).
fn resume_all() {
    let Ok(rd) = std::fs::read_dir(journal_dir()) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map_or(true, |x| x != "journal") {
            continue;
        }
        let Ok((j, loaded)) = Journal::open_existing(&p) else { continue };
        match loaded {
            Some(Loaded::Resume { items, pending }) => {
                let left = pending.iter().filter(|&&x| x).count();
                slog!("resume {} ({left} of {} items)", p.display(), items.len());
                let ctl = Ctl::default();
                let r = exec::run(&items, &pending, &j, &ctl, &Opts { threads: default_threads(), conflict: Conflict::Skip, direct: false });
                slog!("resumed: {} done, {} failed, {:?}", ctl.done.load(Ordering::Relaxed), r.errors.len(), r.elapsed);
                let _ = j.finish();
            }
            // Plan never completed (nothing ran) or unreadable: drop it.
            _ => {
                slog!("discard journal {}", p.display());
                let _ = j.finish();
            }
        }
    }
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
        "delete" => Op::Delete,
        _ => {
            println!("usage: tb-fileops copy|move [--threads N] [--overwrite] SRC... DSTDIR | delete PATH...");
            return 2;
        }
    };
    let mut threads = default_threads();
    let mut conflict = Conflict::Skip;
    let mut direct = false;
    let mut paths = Vec::new();
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--threads" => threads = it.next().and_then(|n| n.parse().ok()).unwrap_or(threads).clamp(1, 64),
            "--overwrite" => conflict = Conflict::Overwrite,
            "--direct" => direct = true,
            _ => paths.push(a.clone()),
        }
    }
    let dest = if op == Op::Delete { None } else { paths.pop() };
    if paths.is_empty() || (op != Op::Delete && dest.is_none()) {
        println!("missing paths");
        return 2;
    }
    let canon = |p: &str| std::fs::canonicalize(p).map_err(|e| println!("{p}: {e}"));
    let Ok(sources) = paths.iter().map(|p| canon(p)).collect::<Result<Vec<_>, _>>() else { return 1 };
    let dest = match dest.as_deref().map(canon) {
        Some(Ok(d)) => Some(d),
        Some(Err(())) => return 1,
        None => None,
    };
    let t0 = std::time::Instant::now();
    let plan = match plan::build(op, &sources, dest.as_deref(), same_volume) {
        Ok(p) => p,
        Err(e) => {
            println!("plan: {e}");
            return 1;
        }
    };
    let scan = t0.elapsed();
    let jp = new_journal_path();
    let j = match Journal::create(&jp, &plan.items) {
        Ok(j) => j,
        Err(e) => {
            println!("journal: {e}");
            return 1;
        }
    };
    let ctl = Ctl::default();
    let pending = vec![true; plan.items.len()];
    let r = exec::run(&plan.items, &pending, &j, &ctl, &Opts { threads, conflict, direct });
    let _ = j.finish();
    let secs = (scan + r.elapsed).as_secs_f64().max(1e-6);
    let mb = ctl.bytes.load(Ordering::Relaxed) as f64 / 1048576.0;
    let files = plan.items.iter().filter(|i| i.kind == journal::Kind::Copy).count();
    println!(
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
    for (i, code) in r.errors.iter().take(10) {
        println!("  error {code}: {}", plan.items[*i].src.display());
    }
    i32::from(!r.errors.is_empty())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(cli(&args));
    }
    common::log::init(common::Role::FileOps.name());
    std::thread::spawn(resume_all);
    common::child::run_stub(common::Role::FileOps)
}
