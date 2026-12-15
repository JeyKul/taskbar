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
fn stop() -> i32 {
    match common::child::connect(Role::Ctl) {
        Ok(p) => p.send(&Msg::Shutdown).map(|_| 0).unwrap_or(1),
        Err(e) => {
            slog!("stop: {e}");
            1
        }
    }
}
