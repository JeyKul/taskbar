//! What the tray flyouts show: audio devices + mixer, network connections, clock + calendar.

use crate::flyout::{Act, Panel, Row};
use crate::volume;
use common::{shell, wide};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows::core::{Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::HFONT;

fn open(target: &str) {
    shell::exec(target, "", Some("open"), None);
}

// ---------------------------------------------------------------- audio

mod policy {
    #![allow(non_snake_case)]
    use super::*;
/// Undocumented but stable since Vista: the only way to change the default device.
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
pub unsafe trait IPolicyConfig: windows::core::IUnknown {
    fn GetMixFormat(&self, a: PCWSTR, b: *mut *mut c_void) -> HRESULT;
    fn GetDeviceFormat(&self, a: PCWSTR, b: i32, c: *mut *mut c_void) -> HRESULT;
    fn ResetDeviceFormat(&self, a: PCWSTR) -> HRESULT;
    fn SetDeviceFormat(&self, a: PCWSTR, b: *mut c_void, c: *mut c_void) -> HRESULT;
    fn GetProcessingPeriod(&self, a: PCWSTR, b: i32, c: *mut i64, d: *mut i64) -> HRESULT;
    fn SetProcessingPeriod(&self, a: PCWSTR, b: *mut i64) -> HRESULT;
    fn GetShareMode(&self, a: PCWSTR, b: *mut c_void) -> HRESULT;
    fn SetShareMode(&self, a: PCWSTR, b: *mut c_void) -> HRESULT;
    fn GetPropertyValue(&self, a: PCWSTR, b: *const c_void, c: *mut c_void) -> HRESULT;
    fn SetPropertyValue(&self, a: PCWSTR, b: *const c_void, c: *const c_void) -> HRESULT;
    fn SetDefaultEndpoint(&self, id: PCWSTR, role: i32) -> HRESULT;
    fn SetEndpointVisibility(&self, id: PCWSTR, visible: i32) -> HRESULT;
}
    pub unsafe fn set_default(pc: &IPolicyConfig, id: PCWSTR, role: i32) -> HRESULT {
        pc.SetDefaultEndpoint(id, role)
    }
}
use policy::IPolicyConfig;
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

struct Dev {
    id: Vec<u16>,
    name: String,
}

struct App {
    name: String,
    vols: Vec<ISimpleAudioVolume>,
}

pub struct Mixer {
    notify: HWND,
    devs: Vec<Dev>,
    def: Vec<u16>,
    apps: Vec<App>,
}

unsafe fn dev_id(d: &IMMDevice) -> Vec<u16> {
    let Ok(p) = d.GetId() else { return Vec::new() };
    let v = p.as_wide().to_vec();
    CoTaskMemFree(Some(p.0 as *const c_void));
    v
}

unsafe fn dev_name(d: &IMMDevice) -> String {
    d.OpenPropertyStore(STGM_READ)
        .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
        .map(|v| v.to_string().split_whitespace().collect::<Vec<_>>().join(" ").replace("( ", "(").replace(" )", ")"))
        .unwrap_or_else(|_| "Audio device".into())
}

fn process_name(pid: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hp.is_null() {
            return format!("Process {pid}");
        }
        let mut b = [0u16; 520];
        let mut n = b.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, 0, b.as_mut_ptr(), &mut n) != 0;
        CloseHandle(hp);
        if !ok {
            return format!("Process {pid}");
        }
        let p = String::from_utf16_lossy(&b[..n as usize]);
        let stem = std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(p);
        let mut c = stem.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }
}

impl Mixer {
    pub fn new(notify: HWND) -> Self {
        let mut m = Mixer { notify, devs: Vec::new(), def: Vec::new(), apps: Vec::new() };
        m.load();
        m
    }

