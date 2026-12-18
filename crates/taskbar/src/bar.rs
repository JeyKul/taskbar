//! The bar window: docking, painting, hit testing, input, shell hook.
//!
//! State lives in a thread-local and is only touched through `with`, which uses
//! `try_borrow_mut`: a re-entrant message (e.g. sent while we wait in SendMessage)
//! falls back to DefWindowProc instead of panicking (panic = abort).

use crate::overflow;
use crate::pins;
use crate::tasks::{self, Task};
use crate::theme::{Theme, W7_FLAT};
use crate::thumbs;
use crate::tray::{self, TrayIcon};
use crate::{keyhook, start7, startmenu, sys, tip, volume};
use common::shell;
use common::{slog, wide};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SYSTEMTIME, WPARAM};
use windows_sys::Win32::Globalization::{
    GetDateFormatEx, GetTimeFormatEx, DATE_LONGDATE, DATE_SHORTDATE, TIME_NOSECONDS,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    InvalidateRect, ScreenToClient, SelectObject, SetBkMode, SetTextColor, DT_BOTTOM, DT_CENTER,
    DT_SINGLELINE, DT_TOP, HDC, HFONT, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::Graphics::Gdi::{CreatePen, LineTo, MoveToEx, PS_SOLID};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{
    SHAppBarMessage, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABN_POSCHANGED,
    APPBARDATA,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DeregisterShellHookWindow,
    DestroyMenu, DestroyWindow, DispatchMessageW, DrawIconEx, GetMessageW, GetSystemMetrics,
    IsIconic, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterShellHookWindow, RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TrackPopupMenu, TranslateMessage, DI_NORMAL, HWND_TOPMOST,
    IDC_ARROW, MA_NOACTIVATE, MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SPIF_SENDCHANGE, SPI_SETWORKAREA, SWP_NOACTIVATE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WM_CLOSE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSEXW, WS_CLIPCHILDREN,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CascadeWindows, IsZoomed, TileWindows, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, WM_SYSCOMMAND};
use windows_sys::Win32::UI::WindowsAndMessaging::{SendNotifyMessageW, HWND_BROADCAST};
use windows_sys::Win32::UI::WindowsAndMessaging::{SetCursor, HICON, IDC_SIZEALL};

static PINSMSG: AtomicU32 = AtomicU32::new(0);
static BAR: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, ShowWindowAsync, CS_DBLCLKS, HMENU, WM_COPYDATA, WM_DRAWITEM, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
};

const APPBAR_CB: u32 = WM_USER + 1;
const TIMER_CLOCK: usize = 1;
const TIMER_OPTS: usize = 0x7B01;
/// One-shot, a few seconds after start: give back pages startup touched.
const TIMER_TRIM: usize = 7;
/// Device changes settle: re-read Bluetooth connections once.
const TIMER_BT: usize = 9;
/// Hover fades (W7: quick in, slower out).
const TIMER_ANIM: usize = 8;
const FADE_IN_MS: f32 = 90.0;
const FADE_OUT_MS: f32 = 220.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TIP: usize = 2;
const TIP_DELAY_MS: u32 = 500;
static SHELLHOOK: AtomicU32 = AtomicU32::new(0);

/// COPYDATASTRUCT (x64 layout), declared locally to avoid another feature.
#[repr(C)]
struct CopyData {
    dw_data: usize,
    cb_data: u32,
    lp_data: *const u8,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    None,
    Start,
    Pin(usize),
    Task(usize),
    Tray(usize),
    Chevron,
    ShowDesk,
    Bt,
    Net,
    Vol,
    Clock,
}

struct State {
    shell: bool,
    dpi: u32,
    font: HFONT,
    tasks: Vec<Task>,
    active: HWND,
    hover: Hit,
    /// Hover highlight strength per element, 0..1, animated toward the hovered one.
    glow: Vec<(Hit, f32)>,
    anim_at: Option<std::time::Instant>,
    tracking: bool,
    theme: &'static Theme,
    width: i32,
    height: i32,
    tray: Vec<TrayIcon>,
    /// Windows minimized by "Show desktop", restored on the next click.
    desk: Vec<HWND>,
    /// NL_NETWORK_CONNECTIVITY_LEVEL_HINT
    net: i32,
    link: sys::Link,
    /// A Bluetooth radio is on: show its icon left of network.
    bt: bool,
    /// A Bluetooth device is connected: dots beside the glyph.
    bt_conn: bool,
    pins: Vec<pins::Pin>,
    pin_stamp: pins::Stamp,
    /// Keys of tray icons the user moved to the overflow popup.
    tray_hidden: HashSet<String>,
    /// Tray icon being pressed/dragged: (index, start x, start y, moved).
    drag: Option<(usize, i32, i32, bool)>,
}

thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    ST.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl State {
    fn px(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }
    fn start_rect(&self) -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: self.px(self.theme.start_w),
            bottom: self.height,
        }
    }
    fn showdesk_rect(&self) -> RECT {
        RECT {
            left: self.width - self.px(self.theme.showdesk_w),
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }
    fn clock_rect(&self) -> RECT {
        let r = self.showdesk_rect().left;
        RECT {
            left: r - self.px(self.theme.clock_w),
            top: 0,
            right: r,
            bottom: self.height,
        }
    }
    /// Indices of visible tray icons, left to right.
    fn tray_visible(&self) -> Vec<usize> {
        (0..self.tray.len())
            .filter(|&i| {
                !self.tray[i].hidden
                    && !self.tray[i].icon.is_null()
                    && !self.tray_hidden.contains(&self.tray[i].key)
            })
            .collect()
    }
    /// Icons the user hid: shown in the overflow popup.
    pub fn overflow(&self) -> Vec<usize> {
        (0..self.tray.len())
            .filter(|&i| {
                !self.tray[i].hidden
                    && !self.tray[i].icon.is_null()
                    && self.tray_hidden.contains(&self.tray[i].key)
            })
            .collect()
    }
    /// Width of the "show hidden icons" chevron (0 when there is nothing to show).
    fn chev_w(&self) -> i32 {
        if !self.overflow().is_empty() || self.drag.is_some_and(|d| d.3) {
            self.px(self.theme.tray_cell)
        } else {
            0
        }
    }
    fn chevron_rect(&self) -> RECT {
        let l = self.tray_left() + self.px(self.theme.gap * 3);
        RECT {
            left: l,
            top: 0,
            right: l + self.chev_w(),
            bottom: self.height,
        }
    }
    /// System icons (0 = network, 1 = volume) sit between app icons and the clock.
    /// Network and volume get wider cells than tray icons: room to breathe.
    fn sys_cell(&self) -> i32 {
        self.px(self.theme.tray_cell + 6)
    }
    fn sys_left(&self) -> i32 {
        self.clock_rect().left - (2 + self.bt as i32) * self.sys_cell()
    }
    fn sys_rect(&self, k: i32) -> RECT {
        let c = self.sys_cell();
        let l = self.clock_rect().left - 2 * c + k * c; // k = -1: Bluetooth
        RECT {
            left: l,
            top: 0,
            right: l + c,
            bottom: self.height,
        }
    }
    fn tray_left(&self) -> i32 {
        let n = self.tray_visible().len() as i32;
        self.sys_left()
            - n * self.px(self.theme.tray_cell)
            - self.px(self.theme.gap * 3)
            - self.chev_w()
    }
    /// Rect of the k-th visible tray icon.
    fn tray_rect(&self, k: usize) -> RECT {
        let c = self.px(self.theme.tray_cell);
        let l = self.tray_left() + self.px(self.theme.gap * 3) + self.chev_w() + k as i32 * c;
        RECT {
            left: l,
            top: 0,
            right: l + c,
            bottom: self.height,
        }
    }
    fn pin_rect(&self, i: usize) -> RECT {
        let w = self.px(self.theme.task_w);
        let l = self.px(self.theme.start_w + self.theme.gap) + i as i32 * w;
        RECT {
            left: l,
            top: 0,
            right: l + w,
            bottom: self.height,
        }
    }
    /// The pin a task's window belongs to (Windows 7: one button per pinned program).
    /// Hover strength of `h` (0..1).
    fn g(&self, h: Hit) -> f32 {
        self.glow.iter().find(|e| e.0 == h).map_or(0.0, |e| e.1)
    }
    /// Advances the hover fades; true while something still moves.
    fn step_glow(&mut self) -> bool {
        let now = std::time::Instant::now();
        let dt = self
            .anim_at
            .map_or(16.0, |t| now.duration_since(t).as_secs_f32() * 1000.0)
            .min(50.0);
        self.anim_at = Some(now);
        let cur = self.hover;
        if cur != Hit::None && !self.glow.iter().any(|e| e.0 == cur) {
            self.glow.push((cur, 0.0));
        }
        let mut moving = false;
        for e in &mut self.glow {
            if e.0 == cur {
                e.1 = (e.1 + dt / FADE_IN_MS).min(1.0);
                moving |= e.1 < 1.0;
            } else {
                e.1 = (e.1 - dt / FADE_OUT_MS).max(0.0);
                moving |= e.1 > 0.0;
            }
        }
        self.glow.retain(|e| e.1 > 0.0 || e.0 == cur);
        moving
    }
    fn pin_of(&self, task: usize) -> Option<usize> {
        let e = &self.tasks.get(task)?.exe;
        self.pins.iter().position(|p| p.owns(e))
    }
    /// Windows (task indices) shown on pin `p`.
    fn pin_windows(&self, p: usize) -> Vec<usize> {
        let Some(pin) = self.pins.get(p) else {
            return Vec::new();
        };
        (0..self.tasks.len())
            .filter(|&i| pin.owns(&self.tasks[i].exe))
            .collect()
    }
    /// Tasks that get their own button (not merged into a pin).
    fn free_tasks(&self) -> Vec<usize> {
        (0..self.tasks.len())
            .filter(|&i| self.pin_of(i).is_none())
            .collect()
    }
    fn task_rect(&self, i: usize) -> RECT {
        if let Some(p) = self.pin_of(i) {
            return self.pin_rect(p);
        }
        let k = self.free_tasks().iter().position(|&x| x == i).unwrap_or(0);
        let w = self.px(self.theme.task_w);
        let pins = self.pins.len() as i32;
        let sep = if pins > 0 {
            self.px(self.theme.gap * 2)
        } else {
            0
        };
        let l = self.px(self.theme.start_w + self.theme.gap) + pins * w + sep + k as i32 * w;
        RECT {
            left: l,
            top: 0,
            right: l + w,
            bottom: self.height,
        }
    }
    fn hit(&self, x: i32) -> Hit {
        if x < self.start_rect().right {
            return Hit::Start;
        }
        if x >= self.showdesk_rect().left {
            return Hit::ShowDesk;
        }
        if x >= self.clock_rect().left {
            return Hit::Clock;
        }
        if x >= self.sys_left() {
            return if x < self.sys_rect(0).left {
                Hit::Bt
            } else if x < self.sys_rect(1).left {
                Hit::Net
            } else {
                Hit::Vol
            };
        }
        if x >= self.tray_left() {
            let mut off = x - self.tray_left() - self.px(self.theme.gap * 3);
            if off < 0 {
                return Hit::None;
            }
            if off < self.chev_w() {
                return Hit::Chevron;
            }
            off -= self.chev_w();
            let k = (off / self.px(self.theme.tray_cell).max(1)) as usize;
            return self
                .tray_visible()
                .get(k)
                .map_or(Hit::None, |&i| Hit::Tray(i));
        }
        if let Some(i) = (0..self.pins.len()).find(|&i| {
            let r = self.pin_rect(i);
            x >= r.left && x < r.right
        }) {
            return Hit::Pin(i);
        }
        self.free_tasks()
            .into_iter()
            .find(|&i| {
                let r = self.task_rect(i);
                x >= r.left && x < r.right
            })
            .map_or(Hit::None, Hit::Task)
    }
}

fn make_font(dpi: u32) -> HFONT {
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            -(12 * dpi as i32 / 96),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            face.as_ptr(),
        )
    }
}

pub fn create() -> Option<HWND> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _,
        );
        // explorer's bar present = dev mode: own class name, dock at top beside it.
        let shell = !common::apphost::explorer_has("Shell_TrayWnd");
        let class = wide(if shell { "Shell_TrayWnd" } else { "Tb_TrayWnd" });
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
            hIconSm: null_mut(),
        };
        if RegisterClassExW(&wc) == 0 {
            return None;
        }
        let title = wide("Taskbar");
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            return None;
        }
        BAR.store(h as isize, Ordering::Relaxed);
        let dpi = GetDpiForWindow(h).max(96);
        let st = State {
            shell,
            dpi,
            font: make_font(dpi),
            tasks: Vec::new(),
            active: null_mut(),
            hover: Hit::None,
            glow: Vec::new(),
            anim_at: None,
            tracking: false,
            theme: &W7_FLAT,
            width: 0,
            height: 0,
            tray: Vec::new(),
            desk: Vec::new(),
            net: 0,
            pins: Vec::new(),
            pin_stamp: Vec::new(),
            tray_hidden: tray::load_hidden(),
            link: sys::link(),
            bt: common::bt::radio(),
            bt_conn: common::bt::any_connected(),
            drag: None,
        };
        ST.with(|c| *c.borrow_mut() = Some(st));
        pins::seed();
        refresh_pins(h);
        slog!("bar created shell={shell} dpi={dpi}");

        SHELLHOOK.store(
            RegisterWindowMessageW(wide("SHELLHOOK").as_ptr()),
            Ordering::Relaxed,
        );
        if shell {
            set_taskman(h);
            keyhook::install(h);
        }
        PINSMSG.store(
            RegisterWindowMessageW(wide("TbPinsChanged").as_ptr()),
            Ordering::Relaxed,
        );
        if RegisterShellHookWindow(h) == 0 {
            slog!("RegisterShellHookWindow failed");
        }
        if !shell {
            let mut abd = appbar_data(h);
            abd.uCallbackMessage = APPBAR_CB;
            SHAppBarMessage(ABM_NEW, &mut abd);
        }
        dock(h);
        with(|s| tasks::refresh(&mut s.tasks));
        if shell {
            hide_minimized();
            crate::multimon::rebuild();
            crate::multimon::watch_moves();
        }
        schedule_clock(h);
        if let Some(f) = with(|s| s.font) {
            tip::init(f);
        }
        crate::apps::refresh();
        SetTimer(h, TIMER_TRIM, 8000, None);
        sys::watch_network(h);
        volume::open(h);
        ShowWindow(h, SW_SHOWNOACTIVATE);
        if shell {
            // Tell running apps to (re-)add their notification icons, as Explorer does.
            SendNotifyMessageW(
                HWND_BROADCAST,
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                0,
                0,
            );
        }
        Some(h)
    }
}

