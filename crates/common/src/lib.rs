//! Shared code for all Taskbar processes: IPC protocol, pipes, logging, single-instance.

pub mod anim;
pub mod apphost;
pub mod assoc;
pub mod audio;
pub mod backdrop;
pub mod bt;
pub mod child;
pub mod log;
pub mod look;
pub mod menuicon;
pub mod net;
pub mod pipe;
pub mod proto;
pub mod reg;
pub mod search;
pub mod shell;
pub mod tbopts;
pub mod wifi;

pub use proto::{Msg, Role};

use std::path::PathBuf;
use std::ptr::null;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};

/// Remote desktop session (no GPU composition worth animating): skip fades and glass.
pub fn remote() -> bool {
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            0x1000, /* SM_REMOTESESSION */
        ) != 0
    }
}

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Read a NUL-terminated UTF-16 string (null = empty).
pub fn pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

pub fn session_id() -> u32 {
    let mut s = 0u32;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut s) };
    s
}

/// Pipe names are machine-global, so the session id is part of the name.
pub fn host_pipe_name() -> String {
    format!(r"\\.\pipe\taskbar.{}.host", session_id())
}

/// `%LOCALAPPDATA%\Taskbar`
pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Taskbar")
}

/// Held for the process lifetime; releases the named mutex on drop.
pub struct Instance(HANDLE);

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Per-session single instance (`Local\Taskbar.<name>`). `None` = another instance runs.
pub fn single_instance(name: &str) -> Option<Instance> {
    let w = wide(&format!(r"Local\Taskbar.{name}"));
    unsafe {
        let h = CreateMutexW(null(), 0, w.as_ptr());
        if h.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(h);
            return None;
        }
        Some(Instance(h))
    }
}