    fn load(&mut self) {
        self.devs.clear();
        self.apps.clear();
        self.def.clear();
        let r = unsafe {
            (|| -> windows::core::Result<()> {
                let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let col = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
                for i in 0..col.GetCount()? {
                    let d = col.Item(i)?;
                    self.devs.push(Dev { id: dev_id(&d), name: dev_name(&d) });
                }
                let d = en.GetDefaultAudioEndpoint(eRender, windows::Win32::Media::Audio::eMultimedia)?;
                self.def = dev_id(&d);
                let sm: IAudioSessionManager2 = d.Activate(CLSCTX_ALL, None)?;
                let se = sm.GetSessionEnumerator()?;
                for i in 0..se.GetCount()? {
                    let Ok(c) = se.GetSession(i) else { continue };
                    if c.GetState().map(|s| s == AudioSessionStateExpired).unwrap_or(true) {
                        continue;
                    }
                    let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
                    let Ok(v) = c.cast::<ISimpleAudioVolume>() else { continue };
                    let name = if c2.IsSystemSoundsSession() == HRESULT(0) {
                        "System sounds".to_string()
                    } else {
                        process_name(c2.GetProcessId().unwrap_or(0))
                    };
                    match self.apps.iter_mut().find(|a| a.name == name) {
                        Some(a) => a.vols.push(v),
                        None => self.apps.push(App { name, vols: vec![v] }),
                    }
                }
                Ok(())
            })()
        };
        if let Err(e) = r {
            common::slog!("mixer: {e}");
        }
        // System sounds last, apps by name.
        self.apps.sort_by_key(|a| (a.name == "System sounds", a.name.to_lowercase()));
    }

    fn set_default(&mut self, id: &[u16]) {
        let mut z = id.to_vec();
        z.push(0);
        unsafe {
            match CoCreateInstance::<_, IPolicyConfig>(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL) {
                Ok(pc) => {
                    for role in 0..3 {
                        let _ = policy::set_default(&pc, PCWSTR(z.as_ptr()), role);
                    }
                }
                Err(e) => common::slog!("policy config: {e}"),
            }
        }
        volume::open(self.notify);
        self.load();
    }
}

fn app_level(a: &App) -> (f32, bool) {
    let v = &a.vols[0];
    unsafe { (v.GetMasterVolume().unwrap_or(0.0), v.GetMute().map(|b| b.as_bool()).unwrap_or(false)) }
}

impl Panel for Mixer {
    fn kind(&self) -> u32 {
        1
    }
    fn width(&self, dpi: u32) -> i32 {
        340 * dpi as i32 / 96
    }
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![Row::Head("Output device".into())];
        for (i, d) in self.devs.iter().enumerate() {
            r.push(Row::Item { id: 1000 + i as u32, text: d.name.clone(), sub: String::new(), on: d.id == self.def, sig: None });
        }
        if self.devs.is_empty() {
            r.push(Row::Text("No audio device".into()));
        }
        r.push(Row::Sep);
        let (l, m) = volume::get().unwrap_or((0.0, true));
        r.push(Row::Slider { id: 1, text: "Device volume".into(), level: l, muted: m });
        if !self.apps.is_empty() {
            r.push(Row::Head("Applications".into()));
            for (i, a) in self.apps.iter().enumerate() {
                let (l, m) = app_level(a);
                r.push(Row::Slider { id: 100 + i as u32, text: a.name.clone(), level: l, muted: m });
            }
        }
        r.push(Row::Sep);
        r.push(Row::Link { id: 2, text: "Open Volume mixer".into() });
        r.push(Row::Link { id: 3, text: "Sound settings".into() });
        r
    }
    fn click(&mut self, id: u32) -> Act {
        match id {
            2 => {
                open("sndvol.exe");
                Act::Close
            }
            3 => {
                open("ms-settings:sound");
                Act::Close
            }
            k if k >= 1000 => {
                if let Some(d) = self.devs.get((k - 1000) as usize) {
                    let id = d.id.clone();
                    self.set_default(&id);
                }
                Act::Refresh
            }
            _ => Act::None,
        }
    }
    fn slide(&mut self, id: u32, level: f32) {
        if id == 1 {
            volume::set(level);
        } else if let Some(a) = self.apps.get((id - 100) as usize) {
            for v in &a.vols {
                unsafe {
                    let _ = v.SetMasterVolume(level, null());
                    if level > 0.0 {
                        let _ = v.SetMute(false, null());
                    }
                }
            }
        }
    }
    fn mute(&mut self, id: u32) {
        if id == 1 {
            volume::toggle_mute();
        } else if let Some(a) = self.apps.get((id - 100) as usize) {
            let (_, m) = app_level(a);
            for v in &a.vols {
                unsafe {
                    let _ = v.SetMute(!m, null());
                }
            }
        }
    }
}