pub fn run() -> i32 {
    unsafe {
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if start7::pre_translate(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        msg.wParam as i32
    }
}

pub fn post_close(h: isize) {
    unsafe { PostMessageW(h as HWND, WM_CLOSE, 0, 0) };
}

fn appbar_data(h: HWND) -> APPBARDATA {
    let mut abd: APPBARDATA = unsafe { zeroed() };
    abd.cbSize = size_of::<APPBARDATA>() as u32;
    abd.hWnd = h;
    abd
}

/// Position the bar and reserve its screen space.
fn dock(h: HWND) {
    let Some((shell, height)) = with(|s| (s.shell, s.px(s.theme.height))) else {
        return;
    };
    unsafe {
        let cx = GetSystemMetrics(SM_CXSCREEN);
        let cy = GetSystemMetrics(SM_CYSCREEN);
        let rc = if shell {
            // We are the AppBar server: set the work area ourselves.
            let mut work = RECT {
                left: 0,
                top: 0,
                right: cx,
                bottom: cy - height,
            };
            SystemParametersInfoW(
                SPI_SETWORKAREA,
                0,
                &mut work as *mut RECT as *mut c_void,
                SPIF_SENDCHANGE,
            );
            RECT {
                left: 0,
                top: cy - height,
                right: cx,
                bottom: cy,
            }
        } else {
            let mut abd = appbar_data(h);
            abd.uEdge = ABE_TOP;
            abd.rc = RECT {
                left: 0,
                top: 0,
                right: cx,
                bottom: height,
            };
            SHAppBarMessage(ABM_QUERYPOS, &mut abd);
            abd.rc.bottom = abd.rc.top + height;
            SHAppBarMessage(ABM_SETPOS, &mut abd);
            abd.rc
        };
        with(|s| {
            s.width = rc.right - rc.left;
            s.height = rc.bottom - rc.top;
        });
        SetWindowPos(
            h,
            HWND_TOPMOST,
            rc.left,
            rc.top,
            rc.right - rc.left,
            rc.bottom - rc.top,
            SWP_NOACTIVATE,
        );
        InvalidateRect(h, null(), 0);
    }
}

/// Fire on the next minute boundary; no per-second wakeups.
/// Re-read Bluetooth radio and connection state. True when it changed.
fn bt_refresh() -> bool {
    let on = common::bt::radio();
    let conn = on && common::bt::any_connected();
    with(|s| {
        let changed = s.bt != on || s.bt_conn != conn;
        s.bt = on;
        s.bt_conn = conn;
        changed
    })
    .unwrap_or(false)
}

fn schedule_clock(h: HWND) {
    unsafe {
        let mut t: SYSTEMTIME = zeroed();
        GetLocalTime(&mut t);
        let ms = (60 - t.wSecond as u32) * 1000 - t.wMilliseconds as u32 + 50;
        SetTimer(h, TIMER_CLOCK, ms, None);
    }
}

/// Color between `a` and `b` (0x00BBGGRR), `t` in 0..1.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xff) as f32, ((b >> s) & 0xff) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(0) | ch(8) | ch(16)
}

fn fill(dc: HDC, r: &RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, r, b);
        DeleteObject(b);
    }
}

fn frame(dc: HDC, r: &RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FrameRect(dc, r, b);
        DeleteObject(b);
    }
}

fn inset(r: RECT, d: i32) -> RECT {
    RECT {
        left: r.left + d,
        top: r.top + d,
        right: r.right - d,
        bottom: r.bottom - d,
    }
}

fn paint(s: &State, hdc: HDC) {
    let t = s.theme;
    let (w, h) = (s.width, s.height);
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem, bmp);
        fill(
            mem,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            t.bg,
        );
        fill(
            mem,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: 1,
            },
            t.top_line,
        );

        // Start button: just the 2x2 window glyph; a background only on hover.
        let sr = inset(s.start_rect(), s.px(4));
        let gl = s.g(Hit::Start);
        if gl > 0.0 {
            fill(mem, &sr, mix(t.bg, t.hover, gl));
        }
        let (cx, cy, q, g) = (
            (sr.left + sr.right) / 2,
            (sr.top + sr.bottom) / 2,
            s.px(7),
            s.px(1),
        );
        for (dx, dy) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
            let l = cx + dx * (q + g) + g;
            let tp = cy + dy * (q + g) + g;
            fill(
                mem,
                &RECT {
                    left: l,
                    top: tp,
                    right: l + q,
                    bottom: tp + q,
                },
                t.start_glyph,
            );
        }

        let limit = s.tray_left();
        let ic = s.px(t.icon);
        tasks::ICON_PX.store(ic, std::sync::atomic::Ordering::Relaxed);
        // Running programs always get a button and a line under it, so they are easy
        // to tell from pinned-only icons (which have neither). Several windows of one
        // program: a second edge behind the button (W7 stack).
        let button = |r: RECT, active: bool, hover: f32, windows: usize| {
            let b = inset(r, s.px(2));
            if windows == 0 {
                if hover > 0.0 {
                    fill(mem, &b, mix(t.bg, t.hover, hover));
                    frame(mem, &b, mix(t.bg, t.border, hover));
                }
                return;
            }
            let (bg, edge) = if active {
                (mix(t.active, t.hover, hover * 0.5), t.border)
            } else {
                (
                    mix(t.running, t.hover, hover),
                    mix(t.running_border, t.border, hover),
                )
            };
            let b = if windows > 1 {
                let st = s.px(3);
                frame(
                    mem,
                    &RECT {
                        left: b.left + st,
                        top: b.top,
                        right: b.right,
                        bottom: b.bottom,
                    },
                    edge,
                );
                RECT {
                    right: b.right - st,
                    ..b
                }
            } else {
                b
            };
            fill(mem, &b, bg);
            frame(mem, &b, edge);
            let lh = s.px(2).max(2);
            let m = if active { 0 } else { s.px(8) };
            fill(
                mem,
                &RECT {
                    left: b.left + 1 + m,
                    top: b.bottom - 1 - lh,
                    right: b.right - 1 - m,
                    bottom: b.bottom - 1,
                },
                if active { t.accent_active } else { t.accent },
            );
        };
        let icon = |r: RECT, hi: HICON| {
            if !hi.is_null() {
                DrawIconEx(
                    mem,
                    r.left + (r.right - r.left - ic) / 2,
                    r.top + (r.bottom - r.top - ic) / 2,
                    hi,
                    ic,
                    ic,
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
            }
        };
        for (i, p) in s.pins.iter().enumerate() {
            let r = s.pin_rect(i);
            if r.right > limit {
                break;
            }
            let ws = s.pin_windows(i);
            let active = ws.iter().any(|&k| s.tasks[k].hwnd == s.active);
            button(r, active, s.g(Hit::Pin(i)), ws.len());
            icon(r, p.icon);
        }
        for i in s.free_tasks() {
            let r = s.task_rect(i);
            if r.right > limit {
                break; // overflow paging comes later
            }
            button(r, s.tasks[i].hwnd == s.active, s.g(Hit::Task(i)), 1);
            icon(r, s.tasks[i].icon);
        }

        // Notification area.
        let ti = s.px(t.tray_icon);
        crate::tray::TRAY_PX.store(ti, std::sync::atomic::Ordering::Relaxed);
        for (k, &i) in s.tray_visible().iter().enumerate() {
            let r = s.tray_rect(k);
            let gl = s.g(Hit::Tray(i));
            if gl > 0.0 {
                fill(mem, &inset(r, s.px(2)), mix(t.bg, t.hover, gl));
            }
            DrawIconEx(
                mem,
                r.left + (r.right - r.left - ti) / 2,
                r.top + (r.bottom - r.top - ti) / 2,
                s.tray[i].icon,
                ti,
                ti,
                0,
                null_mut(),
                DI_NORMAL,
            );
        }

        if s.chev_w() > 0 {
            let r = s.chevron_rect();
            let gl = if s.drag.is_some_and(|d| d.3) {
                1.0
            } else {
                s.g(Hit::Chevron)
            };
            if gl > 0.0 {
                fill(mem, &inset(r, s.px(2)), mix(t.bg, t.hover, gl));
            }
            // Up chevron (W7 "Show hidden icons"), drawn: fonts lack a good glyph.
            let (cx, cy, a) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2, s.px(4));
            let pen = CreatePen(PS_SOLID, s.px(1).max(1) + 1, t.text);
            let old = SelectObject(mem, pen);
            MoveToEx(mem, cx - a, cy + a / 2, null_mut());
            LineTo(mem, cx, cy - a / 2);
            LineTo(mem, cx + a + 1, cy + a / 2 + 1);
            SelectObject(mem, old);
            DeleteObject(pen);
        }

        // System icons: network, volume.
        let gs = s.px(t.tray_icon);
        for (k, hit) in [(-1, Hit::Bt), (0, Hit::Net), (1, Hit::Vol)] {
            if k < 0 && !s.bt {
                continue;
            }
            let r = s.sys_rect(k);
            let gl = s.g(hit);
            if gl > 0.0 {
                fill(mem, &inset(r, s.px(2)), mix(t.bg, t.hover, gl));
            }
            if k < 0 {
                sys::draw_bt(mem, &r, gs, t.text, s.bt_conn);
            } else if k == 0 {
                sys::draw_link(mem, &r, gs, s.link, s.net, t.text, t.top_line);
            } else {
                let (l, m) = volume::get().unwrap_or((0.0, true));
                sys::draw_speaker(mem, &r, gs, l, m, t.text);
            }
        }

        // Show desktop strip with a 1 px separator.
        let dr = s.showdesk_rect();
        fill(
            mem,
            &RECT {
                right: dr.left + 1,
                ..dr
            },
            t.top_line,
        );
        let gl = s.g(Hit::ShowDesk);
        if gl > 0.0 {
            fill(
                mem,
                &RECT {
                    left: dr.left + 1,
                    ..dr
                },
                mix(t.bg, t.hover, gl),
            );
        }

        // Clock: time over short date, locale formatted.
        let mut now: SYSTEMTIME = zeroed();
        GetLocalTime(&mut now);
        let mut tb = [0u16; 64];
        let mut db = [0u16; 64];
        let tn = GetTimeFormatEx(null(), TIME_NOSECONDS, &now, null(), tb.as_mut_ptr(), 64);
        let dn = GetDateFormatEx(
            null(),
            DATE_SHORTDATE,
            &now,
            null(),
            db.as_mut_ptr(),
            64,
            null(),
        );
        let old_font = SelectObject(mem, s.font);
        SetBkMode(mem, TRANSPARENT as _);
        SetTextColor(mem, t.text);
        let cr = s.clock_rect();
        let gl = s.g(Hit::Clock);
        if gl > 0.0 {
            fill(mem, &inset(cr, s.px(2)), mix(t.bg, t.hover, gl));
        }
        let mid = (cr.top + cr.bottom) / 2;
        let mut r1 = RECT { bottom: mid, ..cr };
        let mut r2 = RECT { top: mid, ..cr };
        DrawTextW(
            mem,
            tb.as_ptr(),
            (tn - 1).max(0),
            &mut r1,
            DT_CENTER | DT_BOTTOM | DT_SINGLELINE,
        );
        DrawTextW(
            mem,
            db.as_ptr(),
            (dn - 1).max(0),
            &mut r2,
            DT_CENTER | DT_TOP | DT_SINGLELINE,
        );
        SelectObject(mem, old_font);

        BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
}

