//! Progress window of one job. Windows 11 look (DWM rounded corners, light/dark title
//! bar and colors) with the W10/11 live speed graph, plus the W7-style light sweep on
//! the progress bar. Custom GDI drawing, double-buffered, DPI aware.
//! Runs on its own thread; reads the job's `Ctl` counters, never blocks the copy.

use crate::exec::{free_name, Choice, Ctl, Question};
use common::wide;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Once};
use std::time::Instant;
use windows_sys::Win32::Foundation::{FILETIME, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetStockObject,
    GradientFill, InvalidateRect, LineTo, MoveToEx, Polygon, RoundRect, SelectObject, SetBkMode,
    SetTextColor, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    GRADIENT_FILL_RECT_H, GRADIENT_FILL_RECT_V, GRADIENT_RECT, HDC, HFONT, NULL_BRUSH, NULL_PEN,
    PAINTSTRUCT, PS_DOT, PS_SOLID, SRCCOPY, TRANSPARENT, TRIVERTEX,
};
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    CloseThemeData, DrawThemeBackground, GetThemePartSize, HTHEME, PBFS_ERROR, PBFS_NORMAL,
    PBFS_PAUSED, PP_BAR, PP_FILL, PP_MOVEOVERLAY, TS_TRUE,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, OpenThemeDataForDpi,
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostQuitMessage, RegisterClassExW, SetTimer, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage,
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, MSG, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOWNORMAL, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT, WM_THEMECHANGED, WM_TIMER,
    WNDCLASSEXW, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER: usize = 1;
/// Animation frame (W7 sweep); counters are sampled every SAMPLE_EVERY frames.
const FRAME_MS: u32 = 33;
const SAMPLE_EVERY: u32 = 8;
const W: i32 = 480;
const H: i32 = 284;
const PAD: i32 = 20;

