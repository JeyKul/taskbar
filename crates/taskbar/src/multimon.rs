//! Taskbars on the other monitors (shell mode only), like Explorer's
//! `Shell_SecondaryTrayWnd`: Start button, buttons for the windows on that monitor, clock.
//! Each one reserves its monitor's work area. The primary bar owns the task list and the
//! shell hook; these bars read it (`bar::task_snapshot`) and are repainted by it.
//!
//! Also home of the monitor helpers other popups use instead of SM_CXSCREEN/SM_CYSCREEN.

use crate::theme::W7_FLAT;
use common::wide;
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    BOOL, HWND, LPARAM, LRESULT, POINT, RECT, SYSTEMTIME, WPARAM,
};
use windows_sys::Win32::Globalization::{
    GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, EnumDisplayMonitors, FillRect,
    FrameRect, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromWindow, SelectObject,
    SetBkMode, SetTextColor, DT_BOTTOM, DT_CENTER, DT_SINGLELINE, DT_TOP, HDC, HFONT, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DrawIconEx, LoadCursorW, PostMessageW, RegisterClassExW, SetForegroundWindow, SetWindowPos,
    ShowWindow, ShowWindowAsync, SystemParametersInfoW, TrackPopupMenu, DI_NORMAL, HICON,
    HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, MF_SEPARATOR, MF_STRING, SPIF_SENDCHANGE,
    SPI_SETWORKAREA, SWP_NOACTIVATE, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RETURNCMD, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_NULL, WM_PAINT, WM_RBUTTONUP, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const MONITORINFOF_PRIMARY: u32 = 1;

/// Full rect of a monitor, and whether it is the primary one.
#[derive(Clone, Copy)]
pub struct Mon {
    pub handle: HMONITOR,
    pub rect: RECT,
    pub primary: bool,
}

fn info(m: HMONITOR) -> Option<Mon> {
    let mut mi: MONITORINFO = unsafe { zeroed() };
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    (unsafe { GetMonitorInfoW(m, &mut mi) } != 0).then_some(Mon {
        handle: m,
        rect: mi.rcMonitor,
        primary: mi.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

unsafe extern "system" fn enum_cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    let v = &mut *(lp as *mut Vec<Mon>);
    if let Some(i) = info(m) {
        v.push(i);
    }
    1
}

pub fn monitors() -> Vec<Mon> {
    let mut v: Vec<Mon> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(enum_cb),
            &mut v as *mut _ as LPARAM,
        )
    };
    v
}

/// The monitor nearest to a screen point.
pub fn at(x: i32, y: i32) -> Option<Mon> {
    info(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

struct Sec {
    hwnd: HWND,
    mon: HMONITOR,
    rect: RECT,
    dpi: u32,
    font: HFONT,
    /// Windows shown here, in button order (snapshot from the last paint).
    items: Vec<HWND>,
    /// Pinned programs drawn before the windows (0 unless shown on every taskbar).
    npins: usize,
    /// -1 none, -2 Start, -3 clock, k = button k.
    hover: i32,
    tracking: bool,
}

impl Sec {
    fn px(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }
    fn w(&self) -> i32 {
        self.rect.right - self.rect.left
    }
    fn h(&self) -> i32 {
        self.px(W7_FLAT.height)
    }
    fn start_rect(&self) -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: self.px(W7_FLAT.start_w),
            bottom: self.h(),
        }
    }
    fn clock_rect(&self) -> RECT {
        RECT {
            left: self.w() - self.px(W7_FLAT.clock_w),
            top: 0,
            right: self.w(),
            bottom: self.h(),
        }
    }
    fn button_rect(&self, k: usize) -> RECT {
        let w = self.px(W7_FLAT.task_w);
        let l = self.px(W7_FLAT.start_w + W7_FLAT.gap) + k as i32 * w;
        RECT {
            left: l,
            top: 0,
            right: l + w,
            bottom: self.h(),
        }
    }
    fn hit(&self, x: i32) -> i32 {
        if x < self.start_rect().right {
            return -2;
        }
        if x >= self.clock_rect().left {
            return -3;
        }
        (0..self.npins + self.items.len())
            .find(|&k| {
                let r = self.button_rect(k);
                x >= r.left && x < r.right && r.right <= self.clock_rect().left
            })
            .map_or(-1, |k| k as i32)
    }
}

thread_local! {
    static SEC: RefCell<Vec<Sec>> = const { RefCell::new(Vec::new()) };
    static OPTS: std::cell::Cell<common::tbopts::Opts> = std::cell::Cell::new(common::tbopts::Opts::default());
}

fn opts() -> common::tbopts::Opts {
    OPTS.with(|o| o.get())
}

fn with<R>(h: HWND, f: impl FnOnce(&mut Sec) -> R) -> Option<R> {
    SEC.with(|c| {
        c.try_borrow_mut()
            .ok()
            .and_then(|mut v| v.iter_mut().find(|s| s.hwnd == h).map(f))
    })
}

fn class() -> Vec<u16> {
    wide("Shell_SecondaryTrayWnd")
}

fn register() {
    let cls = class();
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: unsafe { GetModuleHandleW(null()) },
        hIcon: null_mut(),
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: null_mut(),
    };
    unsafe { RegisterClassExW(&wc) }; // fails harmlessly when already registered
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

/// Dock `h` at the bottom of its monitor and reserve the space.
fn place(h: HWND) {
    let Some((rect, height)) = with(h, |s| {
        s.dpi = unsafe { GetDpiForWindow(h) }.max(96);
        unsafe { DeleteObject(s.font) };
        s.font = make_font(s.dpi);
        (s.rect, s.h())
    }) else {
        return;
    };
    unsafe {
        let mut work = RECT {
            bottom: rect.bottom - height,
            ..rect
        };
        SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            &mut work as *mut RECT as _,
            SPIF_SENDCHANGE,
        );
        SetWindowPos(
            h,
            HWND_TOPMOST,
            rect.left,
            rect.bottom - height,
            rect.right - rect.left,
            height,
            SWP_NOACTIVATE,
        );
        InvalidateRect(h, null(), 0);
    }
}

