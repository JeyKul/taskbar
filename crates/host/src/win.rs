//! Thin Win32 helpers for the host.

use common::wide;
use std::path::Path;
use std::process::Command;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, OpenEventW, OpenProcess, SetEvent, TerminateProcess,
    WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, STARTUPINFOW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, RegisterWindowMessageW, SendNotifyMessageW, SM_CLEANBOOT, SW_SHOWNORMAL,
};

const VK_SHIFT: i32 = 0x10;
const HWND_BROADCAST: HWND = 0xffff as HWND;

pub fn shift_down() -> bool {
    (unsafe { GetAsyncKeyState(VK_SHIFT) } as u16) & 0x8000 != 0
}

pub fn safe_mode() -> bool {
    unsafe { GetSystemMetrics(SM_CLEANBOOT) != 0 }
}

/// Start ShellAppRuntime (Store app host) while nobody owns the shell window yet, so
/// packaged apps can activate. See common::apphost.
pub fn start_app_runtime() {
    use common::apphost::{self, EXE};
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let exe = Path::new(&windir).join(r"System32\ShellAppRuntime.exe");
    if !exe.is_file() {
        return;
    }
    match apphost::shell_window_owner() {
        Some(o) if o == EXE => {
            apphost::hide_its_windows();
            return;
        }
        Some(o) => {
            common::slog!("shell window owned by {o}: ShellAppRuntime not started");
            return;
        }
        None => {}
    }
    apphost::mark_run_done();
    if let Err(e) = Command::new(&exe).spawn() {
        common::slog!("ShellAppRuntime: {e}");
        return;
    }
    // One-shot wait at startup (it owns the shell window within ~100 ms).
    let t = std::time::Instant::now();
    while t.elapsed() < std::time::Duration::from_secs(5) {
        if apphost::shell_window_owner().as_deref() == Some(EXE) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    apphost::hide_its_windows();
    common::slog!(
        "ShellAppRuntime: owner={:?} after {} ms",
        apphost::shell_window_owner(),
        t.elapsed().as_millis()
    );
}

/// Explorer will not become the shell while ShellAppRuntime owns the shell window.
pub fn stop_app_runtime() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    if common::apphost::shell_window_owner().as_deref() != Some(common::apphost::EXE) {
        return;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) };
    if pid != 0 {
        terminate(pid);
    }
}

pub fn spawn_explorer() {
    stop_app_runtime();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    if let Err(e) = Command::new(format!(r"{windir}\explorer.exe")).spawn() {
        common::slog!("explorer fallback failed: {e}");
    }
}

/// Tell every top-level window the taskbar (re)appeared, so apps re-add tray icons.
pub fn broadcast_taskbar_created() {
    unsafe {
        let m = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        if m != 0 {
            SendNotifyMessageW(HWND_BROADCAST, m, 0, 0);
        }
    }
}

/// Winlogon waits for this event before hiding the welcome screen.
pub fn signal_shell_ready() {
    unsafe {
        let h = OpenEventW(
            EVENT_MODIFY_STATE,
            0,
            wide("msgina: ShellReadyEvent").as_ptr(),
        );
        if !h.is_null() {
            SetEvent(h);
            CloseHandle(h);
        }
    }
}

/// Block until `pid` exits; returns its exit code. `None` if it cannot be opened.
pub fn wait_pid(pid: u32) -> Option<u32> {
    unsafe {
        let h = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if h.is_null() {
            return None;
        }
        WaitForSingleObject(h, INFINITE);
        let mut code = 0u32;
        GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        Some(code)
    }
}

pub fn terminate(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

pub fn com_init() {
    unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _,
        )
    };
}

pub fn expand_env(s: &str) -> String {
    let src = wide(s);
    unsafe {
        let n = ExpandEnvironmentStringsW(src.as_ptr(), null_mut(), 0);
        if n == 0 {
            return s.to_string();
        }
        let mut buf = vec![0u16; n as usize];
        let m = ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), n);
        if m == 0 || m > n {
            return s.to_string();
        }
        String::from_utf16_lossy(&buf[..(m as usize).saturating_sub(1)])
    }
}

/// Run a raw command line like explorer does for Run keys (CreateProcess path heuristics).
pub fn launch(cmdline: &str, wait: bool) -> bool {
    let mut cmd = wide(cmdline);
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(
            null(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            null(),
            &si,
            &mut pi,
        ) == 0
        {
            return false;
        }
        if wait {
            WaitForSingleObject(pi.hProcess, INFINITE);
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        true
    }
}

/// ShellExecute "open" (shortcuts, documents). Needs COM on the calling thread.
pub fn shell_open(path: &Path) -> bool {
    let f = wide(&path.to_string_lossy());
    let op = wide("open");
    let r = unsafe {
        ShellExecuteW(
            null_mut(),
            op.as_ptr(),
            f.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    r as isize > 32
}