/// COLORREF from 0xRRGGBB.
const fn rgb(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| -> u32 {
        let (x, y) = (((a >> s) & 0xFF) as f32, ((b >> s) & 0xFF) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(0) | ch(8) | ch(16)
}

struct Theme {
    dark: bool,
    /// Glass: the background is see-through (two-pass paint, see `bg_now`).
    aero: bool,
    bg: u32,
    text: u32,
    sub: u32,
    line: u32,
    hover: u32,
    accent: u32,
}

fn theme() -> Theme {
    let dark = common::look::dark();
    let mut t = if dark {
        Theme {
            dark: true,
            aero: false,
            bg: rgb(0x202020),
            text: rgb(0xFFFFFF),
            sub: rgb(0xC5C5C5),
            line: rgb(0x3A3A3A),
            hover: rgb(0x2D2D2D),
            accent: rgb(0x60CDFF),
        }
    } else {
        Theme {
            dark: false,
            aero: false,
            bg: rgb(0xF3F3F3),
            text: rgb(0x1A1A1A),
            sub: rgb(0x5F5F5F),
            line: rgb(0xE0E0E0),
            hover: rgb(0xE6E6E6),
            accent: rgb(0x005FB8),
        }
    };
    if let Some(a) = common::look::accent(dark) {
        t.accent = a;
    }
    t.aero = common::look::aero();
    t
}

thread_local! {
    /// Two-pass glass paint: 0 = normal, 1 = over black, 2 = over white.
    static PASS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// The window background for the current paint pass: on glass, the theme colour at the
/// card opacity over black or white (the difference becomes the alpha).
fn bg_now(t: &Theme) -> u32 {
    match PASS.with(|p| p.get()) {
        0 => t.bg,
        p => common::look::over(
            t.bg,
            common::look::scale_alpha(0.55, common::look::opacity()),
            if p == 1 { 0.0 } else { 255.0 },
        ),
    }
}

/// Glass or shader backdrop per the look settings.
unsafe fn apply_glass(h: HWND, t: &Theme) {
    let shader = if t.aero {
        common::look::shader()
    } else {
        String::new()
    };
    let shaded = !shader.is_empty() && common::backdrop::start(h, &shader, t.dark);
    if !shaded {
        common::backdrop::stop(h);
    }
    common::look::glass(h, t.aero && !shaded, t.dark);
}

const PAUSED: u32 = rgb(0xE8B000);
const ERROR: u32 = rgb(0xC42B1C);

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Pause,
    Cancel,
    Replace,
    Skip,
    Both,
    All,
}

/// Display text for the open conflict question.
struct QInfo {
    key: std::path::PathBuf,
    head: String,
    src: String,
    dst: String,
    both: String,
}

fn file_info(p: &std::path::Path) -> String {
    use std::os::windows::fs::MetadataExt;
    match std::fs::metadata(p) {
        Ok(m) => format!(
            "{}, modified {}",
            fmt_bytes(m.len() as f64),
            fmt_time(m.last_write_time())
        ),
        Err(_) => String::new(),
    }
}

/// FILETIME (UTC) -> local "dd.mm.yyyy hh:mm".
fn fmt_time(ft: u64) -> String {
    let utc = FILETIME {
        dwLowDateTime: ft as u32,
        dwHighDateTime: (ft >> 32) as u32,
    };
    let mut l = utc;
    unsafe { FileTimeToLocalFileTime(&utc, &mut l) };
    let t = ((l.dwHighDateTime as u64) << 32 | l.dwLowDateTime as u64) / 10_000_000;
    let (days, sec) = ((t / 86400) as i64, t % 86400);
    // civil-from-days (H. Hinnant); 134774 = days 1601-01-01 .. 1970-01-01
    let z = days - 134_774 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{d:02}.{m:02}.{y} {:02}:{:02}", sec / 3600, sec / 60 % 60)
}

fn qinfo(q: &Question) -> QInfo {
    let name = |p: &std::path::Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let folder = q.dst.parent().map(|p| name(p)).unwrap_or_default();
    QInfo {
        key: q.dst.clone(),
        head: format!("\"{}\" already exists in \"{}\"", name(&q.dst), folder),
        src: format!("Incoming: {}", file_info(&q.src)),
        dst: format!("Existing: {}", file_info(&q.dst)),
        both: format!("The copy will be named \"{}\"", name(&free_name(&q.dst))),
    }
}

struct State {
    ctl: Arc<Ctl>,
    title: Vec<u16>,
    sub: Vec<u16>,
    theme: Theme,
    dpi: u32,
    fonts: [HFONT; 4], // title, body, strong, icons
    /// (progress 0..1, bytes/s) per sample: the graph is laid out by progress like W10/11.
    samples: Vec<(f32, f32)>,
    last_bytes: u64,
    last_t: Instant,
    start: Instant,
    speed: f64,
    eta: Option<f64>,
    frame: u32,
    /// Header animation clock; stops while paused.
    anim: u32,
    hot: Option<Btn>,
    tracking: bool,
    last_pct: i32,
    /// uxtheme PROGRESS class (0 = unavailable, use own drawing).
    ptheme: HTHEME,
    q: Option<QInfo>,
    /// "Do this for all conflicts" checkbox.
    all: bool,
}

impl State {
    fn s(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }

    fn progress(&self) -> f32 {
        let (tb, ti) = (
            self.ctl.total_bytes.load(Ordering::Relaxed),
            self.ctl.total_items.load(Ordering::Relaxed),
        );
        // Bytes describe big copies; item counts describe deletes, renames and tiny files.
        let fb = if tb >= 1 << 20 {
            Some(self.ctl.bytes.load(Ordering::Relaxed) as f32 / tb as f32)
        } else {
            None
        };
        let fi = if ti > 0 {
            self.ctl.items_done() as f32 / ti as f32
        } else {
            0.0
        };
        fb.map_or(fi, |b| b.max(0.0)).clamp(0.0, 1.0)
    }

    fn sample(&mut self) {
        let now = Instant::now();
        let b = self.ctl.bytes.load(Ordering::Relaxed);
        let dt = now.duration_since(self.last_t).as_secs_f64().max(1e-3);
        let inst = b.saturating_sub(self.last_bytes) as f64 / dt;
        (self.last_bytes, self.last_t) = (b, now);
        if self.ctl.is_paused() {
            return;
        }
        self.speed = if self.samples.is_empty() {
            inst
        } else {
            self.speed * 0.7 + inst * 0.3
        };
        let p = self.progress();
        self.samples.push((p, self.speed as f32));
        if self.samples.len() > 4096 {
            self.samples.drain(..2048);
        }
        let el = self.start.elapsed().as_secs_f64();
        if p > 0.01 {
            let raw = el * (1.0 - p as f64) / p as f64;
            self.eta = Some(self.eta.map_or(raw, |e| e * 0.8 + raw * 0.2));
        }
    }

    /// Conflict panel rows (Replace, Skip, Both) and the "for all" checkbox.
    fn opt_rect(&self, b: Btn, cw: i32) -> RECT {
        let s = |v| self.s(v);
        match b {
            Btn::All => RECT {
                left: s(PAD),
                top: s(240),
                right: s(PAD + 260),
                bottom: s(262),
            },
            _ => {
                let i = match b {
                    Btn::Replace => 0,
                    Btn::Skip => 1,
                    _ => 2,
                };
                let top = s(122 + i * 38);
                RECT {
                    left: s(PAD - 6),
                    top,
                    right: cw - s(PAD - 6),
                    bottom: top + s(36),
                }
            }
        }
    }

    fn btn_rect(&self, b: Btn, client_w: i32) -> RECT {
        if b != Btn::Pause && b != Btn::Cancel {
            return self.opt_rect(b, client_w);
        }
        let (sz, gap) = (self.s(32), self.s(4));
        let right = client_w - self.s(PAD) - if b == Btn::Pause { sz + gap } else { 0 };
        let top = self.s(64);
        RECT {
            left: right - sz,
            top,
            right,
            bottom: top + sz,
        }
    }
}

fn fonts(dpi: u32) -> [HFONT; 4] {
    let f = |px: i32, weight: i32, face: &str| {
        let w = wide(face);
        unsafe {
            CreateFontW(
                -(px * dpi as i32 / 96),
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
                w.as_ptr(),
            )
        }
    };
    [
        f(17, 600, "Segoe UI"),
        f(12, 400, "Segoe UI"),
        f(13, 600, "Segoe UI"),
        f(16, 400, "Segoe Fluent Icons"),
    ]
}

fn free_fonts(f: &[HFONT; 4]) {
    for &h in f {
        unsafe { DeleteObject(h) };
    }
}

pub fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn fmt_bytes(b: f64) -> String {
    const U: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = b;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} {}", v as u64, U[0])
    } else if v < 10.0 {
        format!("{v:.1} {}", U[i])
    } else {
        format!("{v:.0} {}", U[i])
    }
}