// ---------------------------------------------------------------- network

struct Adapter {
    name: String,
    sub: String,
    main: bool,
}

pub struct Network {
    net: i32,
    adapters: Vec<Adapter>,
    ifs: Vec<WifiIf>,
    wifi: Vec<Wlan>,
    allowed: bool,
    /// Last WlanScan: results trickle in for a few seconds.
    scanned: Option<std::time::Instant>,
}

fn pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

fn speed(bps: u64) -> String {
    match bps {
        0 | u64::MAX => String::new(),
        b if b >= 1_000_000_000 => format!("{} Gbps", b as f64 / 1e9),
        b => format!("{} Mbps", b / 1_000_000),
    }
}

fn adapters() -> Vec<Adapter> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe { GetAdaptersAddresses(2, 0x2 | 0x4 | 0x8 | 0x80, null_mut(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size) };
        if r == 0 {
            break;
        }
        if r != 111 {
            return Vec::new();
        }
    }
    let mut out = Vec::new();
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        p = a.Next;
        if a.OperStatus != 1 || a.IfType == 24 || a.IfType == 131 {
            continue;
        }
        let gw = !a.FirstGatewayAddress.is_null();
        let desc = pwstr(a.Description);
        let virt = desc.contains("Virtual") || desc.contains("Hyper-V") || desc.contains("Loopback");
        if !gw && (virt || (a.IfType != 6 && a.IfType != 71)) {
            continue;
        }
        let mut ip = String::new();
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() && ip.is_empty() {
            let sa = unsafe { (*u).Address.lpSockaddr };
            if !sa.is_null() && unsafe { (*sa).sa_family } == 2 {
                let b = unsafe { &(*sa).sa_data };
                ip = format!("{}.{}.{}.{}", b[2] as u8, b[3] as u8, b[4] as u8, b[5] as u8);
            }
            u = unsafe { (*u).Next };
        }
        let kind = if a.IfType == 71 { "Wi-Fi" } else { "Ethernet" };
        let mut parts = vec![if gw { "Connected".to_string() } else { "No gateway".to_string() }];
        if !ip.is_empty() {
            parts.push(ip);
        }
        let sp = speed(a.TransmitLinkSpeed);
        if !sp.is_empty() {
            parts.push(sp);
        }
        let name = format!("{} ({kind})", pwstr(a.FriendlyName));
        out.push(Adapter { name, sub: parts.join("  ·  "), main: gw });
    }
    out.sort_by_key(|a| !a.main);
    out
}

// ---- Wi-Fi (wlanapi). Listing networks needs Windows location access; without it we
// only scan when the user clicks, so Windows' own consent prompt is their action.

struct WifiIf {
    guid: windows_sys::core::GUID,
    connected: bool,
    radio_on: bool,
}

struct Wlan {
    ssid: String,
    profile: String,
    signal: u32,
    secure: bool,
    connected: bool,
    iface: windows_sys::core::GUID,
}

/// Location access allowed for desktop apps (no prompt when we scan).
fn location_allowed() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let get = |root, path: &str| -> String {
        let p = wide(path);
        let v = wide("Value");
        let mut b = [0u16; 32];
        let mut n = (b.len() * 2) as u32;
        let r = unsafe { RegGetValueW(root, p.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, null_mut(), b.as_mut_ptr() as _, &mut n) };
        if r != 0 {
            return String::new();
        }
        pwstr(b.as_ptr())
    };
    let base = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\location";
    get(HKEY_LOCAL_MACHINE, base) == "Allow" && get(HKEY_CURRENT_USER, base) == "Allow" && get(HKEY_CURRENT_USER, &format!("{base}\\NonPackaged")) == "Allow"
}