fn hi(lp: LPARAM) -> i32 {
    ((lp >> 16) & 0xffff) as u16 as i16 as i32
}

/// Button up after pressing a tray icon: no movement = a click for the app; dragged
/// onto the chevron or off the bar = hide it in the overflow popup. True if a press
/// was pending.
fn tray_drop(h: HWND, x: i32, y: i32) -> bool {
    let Some(Some(((i, _, _, moved), cr, height))) = with(|s| {
        let d = s.drag?;
        let cr = s.chevron_rect();
        s.drag = None;
        Some((d, cr, s.height))
    }) else {
        return false;
    };
    unsafe { ReleaseCapture() };
    if !moved {
        tray_mouse(h, i, WM_LBUTTONDOWN);
        tray_mouse(h, i, WM_LBUTTONUP);
        return true;
    }
    let off_bar = y < 0 || y >= height;
    if off_bar || (x >= cr.left && x < cr.right) {
        with(|s| {
            if let Some(t) = s.tray.get(i) {
                s.tray_hidden.insert(t.key.clone());
                tray::save_hidden(&s.tray_hidden);
            }
        });
    }
    unsafe { InvalidateRect(h, null(), 0) };
    true
}

// ---- for the overflow popup (same thread) ----

pub fn hwnd() -> HWND {
    BAR.load(Ordering::Relaxed) as HWND
}

/// (tray index, icon, tooltip) of the hidden icons.
pub fn overflow_items() -> Vec<(usize, HICON, String)> {
    with(|s| {
        s.overflow()
            .into_iter()
            .map(|i| (i, s.tray[i].icon, s.tray[i].tip.clone()))
            .collect()
    })
    .unwrap_or_default()
}

pub fn tray_click(i: usize, m: u32) {
    tray_mouse(hwnd(), i, m);
}

/// Move a hidden icon back onto the bar.
pub fn unhide(i: usize) {
    with(|s| {
        if let Some(t) = s.tray.get(i) {
            s.tray_hidden.remove(&t.key);
            tray::save_hidden(&s.tray_hidden);
        }
    });
    unsafe { InvalidateRect(hwnd(), null(), 0) };
}

fn lo(lp: LPARAM) -> i32 {
    (lp & 0xffff) as u16 as i16 as i32
}

fn track_leave(h: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: h,
        dwHoverTime: 0,
    };
    unsafe { TrackMouseEvent(&mut tme) };
}

pub(crate) fn activate(t: HWND, is_active: bool) {
    unsafe {
        if is_active && IsIconic(t) == 0 {
            ShowWindow(t, SW_MINIMIZE);
        } else {
            if IsIconic(t) != 0 {
                ShowWindow(t, SW_RESTORE);
            }
            SetForegroundWindow(t);
        }
    }
}

fn shell_open(target: &str) {
    shell::exec(target, "", Some("open"), None);
}

/// Open a page of our Settings app (tb-settings --page <name>); Windows Settings without it.
pub fn settings_page(page: &str) {
    match shell::sibling("tb-settings.exe") {
        Some(p) => {
            shell::exec(&p.to_string_lossy(), &format!("--page {page}"), None, None);
        }
        None => shell_open(&format!("ms-settings:{page}")),
    }
}

/// Popup anchored at the bar edge; returns the chosen id (0 = none).
/// Run a popup menu anchored at the bar edge at client x; returns the chosen id (0 = none).
fn track(h: HWND, menu: HMENU, x: i32) -> usize {
    let Some((shell, height)) = with(|s| (s.shell, s.height)) else {
        return 0;
    };
    tip::hide();
    unsafe {
        let mut pt = POINT {
            x,
            y: if shell { 0 } else { height },
        };
        ClientToScreen(h, &mut pt);
        let align = if shell { TPM_BOTTOMALIGN } else { TPM_TOPALIGN };
        SetForegroundWindow(h);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | align,
            pt.x,
            pt.y,
            0,
            h,
            null(),
        );
        PostMessageW(h, WM_NULL, 0, 0);
        cmd.max(0) as usize
    }
}

fn popup(h: HWND, items: &[(usize, &str)], x: i32) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        for &(id, text) in items {
            if id == 0 {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            } else {
                AppendMenuW(menu, MF_STRING, id, wide(text).as_ptr());
            }
        }
        common::menuicon::apply(menu);
        let cmd = track(h, menu, x);
        DestroyMenu(menu);
        cmd
    }
}

fn start_menu(h: HWND) {
    let Some((shell, dpi, sr)) = with(|s| (s.shell, s.dpi, s.start_rect())) else {
        return;
    };
    tip::hide();
    let mut a = POINT {
        x: sr.left,
        y: sr.top,
    };
    let mut b = POINT {
        x: sr.right,
        y: sr.bottom,
    };
    unsafe {
        ClientToScreen(h, &mut a);
        ClientToScreen(h, &mut b);
    }
    start7::toggle(
        RECT {
            left: a.x,
            top: a.y,
            right: b.x,
            bottom: b.y,
        },
        shell,
        dpi,
    );
}

/// The old cascading Programs menu, kept on the Start button's right-click.
fn classic_menu(h: HWND) {
    let root = startmenu::build_root();
    let cmd = track(h, root, 0);
    startmenu::run(h, cmd); // also frees the menu
}

/// Full path of the program that owns window `w`.
fn exe_of(w: HWND) -> Option<PathBuf> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hp.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(hp);
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
    }
}

