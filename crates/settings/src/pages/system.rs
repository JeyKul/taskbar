//! System: Display, Sound, Power, Storage, About.

use super::{exec, msg, pct, Act, Go, Page};
use crate::specs;
use crate::ui::*;
use common::{audio, wide};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::*;

fn wstr(b: &[u16]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

// ---------------------------------------------------------------- Sound

pub struct Sound {
    outs: Vec<audio::Device>,
    out_def: Vec<u16>,
    ins: Vec<audio::Device>,
    in_def: Vec<u16>,
    apps: Vec<audio::AppVol>,
}

impl Sound {
    pub fn new() -> Self {
        let mut s = Sound {
            outs: Vec::new(),
            out_def: Vec::new(),
            ins: Vec::new(),
            in_def: Vec::new(),
            apps: Vec::new(),
        };
        s.load();
        s
    }
    fn load(&mut self) {
        (self.outs, self.out_def) = audio::devices(false);
        (self.ins, self.in_def) = audio::devices(true);
        self.apps = audio::sessions();
    }
}

fn choice_of(devs: &[audio::Device], def: &[u16]) -> Ctl {
    Ctl::Choice(
        devs.iter().map(|d| d.name.clone()).collect(),
        devs.iter().position(|d| d.id == def).unwrap_or(usize::MAX),
    )
}

impl Page for Sound {
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![head("Output")];
        if self.outs.is_empty() {
            r.push(note("No output device found."));
        } else {
            r.push(card(
                1,
                '\u{E7F5}',
                "Choose where to play sound",
                "",
                choice_of(&self.outs, &self.out_def),
            ));
            let (l, m) = audio::level(false).unwrap_or((0.0, true));
            r.push(card(
                2,
                if m { '\u{E74F}' } else { '\u{E767}' },
                "Volume",
                if m {
                    "Muted - click the speaker to unmute"
                } else {
                    ""
                },
                Ctl::Slider(l, pct(l)),
            ));
        }
        r.push(head("Input"));
        if self.ins.is_empty() {
            r.push(note("No microphone found."));
        } else {
            r.push(card(
                3,
                '\u{E720}',
                "Choose a device for speaking or recording",
                "",
                choice_of(&self.ins, &self.in_def),
            ));
            let (l, m) = audio::level(true).unwrap_or((0.0, true));
            r.push(card(
                4,
                if m { '\u{EC54}' } else { '\u{E720}' },
                "Input volume",
                if m {
                    "Muted - click the microphone to unmute"
                } else {
                    ""
                },
                Ctl::Slider(l, pct(l)),
            ));
        }
        r.push(head("Volume mixer"));
        if self.apps.is_empty() {
            r.push(note("No app is playing sound right now."));
        }
        for (i, a) in self.apps.iter().enumerate() {
            let (l, m) = a.level();
            r.push(card(
                100 + i as u32,
                if m { '\u{E74F}' } else { '\u{E767}' },
                a.name.clone(),
                "",
                Ctl::Slider(l, pct(l)),
            ));
        }
        r.push(head("Related"));
        r.push(card(
            10,
            '\u{E713}',
            "More sound settings",
            "Playback and recording devices, formats, sounds",
            Ctl::Ext,
        ));
        r.push(card(11, '\u{E9E9}', "Classic volume mixer", "", Ctl::Ext));
        r
    }

    fn act(&mut self, id: u32, a: Act, _h: HWND) -> Go {
        match (id, a) {
            (1, Act::Choose(i)) => {
                if let Some(d) = self.outs.get(i) {
                    audio::set_default(&d.id);
                }
                self.load();
            }
            (3, Act::Choose(i)) => {
                if let Some(d) = self.ins.get(i) {
                    audio::set_default(&d.id);
                }
                self.load();
            }
            (2 | 4, Act::Slide(v, _)) => audio::set_level(id == 4, v),
            (2 | 4, Act::Click) => {
                let m = audio::level(id == 4).map(|x| x.1).unwrap_or(false);
                audio::set_mute(id == 4, !m);
            }
            (10, _) => exec("mmsys.cpl"),
            (11, _) => exec("sndvol.exe"),
            (k, Act::Slide(v, _)) if k >= 100 => {
                if let Some(a) = self.apps.get((k - 100) as usize) {
                    a.set(v);
                }
            }
            (k, Act::Click) if k >= 100 => {
                if let Some(a) = self.apps.get((k - 100) as usize) {
                    a.set_mute(!a.level().1);
                }
            }
            _ => return Go::None,
        }
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Display

struct Mon {
    dev: Vec<u16>,
    name: String,
    primary: bool,
    hmon: isize,
    cur: (u32, u32, u32),
    scale: u32,
    res: Vec<(u32, u32)>,
    rates: Vec<u32>,
}

type Bright = Arc<Mutex<Vec<Option<(u32, u32, u32)>>>>;

pub struct Display {
    mons: Vec<Mon>,
    bright: Bright,
}

/// GDI device name -> monitor's own name ("MSI MAG321CQR").
fn friendly_names() -> Vec<(String, String)> {
    use windows_sys::Win32::Devices::Display::*;
    let mut out = Vec::new();
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
            return out;
        }
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = vec![zeroed(); np as usize];
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![zeroed(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            null_mut(),
        ) != 0
        {
            return out;
        }
        for p in &paths[..np as usize] {
            let mut src: DISPLAYCONFIG_SOURCE_DEVICE_NAME = zeroed();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src.header.adapterId = p.sourceInfo.adapterId;
            src.header.id = p.sourceInfo.id;
            let mut tgt: DISPLAYCONFIG_TARGET_DEVICE_NAME = zeroed();
            tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            tgt.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            tgt.header.adapterId = p.targetInfo.adapterId;
            tgt.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src.header) == 0
                && DisplayConfigGetDeviceInfo(&mut tgt.header) == 0
            {
                out.push((
                    wstr(&src.viewGdiDeviceName),
                    wstr(&tgt.monitorFriendlyDeviceName),
                ));
            }
        }
    }
    out
}