struct WlanH(*mut c_void);
impl WlanH {
    fn open() -> Option<Self> {
        use windows_sys::Win32::NetworkManagement::WiFi::WlanOpenHandle;
        let (mut ver, mut h) = (0u32, null_mut());
        (unsafe { WlanOpenHandle(2, null(), &mut ver, &mut h) } == 0).then_some(WlanH(h))
    }
}
impl Drop for WlanH {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::NetworkManagement::WiFi::WlanCloseHandle(self.0, null()) };
    }
}

fn wifi_ifs(h: &WlanH) -> Vec<WifiIf> {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    let mut out = Vec::new();
    unsafe {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(h.0, null(), &mut list) != 0 || list.is_null() {
            return out;
        }
        let n = (*list).dwNumberOfItems as usize;
        for it in std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n) {
            let mut radio_on = true;
            let (mut sz, mut data) = (0u32, null_mut());
            if WlanQueryInterface(h.0, &it.InterfaceGuid, wlan_intf_opcode_radio_state, null(), &mut sz, &mut data, null_mut()) == 0 && !data.is_null() {
                let rs = &*(data as *const WLAN_RADIO_STATE);
                if rs.dwNumberOfPhys > 0 {
                    radio_on = rs.PhyRadioState[0].dot11SoftwareRadioState == dot11_radio_state_on
                        && rs.PhyRadioState[0].dot11HardwareRadioState == dot11_radio_state_on;
                }
                WlanFreeMemory(data);
            }
            out.push(WifiIf { guid: it.InterfaceGuid, connected: it.isState == wlan_interface_state_connected, radio_on });
        }
        WlanFreeMemory(list as _);
    }
    out
}

fn wlan_networks(h: &WlanH, ifs: &[WifiIf]) -> Vec<Wlan> {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    let mut out: Vec<Wlan> = Vec::new();
    for i in ifs.iter().filter(|i| i.radio_on) {
        unsafe {
            let mut nl: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
            if WlanGetAvailableNetworkList(h.0, &i.guid, 0, null(), &mut nl) != 0 || nl.is_null() {
                continue;
            }
            let k = (*nl).dwNumberOfItems as usize;
            for w in std::slice::from_raw_parts((*nl).Network.as_ptr(), k) {
                let len = (w.dot11Ssid.uSSIDLength as usize).min(32);
                let ssid = String::from_utf8_lossy(&w.dot11Ssid.ucSSID[..len]).into_owned();
                if ssid.is_empty() {
                    continue;
                }
                let connected = w.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0;
                let profile = if w.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 { pwstr(w.strProfileName.as_ptr()) } else { String::new() };
                if let Some(o) = out.iter_mut().find(|o| o.ssid == ssid) {
                    o.connected |= connected;
                    o.signal = o.signal.max(w.wlanSignalQuality);
                    if o.profile.is_empty() {
                        o.profile = profile;
                    }
                    continue;
                }
                out.push(Wlan { ssid, profile, signal: w.wlanSignalQuality, secure: w.bSecurityEnabled != 0, connected, iface: i.guid });
            }
            WlanFreeMemory(nl as _);
        }
    }
    out.sort_by_key(|w| (!w.connected, std::cmp::Reverse(w.signal)));
    out.truncate(10);
    out
}

fn wlan_scan(h: &WlanH, ifs: &[WifiIf]) {
    for i in ifs.iter().filter(|i| i.radio_on) {
        unsafe { windows_sys::Win32::NetworkManagement::WiFi::WlanScan(h.0, &i.guid, null(), null(), null()) };
    }
}

fn wlan_toggle(w: &Wlan) {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    let Some(h) = WlanH::open() else { return };
    let r = unsafe {
        if w.connected {
            WlanDisconnect(h.0, &w.iface, null())
        } else {
            let p = wide(&w.profile);
            let cp = WLAN_CONNECTION_PARAMETERS {
                wlanConnectionMode: wlan_connection_mode_profile,
                strProfile: p.as_ptr(),
                pDot11Ssid: null_mut(),
                pDesiredBssidList: null_mut(),
                dot11BssType: dot11_BSS_type_any,
                dwFlags: 0,
            };
            WlanConnect(h.0, &w.iface, &cp, null())
        }
    };
    if r != 0 {
        common::slog!("wlan connect/disconnect: {r}");
    }
}