/// Screen point at the bar edge above/below the center of `r`.
fn anchor(h: HWND, r: &RECT) -> (i32, i32, bool) {
    let (shell, height) = with(|s| (s.shell, s.height)).unwrap_or((true, 0));
    let mut pt = POINT {
        x: (r.left + r.right) / 2,
        y: if shell { 0 } else { height },
    };
    unsafe { ClientToScreen(h, &mut pt) };
    (pt.x, pt.y, shell)
}

fn sys_click(h: HWND, hit: Hit) {
    match hit {
        Hit::Net => {
            let Some((r, dpi, net)) = with(|s| (s.sys_rect(0), s.dpi, s.net)) else {
                return;
            };
            tip::hide();
            let (x, y, above) = anchor(h, &r);
            crate::flyout::show(Box::new(crate::panels::Network::new(net)), x, y, above, dpi);
        }
        Hit::Vol => {
            let Some((r, dpi)) = with(|s| (s.sys_rect(1), s.dpi)) else {
                return;
            };
            volume::open(h); // rebind: default device may have changed
            tip::hide();
            let (x, y, above) = anchor(h, &r);
            crate::flyout::show(Box::new(crate::panels::Mixer::new(h)), x, y, above, dpi);
        }
        Hit::Bt => {
            let Some((r, dpi)) = with(|s| (s.sys_rect(-1), s.dpi)) else {
                return;
            };
            tip::hide();
            let (x, y, above) = anchor(h, &r);
            crate::flyout::show(Box::new(crate::panels::Bluetooth::new()), x, y, above, dpi);
        }
        Hit::Clock => {
            let Some((r, dpi)) = with(|s| (s.clock_rect(), s.dpi)) else {
                return;
            };
            tip::hide();
            let (x, y, above) = anchor(h, &r);
            crate::flyout::show(Box::new(crate::panels::Clock::new()), x, y, above, dpi);
        }
        _ => {}
    }
}

fn tip_text(s: &State) -> (String, RECT) {
    match s.hover {
        Hit::Task(i) => {
            let t = s
                .tasks
                .get(i)
                .map(|t| tasks::title(t.hwnd))
                .unwrap_or_default();
            (t, s.task_rect(i))
        }
        Hit::Pin(i) => {
            let ws = s.pin_windows(i);
            let t = match ws.len() {
                0 => s.pins.get(i).map(|p| p.name.clone()).unwrap_or_default(),
                1 => tasks::title(s.tasks[ws[0]].hwnd),
                n => format!(
                    "{} ({n} windows)",
                    s.pins.get(i).map(|p| p.name.as_str()).unwrap_or_default()
                ),
            };
            (t, s.pin_rect(i))
        }
        Hit::Tray(i) => {
            let k = s.tray_visible().iter().position(|&x| x == i).unwrap_or(0);
            (
                s.tray.get(i).map(|t| t.tip.clone()).unwrap_or_default(),
                s.tray_rect(k),
            )
        }
        Hit::Net => {
            let k = sys::link_text(s.link);
            let n = sys::net_text(s.net);
            (
                if k.is_empty() {
                    n.into()
                } else {
                    format!("{k}\n{n}")
                },
                s.sys_rect(0),
            )
        }
        Hit::Vol => (volume::text(), s.sys_rect(1)),
        Hit::Bt => ("Bluetooth devices".into(), s.sys_rect(-1)),
        Hit::Clock => (long_date(), s.clock_rect()),
        Hit::ShowDesk => ("Show desktop".into(), s.showdesk_rect()),
        Hit::Chevron => ("Show hidden icons".into(), s.chevron_rect()),
        Hit::Start => ("Start".into(), s.start_rect()),
        Hit::None => (String::new(), s.start_rect()),
    }
}

fn long_date() -> String {
    unsafe {
        let mut now: SYSTEMTIME = zeroed();
        GetLocalTime(&mut now);
        let mut b = [0u16; 128];
        let n = GetDateFormatEx(
            null(),
            DATE_LONGDATE,
            &now,
            null(),
            b.as_mut_ptr(),
            128,
            null(),
        );
        String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
    }
}

/// Windows of the hovered task/pin button and its rect (client).
fn hover_windows(s: &State) -> Option<(Vec<HWND>, RECT)> {
    match s.hover {
        Hit::Task(i) => s.tasks.get(i).map(|t| (vec![t.hwnd], s.task_rect(i))),
        Hit::Pin(i) => {
            let ws: Vec<HWND> = s
                .pin_windows(i)
                .into_iter()
                .map(|k| s.tasks[k].hwnd)
                .collect();
            (!ws.is_empty()).then(|| (ws, s.pin_rect(i)))
        }
        _ => None,
    }
}

/// Live previews for the hovered button; false when it has no windows.
fn show_thumbs(h: HWND) -> bool {
    let Some(Some((ws, r, shell, active, dpi))) =
        with(|s| hover_windows(s).map(|(w, r)| (w, r, s.shell, s.active, s.dpi)))
    else {
        return false;
    };
    let mut a = POINT {
        x: r.left,
        y: r.top,
    };
    let mut b = POINT {
        x: r.right,
        y: r.bottom,
    };
    unsafe {
        ClientToScreen(h, &mut a);
        ClientToScreen(h, &mut b);
    }
    tip::hide();
    thumbs::show(
        &ws,
        RECT {
            left: a.x,
            top: a.y,
            right: b.x,
            bottom: b.y,
        },
        shell,
        active,
        dpi,
    );
    true
}

/// Starts (or keeps) the hover fade animation (~60 fps).
fn start_anim(h: HWND) {
    with(|s| {
        if s.anim_at.is_none_or(|t| t.elapsed().as_millis() > 100) {
            s.anim_at = Some(std::time::Instant::now());
        }
    });
    unsafe { SetTimer(h, TIMER_ANIM, 15, None) };
}

fn show_tip(h: HWND) {
    if show_thumbs(h) {
        return;
    }
    let Some((text, r)) = with(|s| tip_text(s)) else {
        return;
    };
    let (x, y, above) = anchor(h, &r);
    tip::show(&text, x, y, above);
}

/// Undocumented user32 export; alternative shells call it so the system treats
/// this window as the task manager window (shell hook delivery, Alt+Tab ordering).
fn set_taskman(h: HWND) {
    unsafe {
        let user32 = LoadLibraryW(wide("user32.dll").as_ptr());
        if user32.is_null() {
            return;
        }
        if let Some(f) = GetProcAddress(user32, c"SetTaskmanWindow".as_ptr().cast()) {
            let f: unsafe extern "system" fn(HWND) -> i32 = std::mem::transmute(f);
            f(h);
        }
    }
}

/// Forward a click to the icon's owner; drop icons whose owner died.
fn tray_mouse(h: HWND, i: usize, m: u32) {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    let dead = with(|s| match s.tray.get(i) {
        Some(t) if t.alive() => {
            tray::notify(t, m, pt);
            false
        }
        Some(_) => {
            s.tray.remove(i);
            true
        }
        None => false,
    });
    if dead == Some(true) {
        unsafe { InvalidateRect(h, null(), 0) };
    }
}

/// W7 "Show desktop": minimize all, next click restores what we minimized.
fn show_desktop() {
    let Some((restore, all)) = with(|s| {
        (
            std::mem::take(&mut s.desk),
            s.tasks.iter().map(|t| t.hwnd).collect::<Vec<_>>(),
        )
    }) else {
        return;
    };
    unsafe {
        if !restore.is_empty() {
            for w in restore {
                ShowWindowAsync(w, SW_RESTORE);
            }
            return;
        }
        let mut done = Vec::new();
        for w in all {
            if IsIconic(w) == 0 {
                ShowWindowAsync(w, SW_MINIMIZE);
                done.push(w);
            }
        }
        with(|s| s.desk = done);
    }
}

