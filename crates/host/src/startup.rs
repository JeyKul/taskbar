//! Shell startup duties: RunOnce, Run, Startup folders. Once per logon, never in safe mode.

use crate::reg::{self, Key};
use crate::win;
use common::slog;
use std::path::PathBuf;
use std::thread;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY,
    KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUNONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

pub fn run() {
    if win::safe_mode() {
        slog!("safe mode: skipping startup apps");
        return;
    }
    if !reg::first_run_this_logon() {
        slog!("startup apps already ran this logon");
        return;
    }
    let _ = thread::Builder::new().name("startup".into()).spawn(|| {
        win::com_init();
        run_once(HKEY_LOCAL_MACHINE, true); // needs admin; silently skipped otherwise
        run_once(HKEY_CURRENT_USER, false);
        run_key(HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "Run");
        run_key(HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, "Run32");
        run_key(HKEY_CURRENT_USER, 0, "Run");
        if let Some(d) = std::env::var_os("APPDATA") {
            folder(PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs\Startup"));
        }
        if let Some(d) = std::env::var_os("ProgramData") {
            folder(PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs\StartUp"));
        }
        slog!("startup apps done");
    });
}

fn command(ty: u32, data: &[u8]) -> String {
    let s = reg::sz(data);
    if ty == REG_EXPAND_SZ {
        win::expand_env(&s)
    } else {
        s
    }
}

fn is_string(ty: u32) -> bool {
    ty == REG_SZ || ty == REG_EXPAND_SZ
}

/// Task Manager "disabled" flag: odd first byte in StartupApproved (either hive).
fn approved(sub: &str, name: &str) -> bool {
    let path = format!(r"{APPROVED}\{sub}");
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some((_, b)) = Key::open(root, &path, KEY_READ).and_then(|k| k.get(name)) {
            if b.first().is_some_and(|x| x & 1 != 0) {
                return false;
            }
        }
    }
    true
}

/// RunOnce: delete before run, or after run for names starting with '!'.
fn run_once(root: HKEY, wait: bool) {
    let Some(k) = Key::open(root, RUNONCE, KEY_READ | KEY_SET_VALUE) else {
        return;
    };
    let mut vals = k.values();
    vals.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, ty, data) in vals {
        if name.is_empty() || !is_string(ty) {
            continue;
        }
        let late = name.starts_with('!');
        if !late {
            k.delete_value(&name);
        }
        let ok = win::launch(&command(ty, &data), wait);
        slog!("runonce {name}: {ok}");
        if late {
            k.delete_value(&name);
        }
    }
}

fn run_key(root: HKEY, wow: u32, approved_sub: &str) {
    let Some(k) = Key::open(root, RUN, KEY_READ | wow) else {
        return;
    };
    for (name, ty, data) in k.values() {
        if name.is_empty() || !is_string(ty) {
            continue;
        }
        if !approved(approved_sub, &name) {
            slog!("run {name}: disabled");
            continue;
        }
        let ok = win::launch(&command(ty, &data), false);
        slog!("run {name}: {ok}");
    }
}

fn folder(dir: PathBuf) {
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("desktop.ini") || !approved("StartupFolder", &name) {
            continue;
        }
        let ok = win::shell_open(&e.path());
        slog!("startup folder {name}: {ok}");
    }
}