unsafe extern "system" fn enum_mon(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> i32 {
    (*(lp as *mut Vec<isize>)).push(h as isize);
    1
}

fn ddc_brightness(hmon: isize) -> Option<(u32, u32, u32)> {
    use windows_sys::Win32::Devices::Display::*;
    unsafe {
        let mut n = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon as HMONITOR, &mut n) == 0 || n == 0 {
            return None;
        }
        let mut pm: Vec<PHYSICAL_MONITOR> = vec![zeroed(); n as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon as HMONITOR, n, pm.as_mut_ptr()) == 0 {
            return None;
        }
        let (mut mn, mut cur, mut mx) = (0u32, 0u32, 0u32);
        let ok = GetMonitorBrightness(pm[0].hPhysicalMonitor, &mut mn, &mut cur, &mut mx) != 0;
        DestroyPhysicalMonitors(n, pm.as_ptr());
        (ok && mx > mn).then_some((mn, cur, mx))
    }
}

fn ddc_set(hmon: isize, v: u32) {
    use windows_sys::Win32::Devices::Display::*;
    unsafe {
        let mut n = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon as HMONITOR, &mut n) == 0 || n == 0 {
            return;
        }
        let mut pm: Vec<PHYSICAL_MONITOR> = vec![zeroed(); n as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon as HMONITOR, n, pm.as_mut_ptr()) == 0 {
            return;
        }
        for p in &pm {
            SetMonitorBrightness(p.hPhysicalMonitor, v);
        }
        DestroyPhysicalMonitors(n, pm.as_ptr());
    }
}

fn devmode() -> DEVMODEW {
    let mut dm: DEVMODEW = unsafe { zeroed() };
    dm.dmSize = size_of::<DEVMODEW>() as u16;
    dm
}

