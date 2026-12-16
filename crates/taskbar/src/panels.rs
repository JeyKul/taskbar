//! What the tray flyouts show: audio devices + mixer, network connections, clock + calendar.

use crate::flyout::{Act, Panel, Row};
use crate::volume;
use common::{shell, wide};
use std::ffi::c_void;
use std::mem::zeroed;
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
            r.push(Row::Item { id: 1000 + i as u32, text: d.name.clone(), sub: String::new(), on: d.id == self.def });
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

impl Network {
    pub fn new(net: i32) -> Self {
        // No Wi-Fi scan: on current Windows it asks the user for location access.
        Network { net, adapters: adapters() }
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
            r.push(Row::Item { id: 10 + i as u32, text: a.name.clone(), sub: a.sub.clone(), on: a.main });
        }
        r.push(Row::Sep);
        if self.adapters.iter().any(|a| a.name.ends_with("(Wi-Fi)")) {
            r.push(Row::Link { id: 4, text: "Show available Wi-Fi networks".into() });
        }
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
            4 => open("ms-availablenetworks:"),
            _ => return Act::None,
        }
        Act::Close
    }
    fn interval(&self) -> u32 {
        2
    }
    fn tick(&mut self) -> bool {
        self.adapters = adapters();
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
