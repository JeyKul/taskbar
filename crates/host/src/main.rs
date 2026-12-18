//! tb-host: supervisor and shell entry point.
//!
//! Flags: `--shell` (started by Winlogon), `--register`, `--unregister`, `--stop`,
//! `--no-children` (IPC only, for debugging).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod reg;
mod server;
mod startup;
mod state;
mod supervisor;
mod win;

use common::{slog, Msg, Role};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Launch helper for the UI processes (see common::shell::exec): no log, no instance.
    if args.first().map(String::as_str) == Some("--exec") {
        std::process::exit(common::shell::exec_main(&args[1..]));
    }
    let has = |f: &str| args.iter().any(|a| a == f);
    common::log::init("host");

    if has("--register") {
        std::process::exit(reg::register());
    }
    if has("--unregister") {
        std::process::exit(reg::unregister());
    }
    if has("--stop") {
        std::process::exit(stop());
    }
    if let Some(code) = job_cmd() {
        std::process::exit(code);
    }

    let shell = has("--shell");
    if shell && win::shift_down() {
        slog!("shift held at logon: starting explorer instead");
        win::spawn_explorer();
        return;
    }
    let Some(_inst) = common::single_instance("host") else {
        slog!("host already running");
        return;
    };
    if let Err(e) = supervisor::run(shell, has("--no-children")) {
        slog!("supervisor failed: {e}");
        if shell {
            win::spawn_explorer();
        }
    }
}

/// Ask a running host to shut down all parts and exit.
/// `tb-host --job copy|move|delete [--overwrite] SRC... [DSTDIR]`: submit a file job (testing).
fn job_cmd() -> Option<i32> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.first().map(String::as_str) != Some("--job") {
        return None;
    }
    let op = match a.get(1).map(String::as_str) {
        Some("copy") => 0,
        Some("move") => 1,
        Some("delete") => 3,
        Some("delete-permanent") => 2,
        _ => return Some(2),
    };
    let conflict = if a.iter().any(|x| x == "--overwrite") {
        1
    } else if a.iter().any(|x| x == "--skip") {
        0
    } else {
        2
    };
    let mut paths: Vec<String> = a[2..]
        .iter()
        .filter(|x| *x != "--overwrite" && *x != "--skip")
        .cloned()
        .collect();
    let dest = if op == 2 {
        String::new()
    } else {
        paths.pop().unwrap_or_default()
    };
    let abs = |p: String| {
        std::path::absolute(&p)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(p)
    };
    let msg = Msg::Job {
        op,
        conflict,
        sources: paths.into_iter().map(abs).collect(),
        dest: if dest.is_empty() { dest } else { abs(dest) },
    };
    Some(match common::child::connect(Role::Ctl) {
        Ok(p) => p.send(&msg).map(|_| 0).unwrap_or(1),
        Err(e) => {
            slog!("job: {e}");
            1
        }
    })
}

fn stop() -> i32 {
    match common::child::connect(Role::Ctl) {
        Ok(p) => p.send(&Msg::Shutdown).map(|_| 0).unwrap_or(1),
        Err(e) => {
            slog!("stop: {e}");
            1
        }
    }
}
