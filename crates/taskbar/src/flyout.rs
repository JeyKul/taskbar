//! Tray flyouts (volume + mixer, network, clock): one owner-drawn popup that shows
//! the rows a `Panel` provides. Closes on deactivate or Esc, like Windows 7.

use common::wide;
use std::cell::{Cell, RefCell};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
const WM_MOUSELEAVE: u32 = 0x02A3;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub enum Row {
    Head(String),
    /// `sig`: Wi-Fi signal 0..=100, drawn as bars on the right.
    Item {
        id: u32,
        text: String,
        sub: String,
        on: bool,
        sig: Option<u32>,
    },
    Slider {
        id: u32,
        text: String,
        level: f32,
        muted: bool,
    },
    Link {
        id: u32,
        text: String,
    },
    Sep,
    Big(String),
    Text(String),
    /// Room for a child control, physical px.
    Gap(i32),
}

pub enum Act {
    None,
    Refresh,
    Close,
}

pub trait Panel {
    /// Identifies the flyout: clicking its icon again closes it.
    fn kind(&self) -> u32;
    /// Width in physical px.
    fn width(&self, dpi: u32) -> i32;
    fn init(&mut self, _h: HWND, _dpi: u32, _font: HFONT) {}
    fn rows(&mut self) -> Vec<Row>;
    fn click(&mut self, _id: u32) -> Act {
        Act::None
    }
    fn slide(&mut self, _id: u32, _level: f32) {}
    fn mute(&mut self, _id: u32) {}
    /// Where the `Gap` row ended up (client coords).
    fn place(&mut self, _gap: RECT) {}
    /// Seconds between `tick`s while open (0 = none); `tick` true = rows changed.
    fn interval(&self) -> u32 {
        0
    }
    fn tick(&mut self) -> bool {
        false
    }
}

struct Fly {
    h: HWND,
    p: Box<dyn Panel>,
    rows: Vec<Row>,
    rects: Vec<RECT>,
    hover: Option<usize>,
    press: Option<usize>,
    drag: Option<usize>,
    dpi: u32,
    x: i32,
    y: i32,
    above: bool,
    fonts: [HFONT; 3],
}

thread_local! {
    static FLY: RefCell<Option<Fly>> = const { RefCell::new(None) };
    static LAST: Cell<(u32, u64)> = const { Cell::new((0, 0)) };
}
static OPEN: AtomicIsize = AtomicIsize::new(0);
const WM_REFRESH: u32 = WM_APP + 41;

const BG: u32 = 0x00FF_FFFF;
const BORDER: u32 = 0x00AA_A096;
const TEXT: u32 = 0x0020_2020;
const GRAY: u32 = 0x0070_6D6D;
const HOT: u32 = 0x00FB_EBD9;
const ACCENT: u32 = 0x00D7_7800;
const LINK: u32 = 0x00CC_6600;

/// Any thread: ask the open flyout to re-read its rows.
pub fn poke() {
    let h = OPEN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_REFRESH, 0, 0) };
    }
}

#[allow(dead_code)]
pub fn close() {
    let h = OPEN.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { DestroyWindow(h as HWND) };
    }
}

fn with<R>(f: impl FnOnce(&mut Fly) -> R) -> Option<R> {
    FLY.with(|c| c.try_borrow_mut().ok().and_then(|mut b| b.as_mut().map(f)))
}

fn sc(dpi: u32, v: i32) -> i32 {
    v * dpi.max(96) as i32 / 96
}

fn row_h(r: &Row, dpi: u32) -> i32 {
    match r {
        Row::Head(_) => sc(dpi, 28),
        Row::Item { sub, .. } => sc(dpi, if sub.is_empty() { 30 } else { 42 }),
        Row::Slider { .. } => sc(dpi, 50),
        Row::Link { .. } => sc(dpi, 28),
        Row::Sep => sc(dpi, 11),
        Row::Big(_) => sc(dpi, 46),
        Row::Text(_) => sc(dpi, 22),
        Row::Gap(px) => *px,
    }
}

/// Track of a slider row: (left, right, center y).
fn track(r: &RECT, dpi: u32) -> (i32, i32, i32) {
    (
        r.left + sc(dpi, 48),
        r.right - sc(dpi, 20),
        r.top + sc(dpi, 35),
    )
}

fn fill(dc: HDC, r: &RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, r, b);
        DeleteObject(b);
    }
}