/// Software radio on/off for every Wi-Fi interface.
fn wlan_radio(on: bool) {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    let Some(h) = WlanH::open() else { return };
    for i in wifi_ifs(&h) {
        let st = WLAN_PHY_RADIO_STATE {
            dwPhyIndex: 0,
            dot11SoftwareRadioState: if on { dot11_radio_state_on } else { dot11_radio_state_off },
            dot11HardwareRadioState: dot11_radio_state_on,
        };
        let r = unsafe { WlanSetInterface(h.0, &i.guid, wlan_intf_opcode_radio_state, size_of::<WLAN_PHY_RADIO_STATE>() as u32, &st as *const _ as _, null()) };
        if r != 0 {
            common::slog!("wlan radio: {r}");
        }
    }
}

impl Network {
    pub fn new(net: i32) -> Self {
        let mut n = Network { net, adapters: Vec::new(), ifs: Vec::new(), wifi: Vec::new(), allowed: location_allowed(), scanned: None };
        if let Some(h) = WlanH::open() {
            n.ifs = wifi_ifs(&h);
            if n.allowed {
                wlan_scan(&h, &n.ifs);
                n.scanned = Some(std::time::Instant::now());
            }
        }
        n.refresh();
        n
    }

    fn scanning(&self) -> bool {
        self.scanned.is_some_and(|t| t.elapsed().as_secs() < 5)
    }

    fn refresh(&mut self) {
        self.adapters = adapters();
        if let Some(h) = WlanH::open() {
            self.ifs = wifi_ifs(&h);
            // Rescan every 15 s while the flyout is open.
            if self.allowed && self.scanned.is_none_or(|t| t.elapsed().as_secs() >= 15) {
                wlan_scan(&h, &self.ifs);
                self.scanned = Some(std::time::Instant::now());
            }
            self.wifi = if self.allowed { wlan_networks(&h, &self.ifs) } else { Vec::new() };
        }
    }
}

impl Panel for Network {
    fn kind(&self) -> u32 {
        2
    }
    fn width(&self, dpi: u32) -> i32 {
        330 * dpi as i32 / 96
    }
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![Row::Big(crate::sys::net_text(self.net).into()), Row::Head("Connections".into())];
        if self.adapters.is_empty() {
            r.push(Row::Text("Not connected".into()));
        }
        for (i, a) in self.adapters.iter().enumerate() {
            r.push(Row::Item { id: 10 + i as u32, text: a.name.clone(), sub: a.sub.clone(), on: a.main, sig: None });
        }
        if !self.ifs.is_empty() {
            let on = self.ifs.iter().any(|i| i.radio_on);
            r.push(Row::Head(if on && self.scanning() { "Wi-Fi  -  scanning for networks...".into() } else { "Wi-Fi".into() }));
            let state = if !on {
                "Off - click to turn on"
            } else if self.ifs.iter().any(|i| i.connected) {
                "On, connected - click to turn off"
            } else {
                "On, not connected - click to turn off"
            };
            r.push(Row::Item { id: 5, text: if on { "Wi-Fi: On".into() } else { "Wi-Fi: Off".into() }, sub: state.into(), on: false, sig: None });
            if on && !self.allowed {
                r.push(Row::Link { id: 6, text: "Show networks (Windows asks for location access)".into() });
            }
            for (i, w) in self.wifi.iter().enumerate() {
                let state = if w.connected {
                    "Connected - click to disconnect"
                } else if !w.profile.is_empty() {
                    "Saved - click to connect"
                } else if w.secure {
                    "Secured"
                } else {
                    "Open"
                };
                r.push(Row::Item { id: 100 + i as u32, text: w.ssid.clone(), sub: format!("{state}  ·  {}%", w.signal), on: w.connected, sig: Some(w.signal) });
            }
            if on && self.allowed && self.wifi.is_empty() {
                r.push(Row::Text(if self.scanning() { "Searching for networks...".into() } else { "No networks found".into() }));
            }
        }
        r.push(Row::Sep);
        r.push(Row::Link { id: 1, text: "Network & Internet settings".into() });
        r.push(Row::Link { id: 2, text: "Change adapter options".into() });
        r.push(Row::Link { id: 3, text: "Network and Sharing Center".into() });
        r
    }
    fn click(&mut self, id: u32) -> Act {
        match id {
            1 => open("ms-settings:network"),
            2 | 10..=99 => open("ncpa.cpl"),
            3 => open("shell:::{8E908FC9-BECC-40f6-915B-F4CA0E70D03D}"),
            5 => {
                let on = self.ifs.iter().any(|i| i.radio_on);
                wlan_radio(!on);
                self.refresh();
                return Act::Refresh;
            }
            6 => {
                // The user asked: Windows may show its location prompt now.
                if let Some(h) = WlanH::open() {
                    wlan_scan(&h, &self.ifs);
                    self.scanned = Some(std::time::Instant::now());
                    self.wifi = wlan_networks(&h, &self.ifs);
                }
                self.allowed = true;
                return Act::Refresh;
            }
            k if k >= 100 => {
                let Some(w) = self.wifi.get((k - 100) as usize) else { return Act::None };
                if w.connected || !w.profile.is_empty() {
                    wlan_toggle(w);
                    return Act::None; // the tick picks up the new state
                }
                // New network: Windows' own picker asks for the password.
                open("ms-availablenetworks:");
            }
            _ => return Act::None,
        }
        Act::Close
    }    fn interval(&self) -> u32 {
        2
    }
    fn tick(&mut self) -> bool {
        self.refresh();
        true
    }
}