fn fmt_eta(s: f64) -> String {
    let s = s.round() as u64;
    match s {
        0..=4 => "A few seconds".into(),
        5..=59 => format!("About {s} seconds"),
        60..=119 => "About 1 minute".into(),
        120..=3599 => format!("About {} minutes", s / 60),
        _ => format!("About {} hours {} minutes", s / 3600, (s % 3600) / 60),
    }
}

unsafe fn text(dc: HDC, font: HFONT, color: u32, s: &str, mut r: RECT, flags: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    SelectObject(dc, font);
    SetTextColor(dc, color);
    DrawTextW(
        dc,
        if w.is_empty() {
            [0u16].as_ptr()
        } else {
            w.as_ptr()
        },
        w.len() as i32,
        &mut r,
        flags | DT_SINGLELINE | DT_NOPREFIX,
    );
}

unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let b = CreateSolidBrush(c);
    FillRect(dc, &r, b);
    DeleteObject(b);
}

unsafe fn round_rect(dc: HDC, r: RECT, rad: i32, fill_c: Option<u32>, pen_c: Option<u32>) {
    let b = fill_c.map(|c| CreateSolidBrush(c));
    let p = pen_c.map(|c| CreatePen(PS_SOLID, 1, c));
    let ob = SelectObject(dc, b.unwrap_or(GetStockObject(NULL_BRUSH)));
    let op = SelectObject(dc, p.unwrap_or(GetStockObject(NULL_PEN)));
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad, rad);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    if let Some(b) = b {
        DeleteObject(b);
    }
    if let Some(p) = p {
        DeleteObject(p);
    }
}

fn vertex(x: i32, y: i32, c: u32) -> TRIVERTEX {
    let ch = |s: u32| (((c >> s) & 0xFF) as u16) << 8;
    TRIVERTEX {
        x,
        y,
        Red: ch(0),
        Green: ch(8),
        Blue: ch(16),
        Alpha: 0,
    }
}

/// Horizontal gradient a -> b over r.
unsafe fn hgrad(dc: HDC, r: RECT, a: u32, b: u32) {
    if r.right <= r.left {
        return;
    }
    let v = [vertex(r.left, r.top, a), vertex(r.right, r.bottom, b)];
    let m = GRADIENT_RECT {
        UpperLeft: 0,
        LowerRight: 1,
    };
    GradientFill(
        dc,
        v.as_ptr(),
        2,
        &m as *const GRADIENT_RECT as _,
        1,
        GRADIENT_FILL_RECT_H,
    );
}