fn text(dc: HDC, s: &str, r: &RECT, color: u32, font: HFONT, flags: u32) {
    unsafe {
        SelectObject(dc, font);
        SetTextColor(dc, color);
        let w = wide(s);
        let mut rr = *r;
        DrawTextW(
            dc,
            w.as_ptr(),
            -1,
            &mut rr,
            flags | DT_NOPREFIX | DT_END_ELLIPSIS | DT_SINGLELINE,
        );
    }
}

fn font(dpi: u32, px: i32, weight: i32) -> HFONT {
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            -sc(dpi, px),
            0,
            0,
            0,
            weight,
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

/// Re-read rows, lay them out, resize and reposition.
fn relayout(f: &mut Fly) {
    f.rows = f.p.rows();
    let w = f.p.width(f.dpi);
    let mut y = sc(f.dpi, 6);
    f.rects = f
        .rows
        .iter()
        .map(|r| {
            let rc = RECT {
                left: 0,
                top: y,
                right: w,
                bottom: y + row_h(r, f.dpi),
            };
            y = rc.bottom;
            rc
        })
        .collect();
    let hgt = y + sc(f.dpi, 6);
    unsafe {
        let m = MonitorFromPoint(POINT { x: f.x, y: f.y }, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(m, &mut mi);
        let wa = mi.rcWork;
        let gap = sc(f.dpi, 8);
        let left = (f.x - w / 2).min(wa.right - w - gap).max(wa.left + gap);
        let top = if f.above { f.y - hgt - gap } else { f.y + gap };
        SetWindowPos(f.h, HWND_TOPMOST, left, top, w, hgt, SWP_NOACTIVATE);
        InvalidateRect(f.h, null(), 0);
    }
    if let Some(k) = f.rows.iter().position(|r| matches!(r, Row::Gap(_))) {
        f.p.place(f.rects[k]);
    }
}

fn paint(f: &Fly, dc: HDC, rc: &RECT) {
    let d = f.dpi;
    fill(dc, rc, BG);
    unsafe {
        let b = CreateSolidBrush(BORDER);
        FrameRect(dc, rc, b);
        DeleteObject(b);
        SetBkMode(dc, TRANSPARENT as _);
    }
    let [norm, bold, big] = f.fonts;
    let pad = sc(d, 14);
    for (i, (row, r)) in f.rows.iter().zip(&f.rects).enumerate() {
        let hot = f.hover == Some(i);
        let inner = RECT {
            left: r.left + pad,
            right: r.right - pad,
            ..*r
        };
        match row {
            Row::Head(s) => text(
                dc,
                s,
                &RECT {
                    top: r.top + sc(d, 6),
                    ..inner
                },
                GRAY,
                bold,
                DT_LEFT | DT_TOP,
            ),
            Row::Item {
                text: s,
                sub,
                on,
                sig,
                ..
            } => {
                let mut inner = inner;
                if let Some(q) = sig {
                    let g = RECT {
                        left: inner.left,
                        right: inner.left + sc(d, 24),
                        ..*r
                    };
                    crate::sys::draw_link(
                        dc,
                        &g,
                        sc(d, 16),
                        crate::sys::Link::Wifi(*q),
                        crate::sys::NET_INTERNET,
                        TEXT,
                        0x00C8_C8C8,
                    );
                    inner.left += sc(d, 32);
                }
                let hl = RECT {
                    left: r.left + sc(d, 4),
                    right: r.right - sc(d, 4),
                    top: r.top + 1,
                    bottom: r.bottom - 1,
                };
                if hot {
                    fill(dc, &hl, HOT);
                }
                if *on {
                    fill(
                        dc,
                        &RECT {
                            left: hl.left,
                            right: hl.left + sc(d, 3),
                            top: hl.top + sc(d, 6),
                            bottom: hl.bottom - sc(d, 6),
                        },
                        ACCENT,
                    );
                }
                let f1 = if *on { bold } else { norm };
                if sub.is_empty() {
                    text(dc, s, &inner, TEXT, f1, DT_LEFT | DT_VCENTER);
                } else {
                    let mid = r.top + (r.bottom - r.top) / 2;
                    text(
                        dc,
                        s,
                        &RECT {
                            bottom: mid + sc(d, 1),
                            top: r.top + sc(d, 3),
                            ..inner
                        },
                        TEXT,
                        f1,
                        DT_LEFT | DT_BOTTOM,
                    );
                    text(
                        dc,
                        sub,
                        &RECT {
                            top: mid + sc(d, 1),
                            bottom: r.bottom - sc(d, 3),
                            ..inner
                        },
                        GRAY,
                        norm,
                        DT_LEFT | DT_TOP,
                    );
                }
            }
            Row::Slider {
                text: s,
                level,
                muted,
                ..
            } => {
                let top = RECT {
                    top: r.top + sc(d, 4),
                    bottom: r.top + sc(d, 22),
                    ..inner
                };
                let pct = if *muted {
                    "Muted".to_string()
                } else {
                    format!("{}%", (level * 100.0).round() as i32)
                };
                text(dc, &pct, &top, GRAY, norm, DT_RIGHT | DT_VCENTER);
                let tw = top.right - top.left - sc(d, 56);
                text(
                    dc,
                    s,
                    &RECT {
                        right: top.left + tw,
                        ..top
                    },
                    TEXT,
                    norm,
                    DT_LEFT | DT_VCENTER,
                );
                let (l, rt, cy) = track(r, d);
                let spk = RECT {
                    left: r.left + sc(d, 10),
                    right: r.left + sc(d, 40),
                    top: cy - sc(d, 12),
                    bottom: cy + sc(d, 12),
                };
                if hot {
                    fill(
                        dc,
                        &RECT {
                            left: spk.left - sc(d, 2),
                            right: spk.right + sc(d, 2),
                            ..spk
                        },
                        HOT,
                    );
                }
                crate::sys::draw_speaker(dc, &spk, sc(d, 16), *level, *muted, TEXT);
                let th = sc(d, 2);
                fill(
                    dc,
                    &RECT {
                        left: l,
                        right: rt,
                        top: cy - th,
                        bottom: cy + th,
                    },
                    0x00D2_CDC8,
                );
                let fx = l + ((rt - l) as f32 * level.clamp(0.0, 1.0)) as i32;
                fill(
                    dc,
                    &RECT {
                        left: l,
                        right: fx,
                        top: cy - th,
                        bottom: cy + th,
                    },
                    if *muted { 0x0099_9999 } else { ACCENT },
                );
                let k = RECT {
                    left: fx - sc(d, 5),
                    right: fx + sc(d, 5),
                    top: cy - sc(d, 9),
                    bottom: cy + sc(d, 9),
                };
                fill(dc, &k, if *muted { 0x0099_9999 } else { ACCENT });
            }
            Row::Link { text: s, .. } => {
                if hot {
                    fill(
                        dc,
                        &RECT {
                            left: r.left + sc(d, 4),
                            right: r.right - sc(d, 4),
                            ..*r
                        },
                        HOT,
                    );
                }
                text(dc, s, &inner, LINK, norm, DT_LEFT | DT_VCENTER);
            }
            Row::Sep => fill(
                dc,
                &RECT {
                    top: r.top + sc(d, 5),
                    bottom: r.top + sc(d, 6),
                    ..inner
                },
                0x00E3_E0DD,
            ),
            Row::Big(s) => text(dc, s, &inner, TEXT, big, DT_LEFT | DT_VCENTER),
            Row::Text(s) => text(dc, s, &inner, TEXT, norm, DT_LEFT | DT_VCENTER),
            Row::Gap(_) => {}
        }
    }
}

fn hit(f: &Fly, y: i32) -> Option<usize> {
    f.rects.iter().position(|r| y >= r.top && y < r.bottom)
}

fn level_at(f: &Fly, i: usize, x: i32) -> f32 {
    let (l, r, _) = track(&f.rects[i], f.dpi);
    ((x - l) as f32 / (r - l).max(1) as f32).clamp(0.0, 1.0)
}

/// Runs a panel action with the state borrowed, then handles the result unborrowed.
fn act(h: HWND, a: Option<Act>) {
    match a {
        Some(Act::Close) => unsafe {
            DestroyWindow(h);
        },
        Some(Act::Refresh) => {
            with(relayout);
        }
        _ => unsafe {
            InvalidateRect(h, null(), 0);
        },
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = (lp & 0xffff) as u16 as i16 as i32;
    let y = ((lp >> 16) & 0xffff) as u16 as i16 as i32;
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(h, &mut rc);
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, rc.right, rc.bottom);
            let old = SelectObject(mem, bmp);
            with(|f| paint(f, mem, &rc));
            BitBlt(dc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            EndPaint(h, &ps);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_REFRESH => {
            with(relayout);
            return 0;
        }
        WM_TIMER => {
            if with(|f| f.p.tick()).unwrap_or(false) {
                with(relayout);
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            let a = with(|f| {
                if let Some(i) = f.drag {
                    let lv = level_at(f, i, x);
                    if let Row::Slider { id, .. } = f.rows[i] {
                        f.p.slide(id, lv);
                    }
                    return Some(Act::Refresh);
                }
                let k = hit(f, y);
                if k != f.hover {
                    f.hover = k;
                    return Some(Act::None);
                }
                None
            })
            .flatten();
            if a.is_some() {
                act(h, a);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            with(|f| f.hover = None);
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_LBUTTONDOWN => {
            let a = with(|f| {
                let i = hit(f, y)?;
                f.press = Some(i);
                if let Row::Slider { id, .. } = f.rows[i] {
                    let (l, _, _) = track(&f.rects[i], f.dpi);
                    if x < l - f.dpi as i32 / 24 {
                        f.p.mute(id);
                    } else {
                        f.drag = Some(i);
                        let lv = level_at(f, i, x);
                        f.p.slide(id, lv);
                        SetCapture(h);
                    }
                    return Some(Act::Refresh);
                }
                None
            })
            .flatten();
            if a.is_some() {
                act(h, a);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            let a = with(|f| {
                f.drag = None;
                let i = hit(f, y)?;
                if f.press.take() != Some(i) {
                    return None;
                }
                match f.rows[i] {
                    Row::Item { id, .. } | Row::Link { id, .. } => Some(f.p.click(id)),
                    _ => None,
                }
            })
            .flatten();
            if a.is_some() {
                act(h, a);
            }
            return 0;
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT { x, y };
            ScreenToClient(h, &mut pt);
            let notches = ((wp >> 16) & 0xffff) as u16 as i16 as f32 / 120.0;
            let a = with(|f| {
                let i = hit(f, pt.y)
                    .or_else(|| f.rows.iter().position(|r| matches!(r, Row::Slider { .. })))?;
                if let Row::Slider { id, level, .. } = f.rows[i] {
                    f.p.slide(id, (level + 0.02 * notches).clamp(0.0, 1.0));
                    return Some(Act::Refresh);
                }
                None
            })
            .flatten();
            if a.is_some() {
                act(h, a);
            }
            return 0;
        }
        WM_KEYDOWN if wp == 0x1B => {
            DestroyWindow(h);
            return 0;
        }
        WM_ACTIVATE if wp & 0xffff == 0 => {
            DestroyWindow(h);
            return 0;
        }
        WM_DESTROY => {
            OPEN.store(0, Ordering::Relaxed);
            let old = FLY.with(|c| c.borrow_mut().take());
            if let Some(f) = old {
                LAST.with(|l| l.set((f.p.kind(), GetTickCount64())));
                for ft in f.fonts {
                    DeleteObject(ft);
                }
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}

/// Show `p` next to the screen point (x, y) on the bar edge. Showing the same kind
/// again (the icon clicked twice) closes it instead.
pub fn show(mut p: Box<dyn Panel>, x: i32, y: i32, above: bool, dpi: u32) {
    let kind = p.kind();
    let open = OPEN.load(Ordering::Relaxed);
    if open != 0 {
        let same = with(|f| f.p.kind() == kind).unwrap_or(false);
        unsafe { DestroyWindow(open as HWND) };
        if same {
            return;
        }
    }
    // The click on the icon deactivated (closed) it just now: that click meant "close".
    let (k, t) = LAST.with(|l| l.get());
    if k == kind && unsafe { GetTickCount64() } - t < 300 {
        return;
    }
    unsafe {
        let class = wide("Tb_Flyout");
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc),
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
        RegisterClassExW(&wc); // fails harmlessly when already registered
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            null(),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            10,
            10,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            return;
        }
        let fonts = [font(dpi, 12, 400), font(dpi, 12, 600), font(dpi, 30, 300)];
        p.init(h, dpi, fonts[0]);
        let secs = p.interval();
        FLY.with(|c| {
            *c.borrow_mut() = Some(Fly {
                h,
                p,
                rows: Vec::new(),
                rects: Vec::new(),
                hover: None,
                press: None,
                drag: None,
                dpi,
                x,
                y,
                above,
                fonts,
            });
        });
        OPEN.store(h as isize, Ordering::Relaxed);
        with(relayout);
        if secs > 0 {
            SetTimer(h, 1, secs * 1000, None);
        }
        common::anim::fade_in(h, 120);
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
    }
}