impl Display {
    pub fn new() -> Self {
        let names = friendly_names();
        let mut hs: Vec<isize> = Vec::new();
        unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(enum_mon),
                &mut hs as *mut _ as LPARAM,
            )
        };
        let mut mons = Vec::new();
        for h in hs {
            let mut mi: MONITORINFOEXW = unsafe { zeroed() };
            mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if unsafe { GetMonitorInfoW(h as HMONITOR, &mut mi as *mut _ as *mut MONITORINFO) } == 0
            {
                continue;
            }
            let dev = wstr(&mi.szDevice);
            let name = names
                .iter()
                .find(|n| n.0 == dev)
                .map(|n| n.1.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| dev.trim_start_matches(r"\\.\").to_string());
            let devw = wide(&dev);
            let mut dm = devmode();
            let mut cur = (0, 0, 0);
            if unsafe { EnumDisplaySettingsW(devw.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) } != 0 {
                cur = (dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency);
            }
            let (mut res, mut rates) = (Vec::new(), Vec::new());
            let mut i = 0;
            loop {
                let mut dm = devmode();
                if unsafe { EnumDisplaySettingsW(devw.as_ptr(), i, &mut dm) } == 0 {
                    break;
                }
                i += 1;
                if dm.dmBitsPerPel != 32 {
                    continue;
                }
                let wh = (dm.dmPelsWidth, dm.dmPelsHeight);
                if !res.contains(&wh) {
                    res.push(wh);
                }
                if wh == (cur.0, cur.1) && !rates.contains(&dm.dmDisplayFrequency) {
                    rates.push(dm.dmDisplayFrequency);
                }
            }
            res.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)).then(b.0.cmp(&a.0)));
            rates.sort_by(|a, b| b.cmp(a));
            let (mut dx, mut dy) = (96u32, 96u32);
            unsafe {
                windows_sys::Win32::UI::HiDpi::GetDpiForMonitor(h as HMONITOR, 0, &mut dx, &mut dy)
            };
            mons.push(Mon {
                dev: devw,
                name,
                primary: mi.monitorInfo.dwFlags & 1 != 0,
                hmon: h,
                cur,
                scale: dx * 100 / 96,
                res,
                rates,
            });
        }
        mons.sort_by_key(|m| !m.primary);
        // DDC/CI is slow (tens of ms per monitor): ask off the UI thread.
        let bright: Bright = Arc::new(Mutex::new(vec![None; mons.len()]));
        let (b, hs): (Bright, Vec<isize>) = (bright.clone(), mons.iter().map(|m| m.hmon).collect());
        std::thread::spawn(move || {
            for (i, h) in hs.into_iter().enumerate() {
                let v = ddc_brightness(h);
                if let Ok(mut g) = b.lock() {
                    g[i] = v;
                }
            }
            crate::poke();
        });
        Display { mons, bright }
    }

    /// Switch a monitor's mode; keep it only if the user says so within 15 s.
    fn apply(&self, h: HWND, m: usize, w: u32, ht: u32, hz: u32) {
        let Some(mon) = self.mons.get(m) else { return };
        let mut dm = devmode();
        dm.dmPelsWidth = w;
        dm.dmPelsHeight = ht;
        dm.dmDisplayFrequency = hz;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        unsafe {
            if ChangeDisplaySettingsExW(mon.dev.as_ptr(), &dm, null_mut(), CDS_TEST, null())
                != DISP_CHANGE_SUCCESSFUL
            {
                msg(h, "This display does not support that mode.", 0x30);
                return;
            }
            if ChangeDisplaySettingsExW(mon.dev.as_ptr(), &dm, null_mut(), 0, null())
                != DISP_CHANGE_SUCCESSFUL
            {
                msg(h, "Could not change the display mode.", 0x30);
                return;
            }
            let title = wide("Keep these display settings?");
            let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let d2 = done.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(15));
                if d2.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    FindWindowW, PostMessageW, IDNO, WM_COMMAND,
                };
                let (cls, t) = (wide("#32770"), wide("Keep these display settings?"));
                let w = FindWindowW(cls.as_ptr(), t.as_ptr());
                if !w.is_null() {
                    PostMessageW(w, WM_COMMAND, IDNO as usize, 0);
                }
            });
            let text = wide("Keep these display settings?\n\nIf you do nothing, the previous settings come back in 15 seconds.");
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                MessageBoxW, IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_YESNO,
            };
            let keep = MessageBoxW(
                h,
                text.as_ptr(),
                title.as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
            ) == IDYES;
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            if keep {
                ChangeDisplaySettingsExW(
                    mon.dev.as_ptr(),
                    &dm,
                    null_mut(),
                    CDS_UPDATEREGISTRY,
                    null(),
                );
            } else {
                ChangeDisplaySettingsExW(mon.dev.as_ptr(), null(), null_mut(), 0, null());
            }
        }
    }
}

