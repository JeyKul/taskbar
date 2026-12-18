//! System icons explorer normally draws itself: network state and the glyphs
//! for network and volume. Glyphs are vector-drawn with GDI so they scale with DPI.

use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, LineTo, MoveToEx, Polygon, SelectObject, HDC,
    PS_SOLID,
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
    PostMessageW(
        ctx as HWND,
        WM_NETCHANGED,
        hint.ConnectivityLevel as usize,
        0,
    );
}

/// Event-driven connectivity (no polling). The initial state arrives as a first callback.
pub fn watch_network(h: HWND) {
    let mut handle: HANDLE = null_mut();
    let r = unsafe {
        NotifyNetworkConnectivityHintChange(Some(net_cb), h as *const c_void, 1, &mut handle)
    };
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
/// Speaker glyph from the icon font (same family and size as the network glyph):
/// waves by level, or the muted speaker.
pub fn draw_speaker(dc: HDC, r: &RECT, s: i32, level: f32, muted: bool, color: u32) {
    let ch = if muted {
        0xE74F
    } else if level <= 0.0 {
        0xE992
    } else if level < 0.34 {
        0xE993
    } else if level < 0.67 {
        0xE994
    } else {
        0xE995
    };
    glyph(dc, r, s, ch, color);
}

/// How we are connected: no adapter, cable, or Wi-Fi with signal quality 0..=100.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Link {
    #[default]
    None,
    Wired,
    Wifi(u32),
}

/// The adapter carrying the default route (an "up" adapter with a gateway), else any
/// up adapter. Cheap (no polling thread); called on connectivity changes and once a
/// minute for the Wi-Fi signal.
pub fn link() -> Link {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf = vec![0u64; size as usize / 8 + 1];
        // GAA_FLAG_SKIP_ANYCAST | SKIP_MULTICAST | SKIP_DNS_SERVER | INCLUDE_GATEWAYS
        let r = unsafe {
            GetAdaptersAddresses(
                0,
                0x2 | 0x4 | 0x8 | 0x80,
                null_mut(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if r == 0 {
            break;
        }
        if r != 111 {
            return Link::None; // not ERROR_BUFFER_OVERFLOW
        }
    }
    let mut best: Option<(bool, u32)> = None; // (has gateway, if type)
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        // OperStatus 1 = up; skip loopback (24) and tunnels (131)
        if a.OperStatus == 1 && a.IfType != 24 && a.IfType != 131 {
            let gw = !a.FirstGatewayAddress.is_null();
            if best.is_none_or(|(g, _)| gw && !g) {
                best = Some((gw, a.IfType));
            }
        }
        p = a.Next;
    }
    match best {
        Some((_, 71)) => Link::Wifi(wifi_signal().unwrap_or(100)),
        Some(_) => Link::Wired,
        None => Link::None,
    }
}

/// Signal quality (0..=100) of the connected Wi-Fi interface.
fn wifi_signal() -> Option<u32> {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    unsafe {
        let (mut ver, mut h) = (0u32, null_mut());
        if WlanOpenHandle(2, null_mut(), &mut ver, &mut h) != 0 {
            return None;
        }
        let mut out = None;
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(h, null_mut(), &mut list) == 0 && !list.is_null() {
            let n = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            for it in items {
                if it.isState != wlan_interface_state_connected {
                    continue;
                }
                let (mut sz, mut data) = (0u32, null_mut());
                if WlanQueryInterface(
                    h,
                    &it.InterfaceGuid,
                    wlan_intf_opcode_current_connection,
                    null_mut(),
                    &mut sz,
                    &mut data,
                    null_mut(),
                ) == 0
                    && !data.is_null()
                {
                    let c = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                    out = Some(c.wlanAssociationAttributes.wlanSignalQuality);
                    WlanFreeMemory(data);
                    break;
                }
            }
            WlanFreeMemory(list as _);
        }
        WlanCloseHandle(h, null_mut());
        out
    }
}

pub fn link_text(link: Link) -> String {
    match link {
        Link::None => String::new(),
        Link::Wired => "Ethernet".into(),
        Link::Wifi(q) => format!("Wi-Fi, signal {q}%"),
    }
}

thread_local! {
    static ICON_FONT: std::cell::Cell<(i32, windows_sys::Win32::Graphics::Gdi::HFONT)> = const { std::cell::Cell::new((0, null_mut())) };
}

/// Windows 11 icon font (Segoe Fluent Icons; Segoe MDL2 Assets on Windows 10).
fn icon_font(px: i32) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    use windows_sys::Win32::Graphics::Gdi::*;
    ICON_FONT.with(|c| {
        let (s, f) = c.get();
        if s == px && !f.is_null() {
            return f;
        }
        if !f.is_null() {
            unsafe { DeleteObject(f) };
        }
        let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
        lf.lfHeight = -px;
        lf.lfQuality = CLEARTYPE_QUALITY as u8;
        lf.lfCharSet = DEFAULT_CHARSET as u8;
        let name = if crate::sys::has_font("Segoe Fluent Icons") {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        };
        for (i, ch) in name.encode_utf16().enumerate() {
            lf.lfFaceName[i] = ch;
        }
        let f = unsafe { CreateFontIndirectW(&lf) };
        c.set((px, f));
        f
    })
}

