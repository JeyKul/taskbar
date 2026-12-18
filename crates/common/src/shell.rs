//! Shell glue shared by the taskbar, Start menu and Files: open folders in tb-files,
//! create shortcuts, pin/unpin. Pins live in Windows' own pinned folders, so they
//! survive switching between this shell and Explorer.

use crate::wide;
use std::path::{Path, PathBuf};
use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, PostMessageW, RegisterWindowMessageW,
};

/// `name` next to the running exe, if present (all tb-*.exe ship in one folder).
pub fn sibling(name: &str) -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name(name);
    p.exists().then_some(p)
}

/// Lets the process we are about to start (or signal) take the foreground.
pub fn allow_foreground() {
    unsafe { AllowSetForegroundWindow(u32::MAX) }; // ASFW_ANY
}

/// ShellExecute right here (blocks until the launch is handed off). Needs COM on the
/// calling thread. Used by the helper process and the fallback thread of [`exec`].
pub fn exec_now(file: &str, args: &str, verb: Option<&str>, dir: Option<&str>) -> bool {
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
    const SEE_MASK_NOASYNC: u32 = 0x100;
    let (f, a) = (wide(file), wide(args));
    let v = verb.filter(|v| !v.is_empty()).map(wide);
    let d = dir.filter(|d| !d.is_empty()).map(wide);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOASYNC; // we may exit right after: finish DDE/activation first
    sei.lpVerb = v.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    sei.lpFile = f.as_ptr();
    sei.lpParameters = if args.is_empty() {
        std::ptr::null()
    } else {
        a.as_ptr()
    };
    sei.lpDirectory = d.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
    sei.nShow = 1; // SW_SHOWNORMAL
    unsafe { ShellExecuteExW(&mut sei) != 0 }
}

/// Launch `file` (program, document, shortcut, URI) without blocking the caller: the
/// ShellExecute runs in a short-lived helper process (`tb-host --exec`), so a slow or
/// hung launch (DDE, Store app activation, offline network path, a handler that shows
/// UI) never freezes our taskbar/desktop/start menu, and the started program is not
/// our child. Falls back to a worker thread when the helper is missing.
/// Returns false only if the launch could not even be handed off.
pub fn exec(file: &str, args: &str, verb: Option<&str>, dir: Option<&str>) -> bool {
    allow_foreground();
    if let Some(host) = sibling("tb-host.exe") {
        let r = std::process::Command::new(host)
            .args(["--exec", verb.unwrap_or(""), file, args, dir.unwrap_or("")])
            .spawn();
        if r.is_ok() {
            return true;
        }
    }
    let (f, a, v, d) = (
        file.to_string(),
        args.to_string(),
        verb.map(str::to_string),
        dir.map(str::to_string),
    );
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            exec_now(&f, &a, v.as_deref(), d.as_deref());
        })
        .is_ok()
}

/// Entry of `tb-host --exec VERB FILE ARGS DIR` (empty strings = not given).
pub fn exec_main(a: &[String]) -> i32 {
    let get = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    if get(1).is_empty() {
        return 2;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let props = get(0) == "properties";
    if props {
        return if properties_now(get(1)) { 0 } else { 1 };
    }
    let mut cur = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur) };
    if !exec_now(get(1), get(2), Some(get(0)), Some(get(3))) {
        return 1;
    }
    if get(1).starts_with("ms-settings:") {
        settings_to_front(cur);
    }
    0
}