impl Page for Display {
    fn rows(&mut self) -> Vec<Row> {
        let bright = self.bright.lock().map(|g| g.clone()).unwrap_or_default();
        let mut r = Vec::new();
        for (i, m) in self.mons.iter().enumerate() {
            let id = i as u32 * 10;
            r.push(head(if m.primary {
                format!("{}  (main display)", m.name)
            } else {
                m.name.clone()
            }));
            let sel = m
                .res
                .iter()
                .position(|&x| x == (m.cur.0, m.cur.1))
                .unwrap_or(usize::MAX);
            r.push(card(
                id + 1,
                '\u{E7F4}',
                "Display resolution",
                "",
                Ctl::Choice(
                    m.res
                        .iter()
                        .map(|x| format!("{} \u{00D7} {}", x.0, x.1))
                        .collect(),
                    sel,
                ),
            ));
            let sel = m
                .rates
                .iter()
                .position(|&x| x == m.cur.2)
                .unwrap_or(usize::MAX);
            r.push(card(
                id + 2,
                '\u{E916}',
                "Refresh rate",
                "",
                Ctl::Choice(m.rates.iter().map(|x| format!("{x} Hz")).collect(), sel),
            ));
            if let Some(Some((mn, cur, mx))) = bright.get(i) {
                let v = (*cur - mn) as f32 / (*mx - mn) as f32;
                r.push(card(
                    id + 3,
                    '\u{E706}',
                    "Brightness",
                    "Set on the monitor (DDC/CI)",
                    Ctl::Slider(v, pct(v)),
                ));
            }
            r.push(card(
                id + 4,
                '\u{E8A0}',
                "Scale",
                "",
                Ctl::Value(format!("{} %", m.scale)),
            ));
        }
        r.push(head("Related"));
        r.push(card(
            9000,
            '\u{E713}',
            "Scale, arrangement, HDR and night light",
            "Opens Windows Settings",
            Ctl::Ext,
        ));
        r.push(card(9001, '\u{E790}', "Color management", "", Ctl::Ext));
        r
    }

    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match id {
            9000 => exec("ms-settings:display"),
            9001 => exec("colorcpl.exe"),
            _ => {
                let (m, k) = ((id / 10) as usize, id % 10);
                let Some(mon) = self.mons.get(m) else {
                    return Go::None;
                };
                match (k, a) {
                    (1, Act::Choose(i)) => {
                        let Some(&(w, ht)) = mon.res.get(i) else {
                            return Go::None;
                        };
                        // Keep the refresh rate when the new size has it.
                        let mut hz = 0;
                        let mut j = 0;
                        loop {
                            let mut dm = devmode();
                            if unsafe { EnumDisplaySettingsW(mon.dev.as_ptr(), j, &mut dm) } == 0 {
                                break;
                            }
                            j += 1;
                            if (dm.dmPelsWidth, dm.dmPelsHeight) == (w, ht)
                                && dm.dmBitsPerPel == 32
                                && (dm.dmDisplayFrequency == mon.cur.2
                                    || dm.dmDisplayFrequency > hz)
                            {
                                hz = if dm.dmDisplayFrequency == mon.cur.2 {
                                    u32::MAX
                                } else {
                                    hz.max(dm.dmDisplayFrequency)
                                };
                            }
                        }
                        let hz = if hz == u32::MAX { mon.cur.2 } else { hz };
                        self.apply(h, m, w, ht, hz);
                        *self = Display::new();
                    }
                    (2, Act::Choose(i)) => {
                        let Some(&hz) = mon.rates.get(i) else {
                            return Go::None;
                        };
                        self.apply(h, m, mon.cur.0, mon.cur.1, hz);
                        *self = Display::new();
                    }
                    (3, Act::Slide(v, done)) => {
                        let mut g = self.bright.lock().unwrap();
                        if let Some(Some((mn, cur, mx))) = g.get_mut(m) {
                            *cur = *mn + ((*mx - *mn) as f32 * v).round() as u32;
                            if done {
                                let (hm, val) = (mon.hmon, *cur);
                                std::thread::spawn(move || ddc_set(hm, val));
                            }
                        }
                    }
                    _ => return Go::None,
                }
            }
        }
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Power

const fn guid(v: u128) -> GUID {
    GUID::from_u128(v)
}
const SUB_VIDEO: GUID = guid(0x7516b95f_f776_4464_8c53_06167f40cc99);
const VIDEO_IDLE: GUID = guid(0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e);
const SUB_SLEEP: GUID = guid(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
const STANDBY_IDLE: GUID = guid(0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da);
const TIMES: [u32; 16] = [
    60, 120, 180, 300, 600, 900, 1200, 1500, 1800, 2700, 3600, 7200, 10800, 14400, 18000, 0,
];

fn time_label(s: u32) -> String {
    match s {
        0 => "Never".into(),
        s if s < 3600 => format!("{} minute{}", s / 60, if s == 60 { "" } else { "s" }),
        s if s % 3600 == 0 => format!("{} hour{}", s / 3600, if s == 3600 { "" } else { "s" }),
        s => format!("{} minutes", s / 60),
    }
}

pub struct Power {
    plans: Vec<(GUID, String)>,
    active: Option<GUID>,
    battery: Option<(u8, bool)>,
}

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

impl Power {
    pub fn new() -> Self {
        use windows_sys::Win32::System::Power::*;
        let mut plans = Vec::new();
        unsafe {
            let mut i = 0;
            loop {
                let mut g: GUID = zeroed();
                let mut n = size_of::<GUID>() as u32;
                if PowerEnumerate(
                    null_mut(),
                    null(),
                    null(),
                    ACCESS_SCHEME,
                    i,
                    &mut g as *mut GUID as *mut u8,
                    &mut n,
                ) != 0
                {
                    break;
                }
                i += 1;
                let mut b = [0u16; 128];
                let mut bn = (b.len() * 2) as u32;
                PowerReadFriendlyName(
                    null_mut(),
                    &g,
                    null(),
                    null(),
                    b.as_mut_ptr() as *mut u8,
                    &mut bn,
                );
                plans.push((g, wstr(&b)));
            }
        }
        let mut active = None;
        unsafe {
            let mut p: *mut GUID = null_mut();
            if PowerGetActiveScheme(null_mut(), &mut p) == 0 && !p.is_null() {
                active = Some(*p);
                windows_sys::Win32::Foundation::LocalFree(p as _);
            }
        }
        let mut st: SYSTEM_POWER_STATUS = unsafe { zeroed() };
        let battery = (unsafe { GetSystemPowerStatus(&mut st) } != 0
            && st.BatteryFlag != 128
            && st.BatteryFlag != 255)
            .then_some((st.BatteryLifePercent, st.ACLineStatus == 1));
        Power {
            plans,
            active,
            battery,
        }
    }

    fn read(&self, sub: &GUID, set: &GUID, ac: bool) -> Option<u32> {
        use windows_sys::Win32::System::Power::*;
        let a = self.active?;
        let mut v = 0u32;
        let r = unsafe {
            if ac {
                PowerReadACValueIndex(null_mut(), &a, sub, set, &mut v)
            } else {
                PowerReadDCValueIndex(null_mut(), &a, sub, set, &mut v)
            }
        };
        (r == 0).then_some(v)
    }

    fn write(&self, sub: &GUID, set: &GUID, ac: bool, v: u32) {
        use windows_sys::Win32::System::Power::*;
        let Some(a) = self.active else { return };
        unsafe {
            if ac {
                PowerWriteACValueIndex(null_mut(), &a, sub, set, v);
            } else {
                PowerWriteDCValueIndex(null_mut(), &a, sub, set, v);
            }
            PowerSetActiveScheme(null_mut(), &a);
        }
    }

    fn time_card(&self, id: u32, glyph: char, title: &str, sub: &str, cur: Option<u32>) -> Row {
        let mut opts: Vec<String> = TIMES.iter().map(|&t| time_label(t)).collect();
        let sel = match cur {
            Some(c) => TIMES.iter().position(|&t| t == c).unwrap_or_else(|| {
                opts.push(time_label(c));
                opts.len() - 1
            }),
            None => usize::MAX,
        };
        card(id, glyph, title, sub, Ctl::Choice(opts, sel))
    }
}

impl Page for Power {
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![head("Power")];
        let sel = self
            .plans
            .iter()
            .position(|p| self.active.is_some_and(|a| guid_eq(&a, &p.0)))
            .unwrap_or(usize::MAX);
        r.push(card(
            1,
            '\u{E7E8}',
            "Power plan",
            "",
            Ctl::Choice(self.plans.iter().map(|p| p.1.clone()).collect(), sel),
        ));
        if let Some((p, ac)) = self.battery {
            r.push(card(
                0,
                '\u{E83F}',
                "Battery",
                if ac { "Plugged in" } else { "On battery" },
                Ctl::Value(format!("{p} %")),
            ));
        }
        r.push(head("Screen and sleep"));
        let plug = if self.battery.is_some() {
            "When plugged in"
        } else {
            ""
        };
        r.push(self.time_card(
            2,
            '\u{E7F4}',
            "Turn off my screen after",
            plug,
            self.read(&SUB_VIDEO, &VIDEO_IDLE, true),
        ));
        r.push(self.time_card(
            3,
            '\u{E708}',
            "Put my device to sleep after",
            plug,
            self.read(&SUB_SLEEP, &STANDBY_IDLE, true),
        ));
        if self.battery.is_some() {
            r.push(self.time_card(
                4,
                '\u{E7F4}',
                "Turn off my screen after",
                "On battery",
                self.read(&SUB_VIDEO, &VIDEO_IDLE, false),
            ));
            r.push(self.time_card(
                5,
                '\u{E708}',
                "Put my device to sleep after",
                "On battery",
                self.read(&SUB_SLEEP, &STANDBY_IDLE, false),
            ));
        }
        r.push(head("Related"));
        r.push(card(
            9,
            '\u{E713}',
            "Power buttons, lid and advanced plan settings",
            "Opens Control Panel",
            Ctl::Ext,
        ));
        r
    }

    fn act(&mut self, id: u32, a: Act, _h: HWND) -> Go {
        use windows_sys::Win32::System::Power::PowerSetActiveScheme;
        match (id, a) {
            (1, Act::Choose(i)) => {
                if let Some(p) = self.plans.get(i) {
                    unsafe { PowerSetActiveScheme(null_mut(), &p.0) };
                    *self = Power::new();
                }
            }
            (2..=5, Act::Choose(i)) => {
                let Some(&t) = TIMES.get(i) else {
                    return Go::None;
                };
                let (sub, set) = if id % 2 == 0 {
                    (SUB_VIDEO, VIDEO_IDLE)
                } else {
                    (SUB_SLEEP, STANDBY_IDLE)
                };
                self.write(&sub, &set, id <= 3, t);
            }
            (9, _) => exec("powercfg.cpl"),
            _ => return Go::None,
        }
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Storage

struct Drive {
    root: String,
    label: String,
    total: u64,
    free: u64,
}

pub struct Storage {
    drives: Vec<Drive>,
}

impl Storage {
    pub fn new() -> Self {
        use windows_sys::Win32::Storage::FileSystem::*;
        let mut drives = Vec::new();
        let mask = unsafe { GetLogicalDrives() };
        for i in 0..26 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let w = wide(&root);
            let t = unsafe { GetDriveTypeW(w.as_ptr()) };
            if !(2..=4).contains(&t) {
                continue;
            }
            let (mut free, mut total, mut tf) = (0u64, 0u64, 0u64);
            if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, &mut tf) } == 0
                || total == 0
            {
                continue;
            }
            let mut lb = [0u16; 64];
            unsafe {
                GetVolumeInformationW(
                    w.as_ptr(),
                    lb.as_mut_ptr(),
                    64,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                )
            };
            let mut label = wstr(&lb);
            if label.is_empty() {
                label = match t {
                    2 => "USB drive".into(),
                    4 => "Network drive".into(),
                    _ => "Local Disk".into(),
                };
            }
            drives.push(Drive {
                root,
                label,
                total,
                free: tf.max(free),
            });
        }
        Storage { drives }
    }
}

