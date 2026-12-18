//! tb-compositor: shader backdrops for our app windows (protocol: common::backdrop).
//!
//! One process for all windows, so only it loads the GPU driver (tens of MB): the apps
//! stay small. Started by the first app that asks; quits 30 s after the last window left.
//! If it dies, the apps notice (process handle) and fall back to DWM glass.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gpu;
mod wall;

use common::backdrop::{self as proto, Attach};
use common::wide;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows::Win32::Foundation::HWND as WHWND;
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_FRAME: u32 = WM_APP + 20; // wParam = monitor
const WM_MOVED: u32 = WM_APP + 21; // wParam = app window
const TIMER_IDLE: usize = 1;
const IDLE_MS: u32 = 30_000;

struct Client {
    t: gpu::Target,
    pid: u32,
    gen: u32,
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    mon: HMONITOR,
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                UnmapViewOfFile(self.view);
            }
            if !self.map.is_null() {
                CloseHandle(self.map);
            }
        }
    }
}

struct State {
    h: HWND,
    gpu: Option<gpu::Gpu>,
    clients: Vec<Client>,
    hooks: Vec<(u32, HWINEVENTHOOK)>,
}

static mut STATE: Option<State> = None;

#[allow(static_mut_refs)]
fn st() -> &'static mut State {
    unsafe { STATE.as_mut().unwrap() }
}

fn main() {
    common::log::init("compositor");
    let Some(_one) = common::single_instance("compositor") else {
        return;
    };
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(-4isize as _); // per-monitor v2: physical px
        let _ = windows::Win32::System::WinRT::RoInitialize(
            windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
        );
        let cls = wide(proto::CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        );
        if h.is_null() {
            common::log::write(format_args!("no window"));
            return;
        }
        // Message-only windows get no broadcasts: a hidden one hears wallpaper and display changes.
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            cls.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        STATE = Some(State {
            h,
            gpu: None,
            clients: Vec::new(),
            hooks: Vec::new(),
        });
        SetTimer(h, TIMER_IDLE, IDLE_MS, None);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&m);
        }
    }
}

fn log_err<T>(what: &str, r: gpu::Result<T>) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(e) => {
            common::log::write(format_args!("{what}: {e}"));
            None
        }
    }
}