fn click(h: HWND, hit: Hit) {
    match hit {
        Hit::ShowDesk => show_desktop(),
        Hit::Net | Hit::Vol | Hit::Clock | Hit::Bt => sys_click(h, hit),
        Hit::Start => start_menu(h),
        Hit::Chevron => {
            let Some((shell, dpi, cr)) = with(|s| (s.shell, s.dpi, s.chevron_rect())) else {
                return;
            };
            let mut a = POINT {
                x: cr.left,
                y: cr.top,
            };
            let mut b = POINT {
                x: cr.right,
                y: cr.bottom,
            };
            unsafe {
                ClientToScreen(h, &mut a);
                ClientToScreen(h, &mut b);
            }
            overflow::toggle(
                RECT {
                    left: a.x,
                    top: a.y,
                    right: b.x,
                    bottom: b.y,
                },
                shell,
                dpi,
            );
        }
        Hit::Pin(i) => {
            // Not running (or Shift+click): start it. One window: like a task button.
            // Several: cycle through them, W7-style without the thumbnail list.
            let shift = unsafe { GetKeyState(0x10) } < 0;
            let Some((ws, active)) = with(|s| {
                (
                    s.pin_windows(i)
                        .iter()
                        .map(|&k| s.tasks[k].hwnd)
                        .collect::<Vec<_>>(),
                    s.active,
                )
            }) else {
                return;
            };
            if ws.is_empty() || shift {
                with(|s| s.pins.get(i).map(|p| pins::launch(p, None)));
            } else if let Some(pos) = ws.iter().position(|&w| w == active) {
                if ws.len() == 1 {
                    activate(ws[0], true);
                } else {
                    activate(ws[(pos + 1) % ws.len()], false);
                }
            } else {
                activate(ws[0], false);
            }
        }
        Hit::Task(i) => {
            if let Some(Some((t, active))) = with(|s| s.tasks.get(i).map(|t| (t.hwnd, s.active))) {
                activate(t, t == active);
            }
        }
        _ => {}
    }
}

fn right_click(h: HWND, hit: Hit, x: i32) {
    if hit == Hit::Vol {
        match popup(
            h,
            &[
                (1, "Open Volume mixer"),
                (2, "Sound settings"),
                (0, ""),
                (3, "Mute / Unmute"),
            ],
            x,
        ) {
            1 => shell_open("sndvol.exe"),
            2 => settings_page("sound"),
            3 => volume::toggle_mute(),
            _ => {}
        }
        return;
    }
    if hit == Hit::Bt {
        match popup(
            h,
            &[
                (1, "Add a Bluetooth device"),
                (2, "Send or receive files"),
                (0, ""),
                (3, "Bluetooth settings"),
            ],
            x,
        ) {
            1 => shell_open("DevicePairingWizard.exe"),
            3 => settings_page("bluetooth"),
            2 => shell_open("fsquirt.exe"),
            _ => {}
        }
        return;
    }
    if hit == Hit::Net {
        if popup(h, &[(1, "Network settings")], x) == 1 {
            settings_page("network");
        }
        return;
    }
    if let Hit::Pin(i) = hit {
        let ws: Vec<HWND> = with(|s| s.pin_windows(i).iter().map(|&k| s.tasks[k].hwnd).collect())
            .unwrap_or_default();
        let Some((lnk, target, name)) = with(|s| {
            s.pins
                .get(i)
                .map(|p| (p.path.clone(), p.exe.clone(), p.name.clone()))
        })
        .flatten() else {
            return;
        };
        let target = PathBuf::from(target);
        let file = target.is_file();
        let sm = shell::start_pins();
        let on_sm = sm.as_deref().is_some_and(|d| shell::is_pinned(d, &lnk));
        let open = if ws.is_empty() {
            name.clone()
        } else {
            format!("{name} (new window)")
        };
        let mut items = vec![(1, open.as_str()), (2, "Run as administrator")];
        if file {
            items.push((5, "Open file location"));
        }
        items.push((6, "Properties"));
        items.push((0, ""));
        items.push(if on_sm {
            (8, "Unpin from Start menu")
        } else {
            (7, "Pin to Start menu")
        });
        items.push((3, "Unpin this program from taskbar"));
        window_items(&ws, &mut items);
        let c = popup(h, &items, x);
        if window_action(c, &ws) {
            return;
        }
        match c {
            1 => {
                with(|s| s.pins.get(i).map(|p| pins::launch(p, None)));
            }
            2 => {
                shell::exec(&lnk.to_string_lossy(), "", Some("runas"), None);
            }
            3 => {
                let _ = std::fs::remove_file(&lnk);
                shell::notify_pins_changed();
            }
            5 => open_location(&target),
            6 => {
                shell::exec(&lnk.to_string_lossy(), "", Some("properties"), None);
            }
            7 | 8 => {
                if let Some(d) = sm {
                    if on_sm {
                        shell::unpin(&d, &lnk);
                    } else {
                        shell::pin(&d, &lnk);
                    }
                }
            }
            _ => {}
        };
        refresh_pins(h);
        return;
    }
    if hit == Hit::Start {
        match popup(
            h,
            &[
                (1, "Open Files"),
                (2, "Programs (classic menu)"),
                (0, ""),
                (3, "Task Manager"),
                (4, "Settings"),
                (5, "Run..."),
            ],
            x,
        ) {
            1 => shell::open_folder(std::path::Path::new("")),
            2 => classic_menu(h),
            3 => shell_open("taskmgr.exe"),
            4 => settings_page("home"),
            5 => run_dialog(),
            _ => {}
        }
        return;
    }
    if hit == Hit::Clock {
        match popup(
            h,
            &[
                (1, "Adjust date/time"),
                (2, "Notifications"),
                (0, ""),
                (3, "Task Manager"),
            ],
            x,
        ) {
            1 => settings_page("dateandtime"),
            2 => shell_open("ms-settings:notifications"),
            3 => shell_open("taskmgr.exe"),
            _ => {}
        }
        return;
    }
    if let Hit::Task(i) = hit {
        if let Some(Some(t)) = with(|s| s.tasks.get(i).map(|t| t.hwnd)) {
            task_menu(t, |items| popup(h, items, x));
        }
        return;
    }
    if hit == Hit::None || hit == Hit::ShowDesk {
        bar_menu(h, x);
    }
}