/// W7-style animated header: a tinted band behind the title with soft light streaks
/// drifting across at different speeds, fading into the window background.
unsafe fn header_band(dc: HDC, st: &State, cw: i32, c: u32) {
    let t = &st.theme;
    let (bh, fade) = (st.s(60), st.s(14));
    let base = mix(c, t.bg, if t.dark { 0.72 } else { 0.80 });
    let glow = if t.dark {
        mix(c, t.bg, 0.35)
    } else {
        mix(c, rgb(0xFFFFFF), 0.55)
    };
    fill(
        dc,
        RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: bh,
        },
        base,
    );
    for i in 0..3u32 {
        let w = (cw as f32 * (0.30 + 0.12 * i as f32)) as i32;
        let period = 300 + 110 * i; // frames per pass: 10-17 s, unhurried like W7
        let span = cw + w;
        let off = (st.anim.wrapping_add(i * 97) % period) as i64 * span as i64 / period as i64;
        let x = off as i32 - w;
        let peak = mix(base, glow, 0.55 + 0.2 * i as f32);
        let mid = x + w / 2;
        hgrad(
            dc,
            RECT {
                left: x.max(0),
                top: 0,
                right: mid.clamp(0, cw),
                bottom: bh,
            },
            base,
            peak,
        );
        hgrad(
            dc,
            RECT {
                left: mid.clamp(0, cw),
                top: 0,
                right: (x + w).min(cw),
                bottom: bh,
            },
            peak,
            base,
        );
    }
    vgrad(
        dc,
        RECT {
            left: 0,
            top: bh,
            right: cw,
            bottom: bh + fade,
        },
        base,
        bg_now(t),
    );
}

/// Vertical gradient a (top) -> b (bottom) over r.
unsafe fn vgrad(dc: HDC, r: RECT, a: u32, b: u32) {
    if r.bottom <= r.top {
        return;
    }
    let v = [vertex(r.left, r.top, a), vertex(r.right, r.bottom, b)];
    let m = GRADIENT_RECT {
        UpperLeft: 0,
        LowerRight: 1,
    };
    GradientFill(
        dc,
        v.as_ptr(),
        2,
        &m as *const GRADIENT_RECT as _,
        1,
        GRADIENT_FILL_RECT_V,
    );
}