/// (Re)create one bar per non-primary monitor. Called at start and on WM_DISPLAYCHANGE.
pub fn rebuild() {
    destroy();
    let o = common::tbopts::load();
    OPTS.with(|c| c.set(o));
    if !o.all_displays {
        return;
    }
    register();
    let cls = class();
    let title = wide("Taskbar");
    for m in monitors().into_iter().filter(|m| !m.primary) {
        let r = m.rect;
        let h = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                r.left,
                r.bottom - 40,
                r.right - r.left,
                40,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if h.is_null() {
            common::slog!("secondary bar create failed");
            continue;
        }
        let dpi = unsafe { GetDpiForWindow(h) }.max(96);
        let pushed = SEC.with(|c| {
            c.try_borrow_mut()
                .map(|mut v| {
                    v.push(Sec {
                        hwnd: h,
                        mon: m.handle,
                        rect: r,
                        dpi,
                        font: make_font(dpi),
                        items: Vec::new(),
                        npins: 0,
                        hover: -1,
                        tracking: false,
                    })
                })
                .is_ok()
        });
        if !pushed {
            unsafe { DestroyWindow(h) };
            continue;
        }
        place(h);
        unsafe { ShowWindow(h, SW_SHOWNOACTIVATE) };
    }
    common::slog!("secondary bars: {}", SEC.with(|c| c.borrow().len()));
}

pub fn destroy() {
    let all: Vec<(HWND, HFONT, RECT)> = SEC.with(|c| {
        c.try_borrow_mut()
            .map(|mut v| v.drain(..).map(|s| (s.hwnd, s.font, s.rect)).collect())
            .unwrap_or_default()
    });
    for (h, f, r) in all {
        unsafe {
            DestroyWindow(h);
            DeleteObject(f);
            // Give the space back (a rebuild reserves it again).
            let mut work = r;
            SystemParametersInfoW(
                SPI_SETWORKAREA,
                0,
                &mut work as *mut RECT as _,
                SPIF_SENDCHANGE,
            );
        }
    }
}