pub fn has_font(name: &str) -> bool {
    common::shell::font_exists(name)
}

fn glyph(dc: HDC, r: &RECT, px: i32, ch: u16, color: u32) {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        let old = SelectObject(dc, icon_font(px));
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        let mut rr = *r;
        DrawTextW(
            dc,
            &ch,
            1,
            &mut rr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, old);
    }
}

/// Modern network glyph: Wi-Fi arcs by signal (the unlit arcs dim, as on Windows 11)
/// or an Ethernet plug; yellow mark = no internet, red cross = not connected.
pub fn draw_link(dc: HDC, r: &RECT, s: i32, link: Link, level: i32, color: u32, dim: u32) {
    let px = s;
    let online = level == NET_INTERNET || level == NET_CONSTRAINED;
    match link {
        Link::Wifi(q) => {
            glyph(dc, r, px, 0xE701, dim);
            let ch = match q {
                75.. => 0xE701,
                50..=74 => 0xE874,
                25..=49 => 0xE873,
                _ => 0xE872,
            };
            glyph(dc, r, px, ch, if online { color } else { dim });
        }
        Link::Wired => glyph(dc, r, px, 0xE839, if online { color } else { dim }),
        Link::None => glyph(dc, r, px, 0xE701, dim),
    }
    let x0 = r.left + (r.right - r.left - s) / 2;
    let base = r.top + (r.bottom - r.top + s) / 2;
    let mark = POINT {
        x: x0 + s * 7 / 8,
        y: base - s / 8,
    };
    if level == NET_LOCAL || level == NET_CONSTRAINED {
        with_pen_brush(dc, 0x0000_C8F0, 1, || unsafe {
            let tri = [
                POINT {
                    x: mark.x,
                    y: mark.y - s / 4,
                },
                POINT {
                    x: mark.x + s / 4,
                    y: mark.y + s / 6,
                },
                POINT {
                    x: mark.x - s / 4,
                    y: mark.y + s / 6,
                },
            ];
            Polygon(dc, tri.as_ptr(), 3);
        });
    } else if !online || link == Link::None {
        cross(dc, mark.x, mark.y, s / 6, 0x0000_33E0, (s / 8).max(2));
    }
}

/// Bluetooth glyph from the icon font.
/// Connected: a small triangle on each side pointing outwards, like a Samsung phone.
pub fn draw_bt(dc: HDC, r: &RECT, s: i32, color: u32, connected: bool) {
    glyph(dc, r, s, 0xE702, color);
    if connected {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::*;
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let (off, h) = (s * 7 / 20, (s / 7).max(2)); // gap from centre, half height
        unsafe {
            let b = CreateSolidBrush(color);
            let ob = SelectObject(dc, b);
            let op = SelectObject(dc, GetStockObject(NULL_PEN));
            for dir in [-1, 1] {
                let base = cx + dir * off;
                let tip = base + dir * h;
                let pts = [
                    POINT { x: base, y: cy - h },
                    POINT { x: tip, y: cy },
                    POINT { x: base, y: cy + h },
                ];
                Polygon(dc, pts.as_ptr(), 3);
            }
            SelectObject(dc, op);
            SelectObject(dc, ob);
            DeleteObject(b);
        }
    }
}