unsafe fn paint(st: &State, dc: HDC, cw: i32, ch: i32) {
    let t = &st.theme;
    let s = |v| st.s(v);
    fill(
        dc,
        RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        },
        bg_now(t),
    );
    SetBkMode(dc, TRANSPARENT as _);
    let (l, r) = (s(PAD), cw - s(PAD));
    let line = |top: i32, hgt: i32| RECT {
        left: l,
        top: s(top),
        right: r,
        bottom: s(top + hgt),
    };

    let paused = st.ctl.is_paused();
    let errors = st.ctl.failed.load(Ordering::Relaxed) > 0;
    let state_c = if paused {
        PAUSED
    } else if errors {
        ERROR
    } else {
        t.accent
    };
    header_band(dc, st, cw, state_c);

    // Header
    let mut hr = line(14, 26);
    hr.right = r - s(76);
    text(
        dc,
        st.fonts[0],
        t.text,
        &String::from_utf16_lossy(&st.title),
        hr,
        DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS,
    );
    let mut sr = line(40, 18);
    sr.right = r - s(76);
    text(
        dc,
        st.fonts[1],
        t.sub,
        &String::from_utf16_lossy(&st.sub),
        sr,
        DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS,
    );

    let p = st.progress();
    let status = if st.q.is_some() {
        "Waiting for your decision".to_string()
    } else if paused {
        format!("Paused - {}% complete", (p * 100.0) as i32)
    } else {
        format!("{}% complete", (p * 100.0) as i32)
    };
    text(
        dc,
        st.fonts[2],
        t.text,
        &status,
        line(66, 28),
        DT_LEFT | DT_VCENTER,
    );

    // Buttons: pause/resume + cancel (Segoe Fluent Icons glyphs).
    for b in [Btn::Pause, Btn::Cancel] {
        let br = st.btn_rect(b, cw);
        if st.hot == Some(b) {
            round_rect(dc, br, s(8), Some(t.hover), None);
        }
        let g = match b {
            Btn::Pause if paused => "\u{E768}",
            Btn::Pause => "\u{E769}",
            _ => "\u{E711}",
        };
        text(
            dc,
            st.fonts[3],
            t.text,
            g,
            br,
            0x1 /* DT_CENTER */ | DT_VCENTER,
        );
    }

    if let Some(q) = &st.q {
        conflict_panel(dc, st, q, cw);
        return;
    }

    // Speed graph (W10/11): x = progress, y = speed. Done part tinted, area filled.
    let g = line(104, 84);
    let gw = (g.right - g.left).max(1);
    let gh = g.bottom - g.top;
    let px = g.left + (gw as f32 * p) as i32;
    fill(dc, RECT { right: px, ..g }, mix(state_c, t.bg, 0.86));
    let max = st.samples.iter().map(|x| x.1).fold(1.0f32, f32::max) * 1.15;
    if st.samples.len() > 1 {
        let mut pts: Vec<POINT> = Vec::with_capacity(st.samples.len() + 2);
        pts.push(POINT {
            x: g.left,
            y: g.bottom,
        });
        for &(sp, v) in &st.samples {
            pts.push(POINT {
                x: g.left + (gw as f32 * sp) as i32,
                y: g.bottom - (gh as f32 * (v / max)) as i32,
            });
        }
        pts.push(POINT {
            x: pts[pts.len() - 1].x,
            y: g.bottom,
        });
        let b = CreateSolidBrush(mix(state_c, t.bg, 0.55));
        let pn = CreatePen(PS_SOLID, s(1).max(1), state_c);
        let (ob, op) = (SelectObject(dc, b), SelectObject(dc, pn));
        Polygon(dc, pts.as_ptr(), pts.len() as i32);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(pn);
        // Current speed: dotted line + label.
        if !paused && st.speed > 0.0 {
            let y = g.bottom - (gh as f32 * (st.speed as f32 / max)) as i32;
            let pn = CreatePen(PS_DOT, 1, t.text);
            let op = SelectObject(dc, pn);
            MoveToEx(dc, g.left, y, null_mut());
            LineTo(dc, g.right, y);
            SelectObject(dc, op);
            DeleteObject(pn);
            let lr = RECT {
                left: g.left,
                top: y - s(18),
                right: g.right - s(4),
                bottom: y - s(2),
            };
            text(
                dc,
                st.fonts[1],
                t.text,
                &format!("Speed: {}/s", fmt_bytes(st.speed)),
                lr,
                DT_RIGHT | DT_VCENTER,
            );
        }
    }
    round_rect(
        dc,
        RECT {
            right: g.right + 1,
            bottom: g.bottom + 1,
            ..g
        },
        s(6),
        None,
        Some(t.line),
    );

    // Progress bar. Preferred: the system theme's own PROGRESS parts (the Windows 7
    // glossy bar and its moving glow, still shipped in Windows 11), drawn at runtime.
    // Fallback: flat accent bar with our own light sweep.
    if st.ptheme != 0 {
        let bar = RECT {
            left: l,
            top: s(192),
            right: r,
            bottom: s(207),
        };
        DrawThemeBackground(st.ptheme, dc, PP_BAR, 0, &bar, null());
        let inner = RECT {
            left: bar.left + 1,
            top: bar.top + 1,
            right: bar.right - 1,
            bottom: bar.bottom - 1,
        };
        let fr = RECT {
            right: inner.left + ((inner.right - inner.left) as f32 * p) as i32,
            ..inner
        };
        if fr.right > fr.left {
            let fs = if paused {
                PBFS_PAUSED
            } else if errors {
                PBFS_ERROR
            } else {
                PBFS_NORMAL
            };
            DrawThemeBackground(st.ptheme, dc, PP_FILL, fs, &fr, null());
            if !paused {
                let mut sz: SIZE = zeroed();
                let ow =
                    if GetThemePartSize(st.ptheme, dc, PP_MOVEOVERLAY, 0, null(), TS_TRUE, &mut sz)
                        >= 0
                        && sz.cx > 0
                    {
                        sz.cx
                    } else {
                        s(80)
                    };
                let fw = fr.right - fr.left;
                let period = 75u32; // ~2.5 s per pass, like W7
                let x = fr.left - ow
                    + ((fw + ow) as f32 * (st.frame % period) as f32 / period as f32) as i32;
                let orc = RECT {
                    left: x,
                    top: fr.top,
                    right: x + ow,
                    bottom: fr.bottom,
                };
                DrawThemeBackground(st.ptheme, dc, PP_MOVEOVERLAY, 0, &orc, &fr);
            }
        }
    } else {
        let bar = RECT {
            left: l,
            top: s(196),
            right: r,
            bottom: s(200),
        };
        round_rect(dc, bar, s(4), Some(t.line), None);
        let fr = RECT {
            right: l + ((r - l) as f32 * p) as i32,
            ..bar
        };
        if fr.right > fr.left {
            round_rect(
                dc,
                RECT {
                    right: fr.right + 1,
                    bottom: fr.bottom + 1,
                    ..fr
                },
                s(4),
                Some(state_c),
                None,
            );
            if !paused {
                let fw = fr.right - fr.left;
                let hl = (s(120)).min(fw);
                let period = 60u32; // frames per sweep (~2 s)
                let x = fr.left - hl
                    + ((fw + hl) as f32 * (st.frame % period) as f32 / period as f32) as i32;
                let glow = mix(state_c, rgb(0xFFFFFF), if t.dark { 0.45 } else { 0.6 });
                let mid = x + hl / 2;
                hgrad(
                    dc,
                    RECT {
                        left: x.max(fr.left),
                        top: fr.top,
                        right: mid.clamp(fr.left, fr.right),
                        bottom: fr.bottom,
                    },
                    state_c,
                    glow,
                );
                hgrad(
                    dc,
                    RECT {
                        left: mid.clamp(fr.left, fr.right),
                        top: fr.top,
                        right: (x + hl).min(fr.right),
                        bottom: fr.bottom,
                    },
                    glow,
                    state_c,
                );
            }
        }
    }

    // Details.
    let tb = st.ctl.total_bytes.load(Ordering::Relaxed);
    let ti = st.ctl.total_items.load(Ordering::Relaxed);
    let left_items = ti.saturating_sub(st.ctl.items_done());
    let left_bytes = tb.saturating_sub(st.ctl.bytes.load(Ordering::Relaxed));
    let eta = if paused {
        "Paused".to_string()
    } else {
        st.eta.map_or("Calculating...".into(), fmt_eta)
    };
    let fails = st.ctl.failed.load(Ordering::Relaxed);
    let rows = [
        ("Name:", st.ctl.current()),
        ("Time remaining:", eta),
        (
            "Items remaining:",
            format!(
                "{} ({})",
                fmt_count(left_items),
                fmt_bytes(left_bytes as f64)
            ),
        ),
        (
            "Problems:",
            if fails == 0 {
                "None".into()
            } else {
                format!("{} item(s) could not be processed", fmt_count(fails))
            },
        ),
    ];
    for (i, (k, v)) in rows.iter().enumerate() {
        let top = 212 + i as i32 * 17;
        let kr = RECT {
            left: l,
            top: s(top),
            right: l + s(110),
            bottom: s(top + 17),
        };
        text(dc, st.fonts[1], t.sub, k, kr, DT_LEFT | DT_VCENTER);
        let vr = RECT {
            left: l + s(112),
            top: s(top),
            right: r,
            bottom: s(top + 17),
        };
        let c = if i == 3 && fails > 0 { ERROR } else { t.text };
        text(
            dc,
            st.fonts[1],
            c,
            v,
            vr,
            DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS,
        );
    }
}

