//! System icons explorer normally draws itself: network state and the glyphs
//! for network and volume. Glyphs are vector-drawn with GDI so they scale with DPI.

use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    Arc, CreatePen, CreateSolidBrush, DeleteObject, LineTo, MoveToEx, Polygon, Rectangle, SelectObject, HDC, PS_SOLID,
};
use windows_sys::Win32::NetworkManagement::IpHelper::NotifyNetworkConnectivityHintChange;
use windows_sys::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_USER};

/// wParam = NL_NETWORK_CONNECTIVITY_LEVEL_HINT
pub const WM_NETCHANGED: u32 = WM_USER + 3;

/// NL_NETWORK_CONNECTIVITY_LEVEL_HINT values.
pub const NET_NONE: i32 = 1;
pub const NET_LOCAL: i32 = 2;
pub const NET_INTERNET: i32 = 3;
pub const NET_CONSTRAINED: i32 = 4;

unsafe extern "system" fn net_cb(ctx: *const c_void, hint: NL_NETWORK_CONNECTIVITY_HINT) {
    PostMessageW(ctx as HWND, WM_NETCHANGED, hint.ConnectivityLevel as usize, 0);
}

/// Event-driven connectivity (no polling). The initial state arrives as a first callback.
pub fn watch_network(h: HWND) {
    let mut handle: HANDLE = null_mut();
    let r = unsafe { NotifyNetworkConnectivityHintChange(Some(net_cb), h as *const c_void, 1, &mut handle) };
    if r != 0 {
        common::slog!("NotifyNetworkConnectivityHintChange: {r}");
    }
}

pub fn net_text(level: i32) -> &'static str {
    match level {
        NET_INTERNET => "Internet access",
        NET_CONSTRAINED => "Internet access (limited)",
        NET_LOCAL => "No internet, local network only",
        NET_NONE => "Not connected",
        _ => "Network status unknown",
    }
}

fn with_pen_brush(dc: HDC, color: u32, width: i32, f: impl FnOnce()) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width.max(1), color);
        let brush = CreateSolidBrush(color);
        let op = SelectObject(dc, pen);
        let ob = SelectObject(dc, brush);
        f();
        SelectObject(dc, op);
        SelectObject(dc, ob);
        DeleteObject(pen);
        DeleteObject(brush);
    }
}

fn cross(dc: HDC, x: i32, y: i32, r: i32, color: u32, w: i32) {
    with_pen_brush(dc, color, w, || unsafe {
        MoveToEx(dc, x - r, y - r, null_mut());
        LineTo(dc, x + r + 1, y + r + 1);
        MoveToEx(dc, x + r, y - r, null_mut());
        LineTo(dc, x - r - 1, y + r + 1);
    });
}

/// Speaker with 0..3 waves; red cross when muted. `s` = glyph size in px.
pub fn draw_speaker(dc: HDC, r: &RECT, s: i32, level: f32, muted: bool, color: u32) {
    let x0 = r.left + (r.right - r.left - s) / 2;
    let y0 = r.top + (r.bottom - r.top - s) / 2;
    let p = |fx: f32, fy: f32| POINT { x: x0 + (fx * s as f32) as i32, y: y0 + (fy * s as f32) as i32 };
    let lw = (s / 12).max(1);
    with_pen_brush(dc, color, 1, || unsafe {
        let a = p(0.08, 0.36);
        let b = p(0.30, 0.64);
        Rectangle(dc, a.x, a.y, b.x, b.y);
        let cone = [p(0.30, 0.36), p(0.52, 0.12), p(0.52, 0.88), p(0.30, 0.64)];
        Polygon(dc, cone.as_ptr(), 4);
    });
    let c = p(0.52, 0.5);
    if muted {
        cross(dc, p(0.80, 0.5).x, c.y, s / 7, 0x0000_33E0, lw); // red (BGR)
        return;
    }
    let waves = if level <= 0.0 { 0 } else if level < 0.34 { 1 } else if level < 0.67 { 2 } else { 3 };
    with_pen_brush(dc, color, lw, || unsafe {
        for k in 1..=waves {
            let rad = (s as f32 * (0.10 + 0.14 * k as f32)) as i32;
            // counter-clockwise from -45° to +45°: right-facing arc
            Arc(dc, c.x - rad, c.y - rad, c.x + rad, c.y + rad, c.x + rad, c.y + rad, c.x + rad, c.y - rad);
        }
    });
}

/// Four signal bars. Internet: solid. Local only: dim + yellow mark. None: dim + red cross.
pub fn draw_network(dc: HDC, r: &RECT, s: i32, level: i32, color: u32, dim: u32) {
    let x0 = r.left + (r.right - r.left - s) / 2;
    let base = r.top + (r.bottom - r.top + s) / 2;
    let bw = (s / 6).max(1);
    let gap = (s / 12).max(1);
    let online = level == NET_INTERNET || level == NET_CONSTRAINED;
    with_pen_brush(dc, if online { color } else { dim }, 1, || unsafe {
        for i in 0..4 {
            let hgt = s * (i + 1) / 4;
            let l = x0 + i * (bw + gap);
            Rectangle(dc, l, base - hgt, l + bw, base);
        }
    });
    let mark = POINT { x: x0 + s * 3 / 4, y: base - s / 4 };
    if level == NET_LOCAL || level == NET_CONSTRAINED {
        with_pen_brush(dc, 0x0000_C8F0, 1, || unsafe {
            let tri = [POINT { x: mark.x, y: mark.y - s / 5 }, POINT { x: mark.x + s / 5, y: mark.y + s / 6 }, POINT { x: mark.x - s / 5, y: mark.y + s / 6 }];
            Polygon(dc, tri.as_ptr(), 3);
        });
    } else if !online {
        cross(dc, mark.x, mark.y, s / 7, 0x0000_33E0, (s / 10).max(1));
    }
}