// ---------------------------------------------------------------- clock

pub struct Clock {
    cal: HWND,
    size: (i32, i32),
}

fn fmt_now(date: bool) -> String {
    use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_LONGDATE};
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut now = zeroed();
        GetLocalTime(&mut now);
        let mut b = [0u16; 128];
        let n = if date {
            GetDateFormatEx(null(), DATE_LONGDATE, &now, null(), b.as_mut_ptr(), 128, null())
        } else {
            GetTimeFormatEx(null(), 0, &now, null(), b.as_mut_ptr(), 128)
        };
        String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
    }
}

impl Clock {
    pub fn new() -> Self {
        Clock { cal: null_mut(), size: (230, 160) }
    }
}

impl Panel for Clock {
    fn kind(&self) -> u32 {
        3
    }
    fn width(&self, dpi: u32) -> i32 {
        (self.size.0 + 28 * dpi as i32 / 96).max(260 * dpi as i32 / 96)
    }
    fn init(&mut self, h: HWND, dpi: u32, font: HFONT) {
        use windows_sys::Win32::UI::Controls::{InitCommonControlsEx, ICC_DATE_CLASSES, INITCOMMONCONTROLSEX};
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, SendMessageW, WM_SETFONT, WS_CHILD, WS_VISIBLE};
        unsafe {
            let icc = INITCOMMONCONTROLSEX { dwSize: size_of_icc(), dwICC: ICC_DATE_CLASSES };
            InitCommonControlsEx(&icc);
            let cls = wide("SysMonthCal32");
            self.cal = CreateWindowExW(0, cls.as_ptr(), null(), WS_CHILD | WS_VISIBLE, 0, 0, 230, 160, h, null_mut(), null_mut(), null());
            if self.cal.is_null() {
                return;
            }
            SendMessageW(self.cal, WM_SETFONT, font as usize, 0);
            let mut rc: RECT = zeroed();
            // MCM_GETMINREQRECT
            if SendMessageW(self.cal, 0x1009, 0, &mut rc as *mut RECT as isize) != 0 {
                self.size = (rc.right - rc.left, rc.bottom - rc.top);
            } else {
                self.size = (230 * dpi as i32 / 96, 160 * dpi as i32 / 96);
            }
        }
    }
    fn rows(&mut self) -> Vec<Row> {
        vec![
            Row::Big(fmt_now(false)),
            Row::Text(fmt_now(true)),
            Row::Sep,
            Row::Gap(self.size.1 + 8),
            Row::Sep,
            Row::Link { id: 1, text: "Change date and time settings".into() },
        ]
    }
    fn place(&mut self, gap: RECT) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
        if self.cal.is_null() {
            return;
        }
        let x = gap.left + (gap.right - gap.left - self.size.0) / 2;
        unsafe { SetWindowPos(self.cal, null_mut(), x, gap.top + 4, self.size.0, self.size.1, SWP_NOACTIVATE | SWP_NOZORDER) };
    }
    fn click(&mut self, id: u32) -> Act {
        if id == 1 {
            open("ms-settings:dateandtime");
            return Act::Close;
        }
        Act::None
    }
    fn interval(&self) -> u32 {
        1
    }
    fn tick(&mut self) -> bool {
        true
    }
}

