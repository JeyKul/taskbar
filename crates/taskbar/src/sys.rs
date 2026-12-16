//! System icons explorer normally draws itself: network state and the glyphs
//! for network and volume. Glyphs are vector-drawn with GDI so they scale with DPI.

use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, LineTo, MoveToEx, Polygon, SelectObject, HDC, PS_SOLID,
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
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf = vec![0u64; size as usize / 8 + 1];
        // GAA_FLAG_SKIP_ANYCAST | SKIP_MULTICAST | SKIP_DNS_SERVER | INCLUDE_GATEWAYS
        let r = unsafe { GetAdaptersAddresses(0, 0x2 | 0x4 | 0x8 | 0x80, null_mut(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size) };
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
                if WlanQueryInterface(h, &it.InterfaceGuid, wlan_intf_opcode_current_connection, null_mut(), &mut sz, &mut data, null_mut()) == 0 && !data.is_null() {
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
        let name = if crate::sys::has_font("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
        for (i, ch) in name.encode_utf16().enumerate() {
            lf.lfFaceName[i] = ch;
        }
        let f = unsafe { CreateFontIndirectW(&lf) };
        c.set((px, f));
        f
    })
}

pub fn has_font(name: &str) -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe extern "system" fn found(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, lp: windows_sys::Win32::Foundation::LPARAM) -> i32 {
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
        let dc = GetDC(null_mut());
        EnumFontFamiliesExW(dc, &lf, Some(found), &mut ok as *mut bool as isize, 0);
        ReleaseDC(null_mut(), dc);
    }
    ok
}

fn glyph(dc: HDC, r: &RECT, px: i32, ch: u16, color: u32) {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        let old = SelectObject(dc, icon_font(px));
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        let mut rr = *r;
        DrawTextW(dc, &ch, 1, &mut rr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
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
    let mark = POINT { x: x0 + s * 7 / 8, y: base - s / 8 };
    if level == NET_LOCAL || level == NET_CONSTRAINED {
        with_pen_brush(dc, 0x0000_C8F0, 1, || unsafe {
            let tri = [POINT { x: mark.x, y: mark.y - s / 4 }, POINT { x: mark.x + s / 4, y: mark.y + s / 6 }, POINT { x: mark.x - s / 4, y: mark.y + s / 6 }];
            Polygon(dc, tri.as_ptr(), 3);
        });
    } else if !online || link == Link::None {
        cross(dc, mark.x, mark.y, s / 6, 0x0000_33E0, (s / 8).max(2));
    }
}

/// Bluetooth glyph from the icon font.
pub fn draw_bt(dc: HDC, r: &RECT, s: i32, color: u32) {
    glyph(dc, r, s, 0xE702, color);
}

/// A Bluetooth radio is present and on (Windows hides off radios from this API).
pub fn bt_radio() -> bool {
    use windows_sys::Win32::Devices::Bluetooth::{BluetoothFindFirstRadio, BluetoothFindRadioClose, BLUETOOTH_FIND_RADIO_PARAMS};
    let p = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
    let mut radio: HANDLE = null_mut();
    let f = unsafe { BluetoothFindFirstRadio(&p, &mut radio) };
    if f.is_null() {
        return false;
    }
    unsafe {
        windows_sys::Win32::Foundation::CloseHandle(radio);
        BluetoothFindRadioClose(f);
    }
    true
}

#[derive(Clone)]
pub struct BtDev {
    pub name: String,
    pub addr: u64,
    pub connected: bool,
    pub paired: bool,
}

/// Paired devices, plus (with `inquiry`) devices in pairing mode nearby. The inquiry
/// blocks ~5 s: call it off the UI thread.
pub fn bt_devices(inquiry: bool) -> Vec<BtDev> {
    use windows_sys::Win32::Devices::Bluetooth::*;
    let mut out: Vec<BtDev> = Vec::new();
    unsafe {
        let mut q: BLUETOOTH_DEVICE_SEARCH_PARAMS = std::mem::zeroed();
        q.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32;
        q.fReturnAuthenticated = 1;
        q.fReturnRemembered = 1;
        q.fReturnConnected = 1;
        if inquiry {
            q.fReturnUnknown = 1;
            q.fIssueInquiry = 1;
            q.cTimeoutMultiplier = 4; // 4 x 1.28 s
        }
        let mut d: BLUETOOTH_DEVICE_INFO = std::mem::zeroed();
        d.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        let f = BluetoothFindFirstDevice(&q, &mut d);
        if f.is_null() {
            return out;
        }
        loop {
            let n = d.szName.iter().position(|&c| c == 0).unwrap_or(d.szName.len());
            let name = String::from_utf16_lossy(&d.szName[..n]);
            let addr = d.Address.Anonymous.ullLong;
            if !name.is_empty() && !out.iter().any(|o| o.addr == addr) {
                out.push(BtDev { name, addr, connected: d.fConnected != 0, paired: d.fAuthenticated != 0 || d.fRemembered != 0 });
            }
            if BluetoothFindNextDevice(f, &mut d) == 0 {
                break;
            }
        }
        BluetoothFindDeviceClose(f);
    }
    out.sort_by_key(|d| (!d.connected, !d.paired, d.name.to_lowercase()));
    out
}

/// Pair with a found device: Windows shows its own PIN/confirm UI. Blocks; own thread.
pub fn bt_pair(addr: u64) {
    use windows_sys::Win32::Devices::Bluetooth::*;
    std::thread::spawn(move || unsafe {
        let mut d: BLUETOOTH_DEVICE_INFO = std::mem::zeroed();
        d.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        d.Address.Anonymous.ullLong = addr;
        let r = BluetoothAuthenticateDeviceEx(null_mut(), null_mut(), &mut d, null_mut(), MITMProtectionNotRequiredGeneralBonding);
        common::slog!("bt pair: {r}");
    });
}