/// Copy of `src` resampled to `px` x `px` with proper filtering (area average when
/// shrinking, bilinear when growing): DrawIconEx's own stretching looks jagged.
/// None if `src` already has that size or can't be read (monochrome icons).
pub fn fit_icon(
    src: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    px: i32,
) -> Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON> {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, GetIconInfo, ICONINFO};
    if src.is_null() || px <= 0 || px > 256 {
        return None;
    }
    unsafe {
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(src, &mut ii) == 0 {
            return None;
        }
        let free = |ii: &ICONINFO| {
            DeleteObject(ii.hbmColor);
            DeleteObject(ii.hbmMask);
        };
        let mut bm: BITMAP = std::mem::zeroed();
        if ii.hbmColor.is_null()
            || GetObjectW(
                ii.hbmColor,
                size_of::<BITMAP>() as i32,
                &mut bm as *mut BITMAP as _,
            ) == 0
        {
            free(&ii);
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        if (w == px && h == px) || w <= 0 || h <= 0 || w > 512 || h > 512 {
            free(&ii);
            return None;
        }
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let dc = GetDC(null_mut());
        let mut c = vec![0u32; (w * h) as usize];
        let mut m = vec![0u32; (w * h) as usize];
        let ok = GetDIBits(
            dc,
            ii.hbmColor,
            0,
            h as u32,
            c.as_mut_ptr() as _,
            &mut bi,
            DIB_RGB_COLORS,
        ) == h
            && GetDIBits(
                dc,
                ii.hbmMask,
                0,
                h as u32,
                m.as_mut_ptr() as _,
                &mut bi,
                DIB_RGB_COLORS,
            ) == h;
        ReleaseDC(null_mut(), dc);
        free(&ii);
        if !ok {
            return None;
        }
        // Straight alpha -> premultiplied floats. No alpha channel: take it from the mask.
        let has_a = c.iter().any(|p| p >> 24 != 0);
        let src_px: Vec<[f32; 4]> = c
            .iter()
            .zip(&m)
            .map(|(&p, &k)| {
                let a = if has_a {
                    (p >> 24) as f32
                } else if k & 0xFFFFFF == 0 {
                    255.0
                } else {
                    0.0
                } / 255.0;
                [
                    ((p >> 16) & 0xFF) as f32 * a,
                    ((p >> 8) & 0xFF) as f32 * a,
                    (p & 0xFF) as f32 * a,
                    a,
                ]
            })
            .collect();
        let at = |x: i32, y: i32| src_px[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
        let (sx, sy) = (w as f32 / px as f32, h as f32 / px as f32);
        let mut out = vec![0u32; (px * px) as usize];
        for y in 0..px {
            for x in 0..px {
                let mut acc = [0f32; 4];
                if sx > 1.0 || sy > 1.0 {
                    // Area average over the source footprint.
                    let (x0, x1, y0, y1) = (
                        x as f32 * sx,
                        (x + 1) as f32 * sx,
                        y as f32 * sy,
                        (y + 1) as f32 * sy,
                    );
                    let mut wsum = 0.0;
                    for iy in y0.floor() as i32..(y1.ceil() as i32).min(h) {
                        let wy = (y1.min(iy as f32 + 1.0) - y0.max(iy as f32)).max(0.0);
                        for ix in x0.floor() as i32..(x1.ceil() as i32).min(w) {
                            let wx = (x1.min(ix as f32 + 1.0) - x0.max(ix as f32)).max(0.0);
                            let p = at(ix, iy);
                            for k in 0..4 {
                                acc[k] += p[k] * wx * wy;
                            }
                            wsum += wx * wy;
                        }
                    }
                    if wsum > 0.0 {
                        acc.iter_mut().for_each(|v| *v /= wsum);
                    }
                } else {
                    // Bilinear.
                    let (fx, fy) = ((x as f32 + 0.5) * sx - 0.5, (y as f32 + 0.5) * sy - 0.5);
                    let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
                    let (tx, ty) = (fx - ix as f32, fy - iy as f32);
                    let (p00, p10, p01, p11) = (
                        at(ix, iy),
                        at(ix + 1, iy),
                        at(ix, iy + 1),
                        at(ix + 1, iy + 1),
                    );
                    for k in 0..4 {
                        acc[k] = (p00[k] * (1.0 - tx) + p10[k] * tx) * (1.0 - ty)
                            + (p01[k] * (1.0 - tx) + p11[k] * tx) * ty;
                    }
                }
                let a = acc[3];
                let un = |v: f32| {
                    if a > 0.0 {
                        (v / a).round().clamp(0.0, 255.0) as u32
                    } else {
                        0
                    }
                };
                out[(y * px + x) as usize] = ((a * 255.0).round().clamp(0.0, 255.0) as u32) << 24
                    | un(acc[0]) << 16
                    | un(acc[1]) << 8
                    | un(acc[2]);
            }
        }
        bi.bmiHeader.biWidth = px;
        bi.bmiHeader.biHeight = -px;
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if color.is_null() || bits.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(out.as_ptr(), bits as *mut u32, out.len());
        let zero = vec![0u8; ((px as usize + 15) / 16 * 2) * px as usize];
        let mask = CreateBitmap(px, px, 1, 1, zero.as_ptr() as _);
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color);
        DeleteObject(mask);
        (!icon.is_null()).then_some(icon)
    }
}