/// Validate a request: a real window of the sending process, sane size, known version.
fn read_attach(cd: &COPYDATASTRUCT) -> Option<(Attach, HWND, u32, String)> {
    if cd.cbData as usize != size_of::<Attach>() || cd.lpData.is_null() {
        return None;
    }
    let a = unsafe { std::ptr::read_unaligned(cd.lpData as *const Attach) };
    if a.version != proto::VERSION
        || a.w == 0
        || a.h == 0
        || a.w > proto::MAX_SIDE
        || a.h > proto::MAX_SIDE
    {
        return None;
    }
    let h = a.hwnd as usize as HWND;
    if unsafe { IsWindow(h) } == 0 {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    let n = a
        .shader
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(a.shader.len());
    let shader = String::from_utf16_lossy(&a.shader[..n]);
    if pid == 0 || !proto::valid_shader(&shader) {
        return None;
    }
    Some((a, h, pid, shader))
}

/// Map the app's pixel section (read only). The size check is MapViewOfFile's: a smaller
/// section than w * h * 4 fails.
fn map(hwnd: u64, gen: u32, w: u32, h: u32) -> Option<(HANDLE, MEMORY_MAPPED_VIEW_ADDRESS)> {
    let name = wide(&proto::mapping_name(hwnd, gen));
    unsafe {
        let m = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
        if m.is_null() {
            return None;
        }
        let v = MapViewOfFile(m, FILE_MAP_READ, 0, 0, (w as usize) * (h as usize) * 4);
        if v.Value.is_null() {
            CloseHandle(m);
            return None;
        }
        Some((m, v))
    }
}

unsafe extern "system" fn on_move(
    _: HWINEVENTHOOK,
    _ev: u32,
    h: HWND,
    obj: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if obj == 0 /* OBJID_WINDOW */ && child == 0 && st().clients.iter().any(|c| c.t.hwnd.0 == h) {
        PostMessageW(st().h, WM_MOVED, h as usize, 0);
    }
}

fn hook_pid(pid: u32) {
    let s = st();
    if s.hooks.iter().any(|&(p, _)| p == pid) {
        return;
    }
    // EVENT_OBJECT_LOCATIONCHANGE, out of context: no code goes into the app.
    let k = unsafe { SetWinEventHook(0x800B, 0x800B, null_mut(), Some(on_move), pid, 0, 0) };
    if !k.is_null() {
        s.hooks.push((pid, k));
    }
}

/// Drop hooks and captures nobody needs; start the idle timer when empty.
fn tidy() {
    let s = st();
    s.clients.retain(|c| unsafe { IsWindow(c.t.hwnd.0) } != 0);
    let pids: Vec<u32> = s.clients.iter().map(|c| c.pid).collect();
    s.hooks.retain(|&(p, k)| {
        let keep = pids.contains(&p);
        if !keep {
            unsafe { UnhookWinEvent(k) };
        }
        keep
    });
    let mons: Vec<(HMONITOR, bool)> = s.clients.iter().map(|c| (c.mon, c.t.wall)).collect();
    if let Some(g) = s.gpu.as_mut() {
        g.prune_captures(&mons);
    }
    if s.clients.is_empty() {
        s.gpu = None; // the driver's memory goes with the device
        unsafe { SetTimer(s.h, TIMER_IDLE, IDLE_MS, None) };
    }
}

fn follow(i: usize) {
    let s = st();
    let m = unsafe { MonitorFromWindow(s.clients[i].t.hwnd, MONITOR_DEFAULTTONEAREST) };
    let Some(g) = s.gpu.as_mut() else { return };
    if m != s.clients[i].mon {
        s.clients[i].mon = m;
        let wall = s.clients[i].t.wall;
        log_err("capture", g.ensure_capture(m, wall, s.h as usize, WM_FRAME));
        tidy();
    }
}

fn redraw(i: usize) {
    let s = st();
    let Some(g) = s.gpu.as_mut() else { return };
    log_err("present", g.present(&s.clients[i].t)); // logged; the next frame tries again
}

unsafe fn attach(cd: &COPYDATASTRUCT) -> LRESULT {
    let Some((a, hwnd, pid, shader)) = read_attach(cd) else {
        return 0;
    };
    let s = st();
    KillTimer(s.h, TIMER_IDLE);
    if s.gpu.is_none() {
        s.gpu = log_err("gpu", gpu::Gpu::new());
    }
    let Some(g) = s.gpu.as_mut() else { return 0 };
    s.clients.retain(|c| c.t.hwnd.0 != hwnd); // re-attach replaces
    let Some((map, view)) = map(a.hwnd, a.gen, a.w, a.h) else {
        return 0;
    };
    let dark = a.dark != 0;
    let acc = common::look::accent(dark).unwrap_or(if dark { 0x00D8A060 } else { 0x00B85F00 });
    let ch = |s: u32| ((acc >> s) & 0xFF) as f32 / 255.0;
    let tint = [ch(0), ch(8), ch(16), common::look::tint() as f32 / 100.0];
    // Liquid knobs (0..1); other shaders get zeros (their own blur).
    let fx = if shader == "liquid" {
        let k = common::look::liquid().map(|v| v as f32 / 100.0);
        [k[0], k[1], k[2], k[3].max(0.02)] // blur 0 = nearly sharp, not "shader default"
    } else {
        [0.0; 4]
    };
    let Some(mut t) = log_err(
        "target",
        g.target(WHWND(hwnd), a.w, a.h, dark, &shader, tint, fx),
    ) else {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    };
    t.wall = common::look::wallpaper_backdrop();
    // The surface handle goes to the app's process.
    let proc = OpenProcess(PROCESS_DUP_HANDLE, 0, pid);
    if proc.is_null() {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    }
    let mut out: HANDLE = null_mut();
    let ok = DuplicateHandle(
        GetCurrentProcess(),
        t.handle.0,
        proc,
        &mut out,
        0,
        0,
        DUPLICATE_SAME_ACCESS,
    );
    CloseHandle(proc);
    if ok == 0 {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    }
    let mon = MonitorFromWindow(WHWND(hwnd), MONITOR_DEFAULTTONEAREST);
    log_err(
        "capture",
        g.ensure_capture(mon, t.wall, s.h as usize, WM_FRAME),
    );
    s.clients.push(Client {
        t,
        pid,
        gen: a.gen,
        map,
        view,
        mon,
    });
    hook_pid(pid);
    common::log::write(format_args!(
        "attach {hwnd:?} pid {pid} {}x{} {shader}{}",
        a.w,
        a.h,
        if s.clients.last().is_some_and(|c| c.t.wall) {
            " (wallpaper)"
        } else {
            ""
        }
    ));
    out as LRESULT
}

unsafe fn resize(cd: &COPYDATASTRUCT) -> LRESULT {
    let Some((a, hwnd, _, _)) = read_attach(cd) else {
        return 0;
    };
    let s = st();
    let Some(i) = s.clients.iter().position(|c| c.t.hwnd.0 == hwnd) else {
        return 0;
    };
    let Some((map, view)) = map(a.hwnd, a.gen, a.w, a.h) else {
        return 0;
    };
    let Some(g) = s.gpu.as_mut() else { return 0 };
    let c = &mut s.clients[i];
    if log_err("resize", g.resize(&mut c.t, a.w, a.h)).is_none() {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    }
    UnmapViewOfFile(c.view);
    CloseHandle(c.map);
    c.map = map;
    c.view = view;
    c.gen = a.gen;
    1
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    #[allow(static_mut_refs)]
    if STATE.is_none() {
        return DefWindowProcW(h, m, wp, lp);
    }
    let s = st();
    let find = |hw: usize| s.clients.iter().position(|c| c.t.hwnd.0 as usize == hw);
    match m {
        WM_COPYDATA => {
            let cd = &*(lp as *const COPYDATASTRUCT);
            match cd.dwData {
                proto::CD_ATTACH => attach(cd),
                proto::CD_RESIZE => resize(cd),
                _ => 0,
            }
        }
        proto::WM_CONTENT => {
            if let Some(i) = find(wp) {
                let c = &mut s.clients[i];
                if let Some(g) = s.gpu.as_ref() {
                    g.upload(&mut c.t, c.view.Value as *const u8);
                }
                redraw(i);
            }
            0
        }
        proto::WM_DETACH => {
            if let Some(i) = find(wp) {
                s.clients.remove(i);
                tidy();
            }
            0
        }
        proto::WM_DUMP => {
            if let (Some(i), Some(g)) = (find(wp), s.gpu.as_mut()) {
                log_err(
                    "dump",
                    g.dump(
                        &s.clients[i].t,
                        &common::data_dir().join("logs").join("backdrop.bmp"),
                    ),
                );
            }
            0
        }
        WM_MOVED => {
            if let Some(i) = find(wp) {
                follow(i);
                if let Some(i) = find(wp) {
                    redraw(i);
                }
            }
            0
        }
        WM_FRAME => {
            let mon = HMONITOR(wp as _);
            let fresh = s
                .gpu
                .as_mut()
                .map(|g| log_err("frame", g.on_frame(mon)).unwrap_or(false))
                .unwrap_or(false);
            if fresh {
                let on: Vec<usize> = (0..s.clients.len())
                    .filter(|&i| s.clients[i].mon == mon && s.clients[i].t.has_content)
                    .collect();
                for i in on.into_iter().rev() {
                    redraw(i);
                }
            }
            0
        }

        // New wallpaper (SPI_SETDESKWALLPAPER) or monitors changed: reload the pictures.
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE if m == WM_DISPLAYCHANGE || wp == 0x14 => {
            if let Some(g) = s.gpu.as_mut() {
                g.drop_wallpapers();
                for i in 0..s.clients.len() {
                    if s.clients[i].t.wall {
                        let (mon, h0) = (s.clients[i].mon, s.h as usize);
                        log_err("capture", g.ensure_capture(mon, true, h0, WM_FRAME));
                    }
                }
            }
            for i in (0..s.clients.len()).rev() {
                if s.clients[i].t.wall {
                    redraw(i);
                }
            }
            0
        }
        WM_TIMER if wp == TIMER_IDLE => {
            KillTimer(h, TIMER_IDLE);
            tidy();
            if s.clients.is_empty() {
                PostQuitMessage(0);
            }
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