unsafe extern "system" fn on_move(
    _: HWINEVENTHOOK,
    _: u32,
    h: HWND,
    obj: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if obj == 0 /* OBJID_WINDOW */ && !h.is_null() {
        refresh();
        InvalidateRect(crate::bar::hwnd(), null(), 0);
    }
}

/// A window dragged to another monitor moves its button (no shell hook event for that).
/// Out-of-context hook: delivered through this thread's message loop, no polling.
pub fn watch_moves() {
    const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
    const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
    let h = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MOVESIZEEND,
            EVENT_SYSTEM_MOVESIZEEND,
            null_mut(),
            Some(on_move),
            0,
            0,
            0,
        )
    };
    let h2 = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MINIMIZEEND,
            EVENT_SYSTEM_MINIMIZEEND,
            null_mut(),
            Some(on_move),
            0,
            0,
            0,
        )
    };
    if h.is_null() || h2.is_null() {
        common::slog!("SetWinEventHook failed");
    }
}

/// Task list or clock changed: repaint all secondary bars.
pub fn refresh() {
    let hs: Vec<HWND> = SEC.with(|c| {
        c.try_borrow()
            .map(|v| v.iter().map(|s| s.hwnd).collect())
            .unwrap_or_default()
    });
    for h in hs {
        unsafe { InvalidateRect(h, null(), 0) };
    }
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

fn paint(h: HWND, hdc: HDC) {
    let (tasks, active) = crate::bar::task_snapshot().unwrap_or_default();
    let t = &W7_FLAT;
    with(h, |s| {
        let o = opts();
        s.items = tasks
            .iter()
            .filter(|(w, _)| {
                o.all_windows || unsafe { MonitorFromWindow(*w, MONITOR_DEFAULTTONEAREST) } == s.mon
            })
            .map(|x| x.0)
            .collect();
        let pins = if o.pins_everywhere {
            crate::bar::pin_icons()
        } else {
            Vec::new()
        };
        s.npins = pins.len();
        let (w, hh) = (s.w(), s.h());
        unsafe {
            let mem = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, w, hh);
            let old = SelectObject(mem, bmp);
            fill(
                mem,
                &RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: hh,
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

            let sr = inset(s.start_rect(), s.px(4));
            if s.hover == -2 {
                fill(mem, &sr, t.hover);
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

            let ic = s.px(t.icon);
            let limit = s.clock_rect().left;
            for (k, &icon) in pins.iter().enumerate() {
                let r = s.button_rect(k);
                if r.right > limit {
                    break;
                }
                if s.hover == k as i32 {
                    fill(mem, &inset(r, s.px(2)), t.hover);
                }
                if !icon.is_null() {
                    DrawIconEx(
                        mem,
                        r.left + (r.right - r.left - ic) / 2,
                        r.top + (r.bottom - r.top - ic) / 2,
                        icon,
                        ic,
                        ic,
                        0,
                        null_mut(),
                        DI_NORMAL,
                    );
                }
            }
            for (k, &win) in s.items.iter().enumerate() {
                let k = k + s.npins;
                let r = s.button_rect(k);
                if r.right > limit {
                    break;
                }
                let b = inset(r, s.px(2));
                let is_active = win == active;
                let bg = if is_active {
                    t.active
                } else if s.hover == k as i32 {
                    t.hover
                } else {
                    t.running
                };
                fill(mem, &b, bg);
                frame(
                    mem,
                    &b,
                    if is_active {
                        t.border
                    } else {
                        t.running_border
                    },
                );
                let lh = s.px(2).max(2);
                let m = if is_active { 0 } else { s.px(8) };
                fill(
                    mem,
                    &RECT {
                        left: b.left + 1 + m,
                        top: b.bottom - 1 - lh,
                        right: b.right - 1 - m,
                        bottom: b.bottom - 1,
                    },
                    if is_active { t.accent_active } else { t.accent },
                );
                let icon: HICON = tasks
                    .iter()
                    .find(|x| x.0 == win)
                    .map_or(null_mut(), |x| x.1);
                if !icon.is_null() {
                    DrawIconEx(
                        mem,
                        r.left + (r.right - r.left - ic) / 2,
                        r.top + (r.bottom - r.top - ic) / 2,
                        icon,
                        ic,
                        ic,
                        0,
                        null_mut(),
                        DI_NORMAL,
                    );
                }
            }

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
            if s.hover == -3 {
                fill(mem, &inset(cr, s.px(2)), t.hover);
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

            BitBlt(hdc, 0, 0, w, hh, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
        }
    });
}

fn lo(lp: LPARAM) -> i32 {
    (lp & 0xffff) as u16 as i16 as i32
}

fn client_to_screen(h: HWND, r: RECT) -> RECT {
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
    RECT {
        left: a.x,
        top: a.y,
        right: b.x,
        bottom: b.y,
    }
}

fn click(h: HWND, x: i32) {
    let Some((hit, item, sr, dpi)) = with(h, |s| {
        let k = s.hit(x);
        let k = if k >= 0 && (k as usize) < s.npins {
            -10 - k
        } else if k >= 0 {
            k - s.npins as i32
        } else {
            k
        };
        (
            k,
            if k >= 0 {
                s.items.get(k as usize).copied()
            } else {
                None
            },
            if k == -3 {
                s.clock_rect()
            } else {
                s.start_rect()
            },
            s.dpi,
        )
    }) else {
        return;
    };
    match hit {
        -2 => crate::start7::toggle(client_to_screen(h, sr), true, dpi),
        -3 => {
            let r = client_to_screen(h, sr);
            crate::flyout::show(
                Box::new(crate::panels::Clock::new()),
                (r.left + r.right) / 2,
                r.top,
                true,
                dpi,
            );
        }
        k if k <= -10 => crate::bar::launch_pin((-10 - k) as usize),
        k if k >= 0 => {
            if let Some(w) = item {
                let active = crate::bar::task_snapshot()
                    .map(|x| x.1)
                    .unwrap_or(null_mut());
                crate::bar::activate(w, w == active);
            }
        }
        _ => {}
    }
}

fn right_click(h: HWND, x: i32) {
    let Some(Some(w)) = with(h, |s| {
        let k = s.hit(x) - s.npins as i32;
        if k >= 0 {
            s.items.get(k as usize).copied()
        } else {
            None
        }
    }) else {
        return;
    };
    crate::bar::task_menu(w, |items| unsafe {
        let m = CreatePopupMenu();
        for &(id, t) in items {
            if id == 0 {
                AppendMenuW(m, MF_SEPARATOR, 0, null());
            } else {
                AppendMenuW(m, MF_STRING, id, wide(t).as_ptr());
            }
        }
        common::menuicon::apply(m);
        let mut pt = POINT { x, y: 0 };
        ClientToScreen(h, &mut pt);
        SetForegroundWindow(h);
        let c = TrackPopupMenu(
            m,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            h,
            null(),
        );
        PostMessageW(h, WM_NULL, 0, 0);
        DestroyMenu(m);
        c.max(0) as usize
    });
}
unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            paint(h, dc);
            EndPaint(h, &ps);
            return 0;
        }
        0x0005 /* WM_SIZE */ if wp == 1 /* SIZE_MINIMIZED */ => {
            ShowWindowAsync(h, SW_SHOWNOACTIVATE);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            let x = lo(lp);
            if let Some((changed, track)) = with(h, |s| {
                let n = s.hit(x);
                let c = n != s.hover;
                s.hover = n;
                let t = !s.tracking;
                s.tracking = true;
                (c, t)
            }) {
                if track {
                    let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                    TrackMouseEvent(&mut tme);
                }
                if changed {
                    InvalidateRect(h, null(), 0);
                }
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            with(h, |s| {
                s.hover = -1;
                s.tracking = false;
            });
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_LBUTTONUP => {
            click(h, lo(lp));
            return 0;
        }
        WM_RBUTTONUP => {
            right_click(h, lo(lp));
            return 0;
        }
        WM_DPICHANGED => {
            place(h);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}