impl Page for Storage {
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![head("Drives")];
        for (i, d) in self.drives.iter().enumerate() {
            let used = 1.0 - d.free as f32 / d.total as f32;
            r.push(Row::Card(Card {
                id: i as u32,
                glyph: '\u{EDA2}',
                title: format!("{} ({})", d.label, d.root.trim_end_matches('\\')),
                sub: format!("{} free of {}", specs::gb(d.free), specs::gb(d.total)),
                ctl: Ctl::Ext,
                meter: Some(used),
            }));
        }
        r.push(head("Clean up"));
        r.push(card(
            100,
            '\u{E74D}',
            "Disk Cleanup",
            "Temporary files, update leftovers, recycle bin",
            Ctl::Ext,
        ));
        r.push(card(
            101,
            '\u{E713}',
            "Storage Sense",
            "Opens Windows Settings",
            Ctl::Ext,
        ));
        r.push(card(
            102,
            '\u{E90F}',
            "Disk Management",
            "Partitions and volumes",
            Ctl::Ext,
        ));
        r
    }
    fn act(&mut self, id: u32, _a: Act, _h: HWND) -> Go {
        match id {
            100 => exec("cleanmgr.exe"),
            101 => exec("ms-settings:storagesense"),
            102 => exec("diskmgmt.msc"),
            i => {
                if let Some(d) = self.drives.get(i as usize) {
                    exec(&d.root);
                }
            }
        }
        Go::None
    }
}