unsafe fn conflict_panel(dc: HDC, st: &State, q: &QInfo, cw: i32) {
    let t = &st.theme;
    let s = |v| st.s(v);
    let (l, r) = (s(PAD), cw - s(PAD));
    text(
        dc,
        st.fonts[2],
        t.text,
        &q.head,
        RECT {
            left: l,
            top: s(98),
            right: r,
            bottom: s(118),
        },
        DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS,
    );
    let rows = [
        (
            Btn::Replace,
            "\u{E72A}",
            "Replace the file in the destination",
            q.src.as_str(),
        ),
        (Btn::Skip, "\u{E711}", "Skip this file", q.dst.as_str()),
        (Btn::Both, "\u{E8C8}", "Keep both files", q.both.as_str()),
    ];
    for (b, g, title, sub) in rows {
        let rr = st.opt_rect(b, cw);
        round_rect(
            dc,
            rr,
            s(6),
            Some(if st.hot == Some(b) {
                t.hover
            } else {
                mix(t.line, t.bg, 0.6)
            }),
            None,
        );
        text(
            dc,
            st.fonts[3],
            t.accent,
            g,
            RECT {
                left: rr.left + s(8),
                right: rr.left + s(36),
                ..rr
            },
            0x1 | DT_VCENTER,
        );
        let x = rr.left + s(42);
        text(
            dc,
            st.fonts[2],
            t.text,
            title,
            RECT {
                left: x,
                top: rr.top + s(2),
                right: rr.right - s(8),
                bottom: rr.top + s(19),
            },
            DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS,
        );
        text(
            dc,
            st.fonts[1],
            t.sub,
            sub,
            RECT {
                left: x,
                top: rr.top + s(19),
                right: rr.right - s(8),
                bottom: rr.bottom - s(2),
            },
            DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS,
        );
    }
    let cr = st.opt_rect(Btn::All, cw);
    let g = if st.all { "\u{E73A}" } else { "\u{E739}" };
    text(
        dc,
        st.fonts[3],
        if st.all { t.accent } else { t.sub },
        g,
        RECT {
            right: cr.left + s(22),
            ..cr
        },
        DT_LEFT | DT_VCENTER,
    );
    let c = if st.hot == Some(Btn::All) {
        t.text
    } else {
        t.sub
    };
    text(
        dc,
        st.fonts[1],
        c,
        "Do this for all remaining conflicts",
        RECT {
            left: cr.left + s(26),
            ..cr
        },
        DT_LEFT | DT_VCENTER,
    );
}

unsafe fn state<'a>(h: HWND) -> Option<&'a mut State> {
    (GetWindowLongPtrW(h, GWLP_USERDATA) as *mut State).as_mut()
}