/// Windows Settings is a single window: a new page reuses it wherever it is, often on
/// another monitor behind other windows. Bring it to the monitor that was clicked on.
fn settings_to_front(cur: windows_sys::Win32::Foundation::POINT) {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn child(h: HWND, lp: LPARAM) -> BOOL {
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, cls.as_mut_ptr(), 64) as usize;
        if String::from_utf16_lossy(&cls[..n]) == "Windows.UI.Core.CoreWindow" {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if crate::shell::exe_of(pid)
                .to_lowercase()
                .ends_with("systemsettings.exe")
            {
                *(lp as *mut bool) = true;
                return 0;
            }
        }
        1
    }
    unsafe extern "system" fn top(h: HWND, lp: LPARAM) -> BOOL {
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, cls.as_mut_ptr(), 64) as usize;
        if String::from_utf16_lossy(&cls[..n]) == "ApplicationFrameWindow" {
            let mut is = false;
            EnumChildWindows(h, Some(child), &mut is as *mut bool as LPARAM);
            if is {
                *(lp as *mut HWND) = h;
                return 0;
            }
        }
        1
    }
    // A cold start takes a moment to create the window.
    let mut w: HWND = std::ptr::null_mut();
    for _ in 0..30 {
        unsafe { EnumWindows(Some(top), &mut w as *mut HWND as LPARAM) };
        if !w.is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    if w.is_null() {
        return;
    }
    unsafe {
        if IsIconic(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
        let to = MonitorFromPoint(cur, MONITOR_DEFAULTTONEAREST);
        let from = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
        if to != from {
            let info = |m| {
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                GetMonitorInfoW(m, &mut mi);
                mi.rcWork
            };
            let (a, b) = (info(from), info(to));
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(w, &mut r);
            let ww = (r.right - r.left).min(b.right - b.left);
            let wh = (r.bottom - r.top).min(b.bottom - b.top);
            let x = (b.left + (r.left - a.left)).clamp(b.left, b.right - ww);
            let y = (b.top + (r.top - a.top)).clamp(b.top, b.bottom - wh);
            SetWindowPos(
                w,
                std::ptr::null_mut(),
                x,
                y,
                ww,
                wh,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        if SetForegroundWindow(w) == 0 {
            SwitchToThisWindow(w, 1);
        }
    }
}

pub fn exe_of(pid: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return String::new();
        }
        let mut b = [0u16; 520];
        let mut n = b.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, b.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        if ok {
            String::from_utf16_lossy(&b[..n as usize])
        } else {
            String::new()
        }
    }
}

/// Shows the Properties sheet of `file` and returns once it is closed. The sheet is
/// modeless and lives in this process, so the helper must stay until it goes away.
fn properties_now(file: &str) -> bool {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let (f, v) = (wide(file), wide("properties"));
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_INVOKEIDLIST | 0x100; // | SEE_MASK_NOASYNC
    sei.lpVerb = v.as_ptr();
    sei.lpFile = f.as_ptr();
    sei.nShow = 1;
    if unsafe { ShellExecuteExW(&mut sei) } == 0 {
        return false;
    }
    unsafe extern "system" fn mine(h: HWND, lp: LPARAM) -> BOOL {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == windows_sys::Win32::System::Threading::GetCurrentProcessId()
            && IsWindowVisible(h) != 0
        {
            *(lp as *mut bool) = true;
            return 0;
        }
        1
    }
    let any = || {
        let mut found = false;
        unsafe { EnumWindows(Some(mine), &mut found as *mut bool as LPARAM) };
        found
    };
    // The sheet runs on its own thread; this transient helper only checks twice a
    // second whether it is still open (gives up if it never appears).
    let mut seen = false;
    for i in 0.. {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let open = any();
        seen |= open;
        if (seen && !open) || (!seen && i > 20) {
            break;
        }
    }
    true
}

/// Opens a folder in tb-files (empty path = Computer); Explorer if tb-files is missing.
pub fn open_folder(p: &Path) {
    allow_foreground();
    if let Some(exe) = sibling("tb-files.exe") {
        let mut c = std::process::Command::new(exe);
        if !p.as_os_str().is_empty() {
            c.arg(p);
        }
        if c.spawn().is_ok() {
            return;
        }
    }
    let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
}

/// Writes a .lnk at `link` pointing to `target`.
pub fn make_link(target: &Path, link: &Path) -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(sl) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        if sl
            .SetPath(&HSTRING::from(target.to_string_lossy().as_ref()))
            .is_err()
        {
            return false;
        }
        if let Some(d) = target.parent() {
            let _ = sl.SetWorkingDirectory(&HSTRING::from(d.to_string_lossy().as_ref()));
        }
        let Ok(pf) = sl.cast::<IPersistFile>() else {
            return false;
        };
        pf.Save(&HSTRING::from(link.to_string_lossy().as_ref()), true)
            .is_ok()
    }
}

fn pinned(kind: &str) -> Option<PathBuf> {
    let a = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(a)
            .join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned")
            .join(kind),
    )
}

/// `...\User Pinned\TaskBar`
pub fn taskbar_pins() -> Option<PathBuf> {
    pinned("TaskBar")
}

/// `...\User Pinned\StartMenu`
pub fn start_pins() -> Option<PathBuf> {
    pinned("StartMenu")
}

/// Shortcut name a pin of `src` gets: the .lnk's own name, else "<stem>.lnk".
fn link_name(src: &Path) -> String {
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Shortcut".into());
    format!("{stem}.lnk")
}

pub fn is_pinned(dir: &Path, src: &Path) -> bool {
    if src.parent() == Some(dir) {
        return true;
    }
    dir.join(link_name(src)).exists()
}