// ---------------------------------------------------------------- About

pub struct About {
    s: specs::Specs,
}

impl About {
    pub fn new() -> Self {
        About { s: specs::read() }
    }
}

const SPEC_GLYPHS: [char; 8] = [
    '\u{E950}', '\u{EEA0}', '\u{E7F4}', '\u{EDA2}', '\u{E770}', '\u{E946}', '\u{E7F8}', '\u{E916}',
];

impl Page for About {
    fn rows(&mut self) -> Vec<Row> {
        let line = [self.s.model.as_str(), self.s.os.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("  \u{00B7}  ");
        let mut r = vec![
            card(
                1,
                '\u{E7F8}',
                self.s.name.clone(),
                line,
                Ctl::Buttons("Rename this PC".into(), "Copy specs".into()),
            ),
            head("Specifications"),
        ];
        for (k, (label, val)) in self.s.rows().iter().enumerate() {
            r.push(card(
                10 + k as u32,
                SPEC_GLYPHS[k % 8],
                *label,
                "",
                Ctl::Value(val.to_string()),
            ));
        }
        r.push(head("Related"));
        r.push(card(
            3,
            '\u{E713}',
            "Advanced system settings",
            "Performance, environment variables, startup and recovery",
            Ctl::Ext,
        ));
        r.push(card(4, '\u{E90F}', "Device Manager", "", Ctl::Ext));
        r.push(card(5, '\u{E946}', "System Information", "", Ctl::Ext));
        r
    }
    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1, Act::Click) => exec("SystemPropertiesComputerName.exe"),
            (1, Act::Click2) => {
                crate::copy_text(h, &self.s.text());
                msg(h, "The specifications were copied.", 0x40);
            }
            (3, _) => exec("SystemPropertiesAdvanced.exe"),
            (4, _) => exec("devmgmt.msc"),
            (5, _) => exec("msinfo32.exe"),
            _ => {}
        }
        Go::None
    }
}