fn hit(st: &State, h: HWND, lp: LPARAM) -> Option<Btn> {
    let (x, y) = (
        (lp & 0xFFFF) as i16 as i32,
        ((lp >> 16) & 0xFFFF) as i16 as i32,
    );
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(h, &mut rc) };
    let opts: &[Btn] = if st.q.is_some() {
        &[Btn::Replace, Btn::Skip, Btn::Both, Btn::All]
    } else {
        &[]
    };
    [Btn::Pause, Btn::Cancel]
        .into_iter()
        .chain(opts.iter().copied())
        .find(|&b| {
            let r = st.btn_rect(b, rc.right);
            x >= r.left && x < r.right && y >= r.top && y < r.bottom
        })
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_NCCREATE {
        let cs = &*(lp as *const CREATESTRUCTW);
        SetWindowLongPtrW(h, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(h, m, wp, lp);
    }
    let Some(st) = state(h) else {
        return DefWindowProcW(h, m, wp, lp);
    };
    match m {
        WM_TIMER if wp == TIMER => {
            st.frame = st.frame.wrapping_add(1);
            if !st.ctl.is_paused() {
                st.anim = st.anim.wrapping_add(1);
            }
            if st.frame % SAMPLE_EVERY == 0 {
                st.sample();
                let pct = (st.progress() * 100.0) as i32;
                if pct != st.last_pct {
                    st.last_pct = pct;
                    let t = wide(&format!("{pct}% complete"));
                    SetWindowTextW(h, t.as_ptr());
                }
            }
            match (st.ctl.question(), &st.q) {
                (Some(q), Some(c)) if c.key == q.dst => {}
                (Some(q), _) => {
                    st.q = Some(qinfo(&q));
                    st.all = false;
                }
                (None, Some(_)) => st.q = None,
                _ => {}
            }
            if st.ctl.finished.load(Ordering::Relaxed) {
                DestroyWindow(h);
                return 0;
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(h, &mut rc);
            let mem = CreateCompatibleDC(dc);
            let (cw, ch) = (rc.right.max(1), rc.bottom.max(1));
            if st.theme.aero && !mem.is_null() {
                // Glass: paint over black and over white, alpha from the difference.
                let mut bi: windows_sys::Win32::Graphics::Gdi::BITMAPINFO = zeroed();
                bi.bmiHeader.biSize = size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = cw;
                bi.bmiHeader.biHeight = -ch;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                let (mut b0, mut b1) = (null_mut(), null_mut());
                let d0 = windows_sys::Win32::Graphics::Gdi::CreateDIBSection(dc, &bi, 0, &mut b0, null_mut(), 0);
                let d1 = windows_sys::Win32::Graphics::Gdi::CreateDIBSection(dc, &bi, 0, &mut b1, null_mut(), 0);
                if !b0.is_null() && !b1.is_null() {
                    let ob = SelectObject(mem, d0);
                    PASS.with(|p| p.set(1));
                    paint(st, mem, cw, ch);
                    SelectObject(mem, d1);
                    PASS.with(|p| p.set(2));
                    paint(st, mem, cw, ch);
                    PASS.with(|p| p.set(0));
                    SelectObject(mem, d0);
                    windows_sys::Win32::Graphics::Gdi::GdiFlush();
                    let n = (cw * ch) as usize;
                    common::look::extract_alpha(std::slice::from_raw_parts_mut(b0 as *mut u32, n), std::slice::from_raw_parts(b1 as *const u32, n));
                    let shaded = common::backdrop::active(h);
                    if !(shaded && common::backdrop::present_content(h, b0 as *const u32, cw as u32, ch as u32)) {
                        if shaded {
                            common::look::glass(h, true, st.theme.dark); // backdrop failed
                        }
                        BitBlt(dc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
                    }
                    SelectObject(mem, ob);
                }
                DeleteObject(d0);
                DeleteObject(d1);
            } else {
                let bmp = CreateCompatibleBitmap(dc, rc.right, rc.bottom);
                if !mem.is_null() && !bmp.is_null() {
                    let ob = SelectObject(mem, bmp);
                    paint(st, mem, rc.right, rc.bottom);
                    BitBlt(dc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
                    SelectObject(mem, ob);
                }
                DeleteObject(bmp);
            }
            DeleteDC(mem);
            EndPaint(h, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            if !st.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                st.tracking = TrackMouseEvent(&mut t) != 0;
            }
            st.hot = hit(st, h, lp);
            0
        }
        WM_MOUSELEAVE => {
            st.tracking = false;
            st.hot = None;
            0
        }
        WM_LBUTTONUP => {
            match hit(st, h, lp) {
                Some(Btn::Pause) => st.ctl.set_paused(!st.ctl.is_paused()),
                Some(Btn::Cancel) => st.ctl.cancel(),
                Some(Btn::All) => st.all = !st.all,
                Some(b) => {
                    let c = match b { Btn::Replace => Choice::Replace, Btn::Skip => Choice::Skip, _ => Choice::KeepBoth };
                    st.ctl.answer(c, st.all);
                    st.q = None;
                }
                None => {}
            }
            0
        }
        // Closing the window cancels the job, like Explorer.
        WM_CLOSE => {
            st.ctl.cancel();
            0
        }
        WM_DPICHANGED => {
            st.dpi = ((wp >> 16) & 0xFFFF) as u32;
            free_fonts(&st.fonts);
            st.fonts = fonts(st.dpi);
            let r = &*(lp as *const RECT);
            if st.ptheme != 0 {
                CloseThemeData(st.ptheme);
            }
            let cls = wide("PROGRESS");
            st.ptheme = OpenThemeDataForDpi(h, cls.as_ptr(), st.dpi);
            SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE if common::look::is_change(lp) => {
            st.theme = theme();
            common::look::title_bar(h, st.theme.dark);
            apply_glass(h, &st.theme);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_THEMECHANGED => {
            if st.ptheme != 0 {
                CloseThemeData(st.ptheme);
            }
            let cls = wide("PROGRESS");
            st.ptheme = OpenThemeDataForDpi(h, cls.as_ptr(), st.dpi);
            st.theme = theme();
            0
        }
        // Glass stays glass when another window is in front (DWM drops an inactive backdrop).
        0x0086 /* WM_NCACTIVATE */ if st.theme.aero => DefWindowProcW(h, m, 1, lp),
        common::backdrop::WM_BACKDROP_DUMP => {
            common::backdrop::dump(h);
            0
        }
        common::backdrop::WM_BACKDROP_LOST => {
            common::backdrop::stop(h);
            common::look::glass(h, st.theme.aero, st.theme.dark);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_DESTROY => {
            common::backdrop::stop(h);
            if st.ptheme != 0 {
                CloseThemeData(st.ptheme);
            }
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            free_fonts(&st.fonts);
            drop(Box::from_raw(st as *mut State));
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

static REGISTER: Once = Once::new();
const CLASS: &str = "TaskbarFileOpsProgress";

/// Show the window on a new thread. It closes itself when `ctl.finished` is set.
pub fn spawn(title: String, sub: String, ctl: Arc<Ctl>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = wide(CLASS);
        REGISTER.call_once(|| {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: windows_sys::Win32::UI::WindowsAndMessaging::LoadIconW(hinst, 1 as _),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);
        });
        let dpi = GetDpiForSystem().max(96);
        let st = Box::new(State {
            ctl,
            title: title.encode_utf16().collect(),
            sub: sub.encode_utf16().collect(),
            theme: theme(),
            dpi,
            fonts: fonts(dpi),
            samples: Vec::new(),
            last_bytes: 0,
            last_t: Instant::now(),
            start: Instant::now(),
            speed: 0.0,
            eta: None,
            frame: 0,
            anim: 0,
            hot: None,
            tracking: false,
            last_pct: -1,
            ptheme: 0,
            q: None,
            all: false,
        });
        let dark = st.theme.dark;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: W * dpi as i32 / 96,
            bottom: H * dpi as i32 / 96,
        };
        AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut wa: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as _, 0);
        let (x, y) = (
            wa.left + (wa.right - wa.left - ww) / 2,
            wa.top + (wa.bottom - wa.top - wh) / 2,
        );
        let t = wide("0% complete");
        let raw = Box::into_raw(st);
        let h = CreateWindowExW(
            0,
            cls.as_ptr(),
            t.as_ptr(),
            style,
            x,
            y,
            ww,
            wh,
            null_mut(),
            null_mut(),
            hinst,
            raw as _,
        );
        if h.is_null() {
            let st = Box::from_raw(raw);
            free_fonts(&st.fonts);
            return;
        }
        // Window may have been created on another monitor DPI: re-read.
        let wdpi = GetDpiForWindow(h);
        if wdpi != 0 && wdpi != dpi {
            if let Some(st) = state(h) {
                st.dpi = wdpi;
                free_fonts(&st.fonts);
                st.fonts = fonts(wdpi);
            }
        }
        if let Some(st) = state(h) {
            let cls = wide("PROGRESS");
            st.ptheme = OpenThemeDataForDpi(h, cls.as_ptr(), st.dpi);
        }
        let on: i32 = i32::from(dark);
        DwmSetWindowAttribute(
            h,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &on as *const i32 as _,
            4,
        );
        let round: i32 = 2; // DWMWCP_ROUND
        DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &round as *const i32 as _,
            4,
        );
        if let Some(st) = state(h) {
            apply_glass(h, &st.theme);
        }
        ShowWindow(h, SW_SHOWNORMAL);
        SetTimer(h, TIMER, FRAME_MS, None);
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    })
}