/// Menu of one window's taskbar button; `show` displays it and returns the choice.
pub(crate) fn task_menu(t: HWND, show: impl FnOnce(&[(usize, &str)]) -> usize) {
    {
        {
            let exe = exe_of(t);
            let dir = shell::taskbar_pins();
            let sm = shell::start_pins();
            let pinned = matches!((&exe, &dir), (Some(e), Some(d)) if shell::is_pinned(d, e));
            let on_sm = matches!((&exe, &sm), (Some(e), Some(d)) if shell::is_pinned(d, e));
            let mut items: Vec<(usize, &str)> = Vec::new();
            if exe.is_some() {
                items.extend([
                    (10, "New window"),
                    (11, "Run as administrator"),
                    (5, "Open file location"),
                    (6, "Properties"),
                    (0, ""),
                ]);
                if dir.is_some() {
                    items.push(if pinned {
                        (3, "Unpin this program from taskbar")
                    } else {
                        (2, "Pin this program to taskbar")
                    });
                }
                if sm.is_some() {
                    items.push(if on_sm {
                        (8, "Unpin from Start menu")
                    } else {
                        (7, "Pin to Start menu")
                    });
                }
            }
            window_items(&[t], &mut items);
            let c = show(&items);
            if window_action(c, &[t]) {
                return;
            }
            let Some(e) = exe else { return };
            let es = e.to_string_lossy().into_owned();
            match c {
                10 => {
                    shell::exec(
                        &es,
                        "",
                        None,
                        e.parent()
                            .map(|d| d.to_string_lossy().into_owned())
                            .as_deref(),
                    );
                }
                11 => {
                    shell::exec(&es, "", Some("runas"), None);
                }
                5 => open_location(&e),
                6 => {
                    shell::exec(&es, "", Some("properties"), None);
                }
                2 => {
                    if let Some(d) = &dir {
                        shell::pin(d, &e);
                    }
                }
                3 => {
                    if let Some(d) = &dir {
                        shell::unpin(d, &e);
                    }
                }
                7 | 8 => {
                    if let Some(d) = &sm {
                        if on_sm {
                            shell::unpin(d, &e);
                        } else {
                            shell::pin(d, &e);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Window commands at the end of a task/pin menu (W7 jump list footer).
fn window_items(ws: &[HWND], items: &mut Vec<(usize, &str)>) {
    if ws.is_empty() {
        return;
    }
    items.push((0, ""));
    if ws.len() == 1 {
        let (iconic, zoomed) = unsafe { (IsIconic(ws[0]) != 0, IsZoomed(ws[0]) != 0) };
        if iconic || zoomed {
            items.push((100, "Restore"));
        }
        if !iconic {
            items.push((101, "Minimize"));
        }
        if !zoomed {
            items.push((102, "Maximize"));
        }
        items.push((103, "Close window"));
    } else {
        items.push((101, "Minimize all windows"));
        items.push((100, "Restore all windows"));
        items.push((103, "Close all windows"));
    }
}

fn window_action(c: usize, ws: &[HWND]) -> bool {
    let sc = match c {
        100 => SC_RESTORE,
        101 => SC_MINIMIZE,
        102 => SC_MAXIMIZE,
        103 => SC_CLOSE,
        _ => return false,
    };
    for &w in ws {
        unsafe { PostMessageW(w, WM_SYSCOMMAND, sc as usize, 0) };
    }
    true
}

/// Opens the folder that holds `p` in Files.
fn open_location(p: &std::path::Path) {
    if let Some(d) = p.parent() {
        shell::open_folder(d);
    }
}

/// The Run dialog (shell32 #61, RunFileDlg), on its own thread: it is modal.
fn run_dialog() {
    std::thread::spawn(|| unsafe {
        type RunFileDlg = unsafe extern "system" fn(
            HWND,
            *mut core::ffi::c_void,
            *const u16,
            *const u16,
            *const u16,
            u32,
        );
        let m =
            windows_sys::Win32::System::LibraryLoader::LoadLibraryW(wide("shell32.dll").as_ptr());
        if m.is_null() {
            return;
        }
        if let Some(f) =
            windows_sys::Win32::System::LibraryLoader::GetProcAddress(m, 61 as *const u8)
        {
            let f: RunFileDlg = std::mem::transmute(f);
            f(null_mut(), null_mut(), null(), null(), null(), 0);
        }
    });
}

/// Right-click on an empty part of the bar.
fn bar_menu(h: HWND, x: i32) {
    let items = [
        (1, "Cascade windows"),
        (2, "Show windows stacked"),
        (3, "Show windows side by side"),
        (4, "Show the desktop"),
        (0, ""),
        (5, "Task Manager"),
        (0, ""),
        (6, "Taskbar settings"),
        (7, "Personalize"),
    ];
    match popup(h, &items, x) {
        1 => unsafe {
            CascadeWindows(null_mut(), 0, null(), 0, null());
        },
        2 => unsafe {
            TileWindows(
                null_mut(),
                1, /* MDITILE_HORIZONTAL */
                null(),
                0,
                null(),
            );
        },
        3 => unsafe {
            TileWindows(null_mut(), 0 /* MDITILE_VERTICAL */, null(), 0, null());
        },
        4 => show_desktop(),
        5 => shell_open("taskmgr.exe"),
        6 => settings_page("taskbar"),
        7 => settings_page("personalization"),
        _ => {}
    }
}
/// Reload pins if the pinned folder changed.
fn refresh_pins(h: HWND) {
    let st = pins::stamp();
    let changed = with(|s| {
        if s.pin_stamp == st {
            return false;
        }
        pins::free(&mut s.pins);
        s.pins = pins::load(&st, s.px(s.theme.icon));
        s.pin_stamp = st;
        true
    });
    if changed == Some(true) {
        unsafe { InvalidateRect(h, null(), 0) };
    }
}

fn on_shell(h: HWND, code: u32, target: HWND) {
    let changed = with(|s| match code {
        // WINDOWCREATED, WINDOWDESTROYED, WINDOWREPLACED
        1 | 2 | 13 => {
            tasks::refresh(&mut s.tasks);
            true
        }
        // WINDOWACTIVATED (RUDE variant masked to 4)
        4 => {
            s.active = target;
            tasks::refresh(&mut s.tasks);
            true
        }
        // REDRAW / FLASH: title or icon changed
        6 => {
            if let Some(t) = s.tasks.iter_mut().find(|t| t.hwnd == target) {
                t.reload_icon();
            }
            true
        }
        // APPCOMMAND: volume keys reach the shell when no app handles them.
        12 => {
            let cmd = ((target as usize >> 16) & 0x0fff) as u32;
            match cmd {
                8 => volume::toggle_mute(),
                9 => volume::step(false),
                10 => volume::step(true),
                _ => return false,
            }
            true
        }
        _ => false,
    });
    if changed == Some(true) {
        unsafe { InvalidateRect(h, null(), 0) };
        crate::multimon::refresh();
    }
}

/// Task windows with their icons, and the active window (for the secondary bars).
/// Pinned programs' icons, for the other taskbars.
pub fn pin_icons() -> Vec<HICON> {
    with(|s| s.pins.iter().map(|p| p.icon).collect()).unwrap_or_default()
}

pub fn launch_pin(i: usize) {
    with(|s| s.pins.get(i).map(|p| pins::launch(p, None)));
}

pub fn task_snapshot() -> Option<(Vec<(HWND, HICON)>, HWND)> {
    with(|s| (s.tasks.iter().map(|t| (t.hwnd, t.icon)).collect(), s.active))
}

/// Minimized windows go nowhere (Explorer does this at start). Without it they sit as
/// small title bars above the taskbar.
fn hide_minimized() {
    #[repr(C)]
    struct MinimizedMetrics {
        cb_size: u32,
        width: i32,
        horz_gap: i32,
        vert_gap: i32,
        arrange: i32,
    }
    const SPI_GETMINIMIZEDMETRICS: u32 = 0x002B;
    const SPI_SETMINIMIZEDMETRICS: u32 = 0x002C;
    const ARW_HIDE: i32 = 0x0008;
    let mut mm = MinimizedMetrics {
        cb_size: size_of::<MinimizedMetrics>() as u32,
        width: 0,
        horz_gap: 0,
        vert_gap: 0,
        arrange: 0,
    };
    unsafe {
        if SystemParametersInfoW(
            SPI_GETMINIMIZEDMETRICS,
            mm.cb_size,
            &mut mm as *mut _ as *mut c_void,
            0,
        ) == 0
        {
            return;
        }
        if mm.arrange & ARW_HIDE == 0 {
            mm.arrange |= ARW_HIDE;
            SystemParametersInfoW(
                SPI_SETMINIMIZEDMETRICS,
                mm.cb_size,
                &mut mm as *mut _ as *mut c_void,
                0,
            );
        }
        // Windows minimized before this took effect still sit above the bar: move them
        // where ARW_HIDE puts minimized windows (restoring uses their saved placement).
        unsafe extern "system" fn park(h: HWND, _: LPARAM) -> i32 {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                IsWindowVisible, SWP_NOSIZE, SWP_NOZORDER,
            };
            if IsIconic(h) != 0 && IsWindowVisible(h) != 0 {
                SetWindowPos(
                    h,
                    null_mut(),
                    -32000,
                    -32000,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            1
        }
        windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows(Some(park), 0);
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            with(|s| paint(s, dc));
            EndPaint(h, &ps);
            return 0;
        }
        // The shell's own windows never stay minimized (minimize-all, Win+M...).
        0x0005 /* WM_SIZE */ if wp == 1 /* SIZE_MINIMIZED */ => {
            ShowWindowAsync(h, SW_SHOWNOACTIVATE);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            let x = lo(lp);
            let (y, dpi) = (hi(lp), with(|s| s.dpi).unwrap_or(96));
            let started = with(|s| match &mut s.drag {
                Some(d) if !d.3 && ((x - d.1).abs() > 4 * dpi as i32 / 96 || (y - d.2).abs() > 4 * dpi as i32 / 96) => {
                    d.3 = true;
                    true
                }
                _ => false,
            });
            if started == Some(true) {
                SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
                InvalidateRect(h, null(), 0);
            }
            if let Some((changed, start_track)) = with(|s| {
                let n = s.hit(x);
                let c = n != s.hover;
                s.hover = n;
                let st = !s.tracking;
                s.tracking = true;
                (c, st)
            }) {
                if start_track {
                    track_leave(h);
                }
                if changed {
                    start_anim(h);
                    InvalidateRect(h, null(), 0);
                    tip::hide();
                    // List already open: follow the mouse to the next button at once.
                    if !(thumbs::visible() && show_thumbs(h)) {
                        SetTimer(h, TIMER_TIP, TIP_DELAY_MS, None);
                    }
                }
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            KillTimer(h, TIMER_TIP);
            tip::hide();
            with(|s| {
                s.hover = Hit::None;
                s.tracking = false;
            });
            start_anim(h);
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONUP => {
            if m == WM_LBUTTONUP && tray_drop(h, lo(lp), hi(lp)) {
                return 0;
            }
            let Some(hit) = with(|s| s.hit(lo(lp))) else { return 0 };
            if let (Hit::Tray(i), WM_LBUTTONDOWN) = (hit, m) {
                // Click or drag: decided on button up.
                with(|s| s.drag = Some((i, lo(lp), hi(lp), false)));
                SetCapture(h);
                return 0;
            }
            KillTimer(h, TIMER_TIP);
            tip::hide();
            thumbs::hide();
            match (hit, m) {
                (Hit::Tray(i), _) => tray_mouse(h, i, m),
                (_, WM_LBUTTONUP) => click(h, hit),
                (_, WM_RBUTTONUP) => right_click(h, hit, lo(lp)),
                _ => {}
            }
            return 0;
        }
        WM_COPYDATA => {
            let cd = &*(lp as *const CopyData);
            if cd.dw_data != 1 || cd.lp_data.is_null() {
                return 0; // 0 = AppBar messages (later), 3 = icon rect query (later)
            }
            let data = std::slice::from_raw_parts(cd.lp_data, cd.cb_data as usize);
            tray::set_bar(h);
            let ok = with(|s| tray::handle(&mut s.tray, data)).unwrap_or(false);
            InvalidateRect(h, null(), 0);
            return ok as LRESULT;
        }
        WM_TIMER if wp == TIMER_TIP => {
            KillTimer(h, TIMER_TIP);
            show_tip(h);
            return 0;
        }
        tray::WM_TRAY_PRUNE => {
            with(|s| tray::prune(&mut s.tray, wp as u32));
            InvalidateRect(h, null(), 0);
            return 0;
        }
        volume::WM_VOLCHANGED => {
            InvalidateRect(h, null(), 0);
            return 0;
        }
        sys::WM_NETCHANGED => {
            let l = sys::link();
            with(|s| {
                s.net = wp as i32;
                s.link = l;
            });
            InvalidateRect(h, null(), 0);
            crate::flyout::poke();
            return 0;
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT { x: lo(lp), y: ((lp >> 16) & 0xffff) as u16 as i16 as i32 };
            ScreenToClient(h, &mut pt);
            if with(|s| s.hit(pt.x)) == Some(Hit::Vol) {
                volume::wheel(wp);
            }
            return 0;
        }
        WM_MEASUREITEM => {
            let dpi = with(|s| s.dpi).unwrap_or(96);
            return startmenu::measure(&mut *(lp as *mut startmenu::MeasureItem), dpi) as LRESULT;
        }
        WM_DRAWITEM => {
            let dpi = with(|s| s.dpi).unwrap_or(96);
            return startmenu::draw(&*(lp as *const startmenu::DrawItem), dpi) as LRESULT;
        }
        WM_TIMER if wp == TIMER_ANIM => {
            if with(|s| s.step_glow()) != Some(true) {
                KillTimer(h, TIMER_ANIM);
            }
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_TIMER if wp == TIMER_TRIM => {
            KillTimer(h, TIMER_TRIM);
            windows_sys::Win32::System::Threading::SetProcessWorkingSetSize(windows_sys::Win32::System::Threading::GetCurrentProcess(), usize::MAX, usize::MAX);
            return 0;
        }
        // DBT_DEVNODES_CHANGED (a Bluetooth device (dis)connects): settle, then re-read.
        windows_sys::Win32::UI::WindowsAndMessaging::WM_DEVICECHANGE if wp == 7 => {
            SetTimer(h, TIMER_BT, 800, None);
            return 1;
        }
        WM_TIMER if wp == TIMER_BT => {
            KillTimer(h, TIMER_BT);
            if bt_refresh() {
                InvalidateRect(h, null(), 0);
            }
            return 0;
        }
        WM_TIMER if wp == TIMER_CLOCK => {
            KillTimer(h, TIMER_CLOCK);
            let l = sys::link(); // Wi-Fi signal
            bt_refresh();
            with(|s| s.link = l);
            refresh_pins(h);
            InvalidateRect(h, null(), 0);
            crate::multimon::refresh();
            schedule_clock(h);
            return 0;
        }
        // Not WM_SETTINGCHANGE: our own SPI_SETWORKAREA broadcast would loop.
        _ if m == opts_msg() => {
            // Several clicks in a row: rebuild once they stop.
            SetTimer(h, TIMER_OPTS, 300, None);
            return 0;
        }
        WM_TIMER if wp == TIMER_OPTS => {
            KillTimer(h, TIMER_OPTS);
            if with(|s| s.shell) == Some(true) {
                crate::multimon::rebuild();
            }
            return 0;
        }
        WM_DISPLAYCHANGE => {
            dock(h);
            if with(|s| s.shell) == Some(true) {
                crate::multimon::rebuild();
            }
            return 0;
        }
        WM_DPICHANGED => {
            let dpi = (wp & 0xffff) as u32;
            with(|s| {
                s.dpi = dpi;
                DeleteObject(s.font);
                s.font = make_font(dpi);
                tip::set_font(s.font);
            });
            dock(h);
            return 0;
        }
        APPBAR_CB => {
            if wp as u32 == ABN_POSCHANGED {
                dock(h);
            }
            return 0;
        }
        WM_CLOSE => {
            if with(|s| s.shell) == Some(false) {
                let mut abd = appbar_data(h);
                SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
            DestroyWindow(h);
            return 0;
        }
        WM_DESTROY => {
            DeregisterShellHookWindow(h);
            PostQuitMessage(0);
            return 0;
        }
        WM_ENDSESSION if wp != 0 => std::process::exit(0),
        _ => {}
    }
    match m {
        keyhook::WM_WINKEY => {
            match wp {
                0 | 0x53 => start_menu(h),
                0x45 => {
                    start7::hide();
                    shell::open_folder(std::path::Path::new(""));
                }
                0x52 => {
                    start7::hide();
                    startmenu::run_dialog(null_mut());
                }
                0x44 => show_desktop(),
                0x153 => {
                    shell::exec("ms-screenclip:", "", None, None);
                }
                _ => {}
            }
            return 0;
        }
        WM_SYSCOMMAND if wp & 0xFFF0 == 0xF130 => {
            // SC_TASKLIST: Ctrl+Esc
            start_menu(h);
            return 0;
        }
        _ => {}
    }
    let pm = PINSMSG.load(Ordering::Relaxed);
    if pm != 0 && m == pm {
        refresh_pins(h);
        return 0;
    }
    let sh = SHELLHOOK.load(Ordering::Relaxed);
    if sh != 0 && m == sh {
        on_shell(h, (wp & 0x7fff) as u32, lp as HWND);
        return 0;
    }
    DefWindowProcW(h, m, wp, lp)
}

/// Sent by tb-settings after it saved the taskbar options.
fn opts_msg() -> u32 {
    thread_local! { static M: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
    M.with(|m| {
        if m.get() == 0 {
            let w = wide(common::tbopts::CHANGED_MSG);
            m.set(unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(w.as_ptr())
            });
        }
        m.get()
    })
}