fn size_of_icc() -> u32 {
    std::mem::size_of::<windows_sys::Win32::UI::Controls::INITCOMMONCONTROLSEX>() as u32
}

// ---------------------------------------------------------------- bluetooth

type Found = std::sync::Arc<std::sync::Mutex<(bool, Option<Vec<crate::sys::BtDev>>)>>;

pub struct Bluetooth {
    on: bool,
    devs: Vec<crate::sys::BtDev>,
    /// (scan running, last result) shared with the scan thread.
    found: Found,
    last_scan: std::time::Instant,
}

/// Look for nearby devices on a short-lived thread; the flyout picks the result up.
fn bt_scan(found: &Found) {
    {
        let mut g = found.lock().unwrap();
        if g.0 {
            return;
        }
        g.0 = true;
    }
    let f = found.clone();
    std::thread::spawn(move || {
        let v = crate::sys::bt_devices(true);
        *f.lock().unwrap() = (false, Some(v));
        crate::flyout::poke();
    });
}

impl Bluetooth {
    pub fn new() -> Self {
        let on = crate::sys::bt_radio();
        let found: Found = Default::default();
        if on {
            bt_scan(&found);
        }
        Bluetooth { on, devs: crate::sys::bt_devices(false), found, last_scan: std::time::Instant::now() }
    }
    fn scanning(&self) -> bool {
        self.found.lock().map(|g| g.0).unwrap_or(false)
    }
}

impl Panel for Bluetooth {
    fn kind(&self) -> u32 {
        4
    }
    fn width(&self, dpi: u32) -> i32 {
        300 * dpi as i32 / 96
    }
    fn rows(&mut self) -> Vec<Row> {
        if let Some(v) = self.found.lock().ok().and_then(|mut g| g.1.take()) {
            self.devs = v;
        }
        let scanning = self.scanning();
        let head = if scanning { "Devices  -  searching nearby..." } else { "Devices" };
        let mut r = vec![Row::Big("Bluetooth".into()), Row::Text(if self.on { "On".into() } else { "Off".into() }), Row::Head(head.into())];
        if self.devs.is_empty() {
            r.push(Row::Text(if scanning { "Looking for devices in pairing mode...".into() } else { "No devices found".into() }));
        }
        for (i, d) in self.devs.iter().enumerate() {
            let sub = if d.connected {
                "Connected"
            } else if d.paired {
                "Paired"
            } else {
                "Found - click to pair"
            };
            r.push(Row::Item { id: 10 + i as u32, text: d.name.clone(), sub: sub.into(), on: d.connected, sig: None });
        }
        r.push(Row::Sep);
        r.push(Row::Link { id: 1, text: "Add a device".into() });
        r.push(Row::Link { id: 2, text: "Send or receive files".into() });
        r.push(Row::Link { id: 3, text: "Bluetooth settings".into() });
        r
    }
    fn click(&mut self, id: u32) -> Act {
        match id {
            1 => open("DevicePairingWizard.exe"),
            2 => open("fsquirt.exe"),
            k if k >= 10 => {
                if let Some(d) = self.devs.get((k - 10) as usize) {
                    if !d.paired {
                        crate::sys::bt_pair(d.addr);
                        return Act::None;
                    }
                }
                open("ms-settings:bluetooth");
            }
            _ => open("ms-settings:bluetooth"),
        }
        Act::Close
    }
    fn interval(&self) -> u32 {
        3
    }
    fn tick(&mut self) -> bool {
        self.on = crate::sys::bt_radio();
        // A fresh search every 15 s while open; none while closed.
        if self.on && self.last_scan.elapsed().as_secs() >= 15 && !self.scanning() {
            self.last_scan = std::time::Instant::now();
            bt_scan(&self.found);
        }
        true
    }
}