/// Pin `src` (a .lnk is copied, anything else gets a new shortcut) into `dir`.
pub fn pin(dir: &Path, src: &Path) -> bool {
    let _ = std::fs::create_dir_all(dir);
    let dst = dir.join(link_name(src));
    let ok = if src
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    {
        std::fs::copy(src, &dst).is_ok()
    } else {
        make_link(src, &dst)
    };
    notify_pins_changed();
    ok
}

pub fn unpin(dir: &Path, src: &Path) {
    let p = if src.parent() == Some(dir) {
        src.to_path_buf()
    } else {
        dir.join(link_name(src))
    };
    let _ = std::fs::remove_file(p);
    notify_pins_changed();
}

/// Tells our taskbar (either class name) to reload pins now.
pub fn notify_pins_changed() {
    unsafe {
        let m = RegisterWindowMessageW(wide("TbPinsChanged").as_ptr());
        for c in ["Shell_TrayWnd", "Tb_TrayWnd"] {
            let h = FindWindowW(wide(c).as_ptr(), std::ptr::null());
            if !h.is_null() {
                PostMessageW(h, m, 0, 0);
            }
        }
    }
}

/// Is `p` something you can pin (a program or shortcut)?
pub fn pinnable(p: &Path) -> bool {
    p.extension().is_some_and(|e| {
        ["exe", "lnk", "bat", "cmd", "msc"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    })
}

/// Target of a .lnk (None for links to non-file targets such as Store apps).
pub fn link_target(link: &Path) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let sl = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf = sl.cast::<IPersistFile>().ok()?;
        pf.Load(
            &HSTRING::from(link.to_string_lossy().as_ref()),
            windows::Win32::System::Com::STGM(0),
        )
        .ok()?;
        let mut buf = [0u16; 520];
        sl.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        if n > 0 {
            let p = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
            // Store app execution alias (WindowsApps\\x.exe): the real exe is inside it.
            return Some(alias_target(&p).unwrap_or(p));
        }
        // No file target (e.g. the "File Explorer" pin): its shell parsing name.
        let pidl = sl.GetIDList().ok()?;
        let name = windows::Win32::UI::Shell::SHGetNameFromIDList(
            pidl,
            windows::Win32::UI::Shell::SIGDN_DESKTOPABSOLUTEPARSING,
        )
        .ok()?;
        windows::Win32::System::Com::CoTaskMemFree(Some(pidl as _));
        let s = name.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as _));
        s.map(PathBuf::from)
    }
}

/// Real exe behind a Store app execution alias (an IO_REPARSE_TAG_APPEXECLINK
/// reparse point holding: package family, app id, target exe, ...).
pub fn alias_target(p: &Path) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
    if !p
        .to_string_lossy()
        .to_lowercase()
        .contains("\\microsoft\\windowsapps\\")
    {
        return None;
    }
    unsafe {
        let w = wide(&p.to_string_lossy());
        let h = CreateFileW(
            w.as_ptr(),
            0,
            FILE_SHARE_READ,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut buf = vec![0u8; 16 * 1024];
        let mut got = 0u32;
        let ok = DeviceIoControl(
            h,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buf.as_mut_ptr() as _,
            buf.len() as u32,
            &mut got,
            std::ptr::null_mut(),
        );
        CloseHandle(h);
        if ok == 0
            || got < 12
            || u32::from_le_bytes(buf[0..4].try_into().ok()?) != IO_REPARSE_TAG_APPEXECLINK
        {
            return None;
        }
        // tag u32, length u16, reserved u16, version u32, then NUL-separated UTF-16 strings
        let words: Vec<u16> = buf[12..got as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let strings: Vec<String> = words
            .split(|&c| c == 0)
            .map(String::from_utf16_lossy)
            .collect();
        strings.get(2).filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

/// An installed font family (e.g. "Segoe Fluent Icons").
pub fn font_exists(name: &str) -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe extern "system" fn found(
        _: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        lp: windows_sys::Win32::Foundation::LPARAM,
    ) -> i32 {
        *(lp as *mut bool) = true;
        0
    }
    let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
    lf.lfCharSet = DEFAULT_CHARSET as u8;
    for (i, ch) in name.encode_utf16().take(31).enumerate() {
        lf.lfFaceName[i] = ch;
    }
    let mut ok = false;
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        EnumFontFamiliesExW(dc, &lf, Some(found), &mut ok as *mut bool as isize, 0);
        ReleaseDC(std::ptr::null_mut(), dc);
    }
    ok
}
