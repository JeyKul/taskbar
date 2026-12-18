//! Tiny append-only file log: `%LOCALAPPDATA%\Taskbar\logs\<name>.log`, rotated at 1 MiB.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

pub fn init(name: &str) {
    let dir = crate::data_dir().join("logs");
    let _ = fs::create_dir_all(&dir);
    let p = dir.join(format!("{name}.log"));
    if fs::metadata(&p).map(|m| m.len() > 1 << 20).unwrap_or(false) {
        let _ = fs::rename(&p, dir.join(format!("{name}.old.log")));
    }
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&p) {
        let _ = LOG.set(Mutex::new(f));
    }
}

pub fn write(args: std::fmt::Arguments) {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Some(m) = LOG.get() {
        if let Ok(mut f) = m.lock() {
            let _ = writeln!(f, "{t} [{}] {args}", std::process::id());
        }
    }
    #[cfg(debug_assertions)]
    eprintln!("{args}");
}

#[macro_export]
macro_rules! slog {
    ($($a:tt)*) => { $crate::log::write(format_args!($($a)*)) };
}
