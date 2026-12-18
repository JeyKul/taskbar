//! What the tray flyouts show: audio devices + mixer, network connections, clock + calendar,
//! Bluetooth. The system access lives in `common` (shared with Settings).

use crate::flyout::{Act, Panel, Row};
use crate::volume;
use common::{audio, net, shell, wide, wifi};
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::HFONT;

fn open(target: &str) {
    shell::exec(target, "", Some("open"), None);
}

// ---------------------------------------------------------------- audio

pub struct Mixer {
    notify: HWND,
    devs: Vec<audio::Device>,
    def: Vec<u16>,
    apps: Vec<audio::AppVol>,
}

impl Mixer {
    pub fn new(notify: HWND) -> Self {
        let mut m = Mixer {
            notify,
            devs: Vec::new(),
            def: Vec::new(),
            apps: Vec::new(),
        };
        m.load();
        m
    }

    fn load(&mut self) {
        (self.devs, self.def) = audio::devices(false);
        self.apps = audio::sessions();
    }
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
            r.push(Row::Item {
                id: 1000 + i as u32,
                text: d.name.clone(),
                sub: String::new(),
                on: d.id == self.def,
                sig: None,
            });
        }
        if self.devs.is_empty() {
            r.push(Row::Text("No audio device".into()));
        }
        r.push(Row::Sep);
        let (l, m) = volume::get().unwrap_or((0.0, true));
        r.push(Row::Slider {
            id: 1,
            text: "Device volume".into(),
            level: l,
            muted: m,
        });
        if !self.apps.is_empty() {
            r.push(Row::Head("Applications".into()));
            for (i, a) in self.apps.iter().enumerate() {
                let (l, m) = a.level();
                r.push(Row::Slider {
                    id: 100 + i as u32,
                    text: a.name.clone(),
                    level: l,
                    muted: m,
                });
            }
        }
        r.push(Row::Sep);
        r.push(Row::Link {
            id: 2,
            text: "Open Volume mixer".into(),
        });
        r.push(Row::Link {
            id: 3,
            text: "Sound settings".into(),
        });
        r
    }
    fn click(&mut self, id: u32) -> Act {
        match id {
            2 => {
                open("sndvol.exe");
                Act::Close
            }
            3 => {
                crate::bar::settings_page("sound");
                Act::Close
            }
            k if k >= 1000 => {
                if let Some(d) = self.devs.get((k - 1000) as usize) {
                    audio::set_default(&d.id);
                    volume::open(self.notify);
                    self.load();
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
            a.set(level);
        }
    }
    fn mute(&mut self, id: u32) {
        if id == 1 {
            volume::toggle_mute();
        } else if let Some(a) = self.apps.get((id - 100) as usize) {
            a.set_mute(!a.level().1);
        }
    }
}

// ---------------------------------------------------------------- network

pub struct Network {
    net: i32,
    adapters: Vec<net::Adapter>,
    ifs: Vec<wifi::Iface>,
    wifi: Vec<wifi::Net>,
    allowed: bool,
    /// Last WlanScan: results trickle in for a few seconds.
    scanned: Option<std::time::Instant>,
}

impl Network {
    pub fn new(net: i32) -> Self {
        let mut n = Network {
            net,
            adapters: Vec::new(),
            ifs: Vec::new(),
            wifi: Vec::new(),
            allowed: wifi::location_allowed(),
            scanned: None,
        };
        n.refresh();
        n
    }

    fn scanning(&self) -> bool {
        self.scanned.is_some_and(|t| t.elapsed().as_secs() < 5)
    }

    fn refresh(&mut self) {
        self.adapters = net::adapters();
        if let Some(h) = wifi::Handle::open() {
            self.ifs = h.ifaces();
            // Scan on open, then every 15 s while the flyout is open.
            if self.allowed && self.scanned.is_none_or(|t| t.elapsed().as_secs() >= 15) {
                h.scan(&self.ifs);
                self.scanned = Some(std::time::Instant::now());
            }
            self.wifi = if self.allowed {
                h.networks(&self.ifs, 10)
            } else {
                Vec::new()
            };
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
        let mut r = vec![
            Row::Big(crate::sys::net_text(self.net).into()),
            Row::Head("Connections".into()),
        ];
        if self.adapters.is_empty() {
            r.push(Row::Text("Not connected".into()));
        }
        for (i, a) in self.adapters.iter().enumerate() {
            r.push(Row::Item {
                id: 10 + i as u32,
                text: format!("{} ({})", a.name, a.kind),
                sub: a.sub(),
                on: a.main,
                sig: None,
            });
        }
        if !self.ifs.is_empty() {
            let on = self.ifs.iter().any(|i| i.radio_on);
            r.push(Row::Head(if on && self.scanning() {
                "Wi-Fi  -  scanning for networks...".into()
            } else {
                "Wi-Fi".into()
            }));
            let state = if !on {
                "Off - click to turn on"
            } else if self.ifs.iter().any(|i| i.connected) {
                "On, connected - click to turn off"
            } else {
                "On, not connected - click to turn off"
            };
            r.push(Row::Item {
                id: 5,
                text: if on {
                    "Wi-Fi: On".into()
                } else {
                    "Wi-Fi: Off".into()
                },
                sub: state.into(),
                on: false,
                sig: None,
            });
            if on && !self.allowed {
                r.push(Row::Link {
                    id: 6,
                    text: "Show networks (Windows asks for location access)".into(),
                });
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
                r.push(Row::Item {
                    id: 100 + i as u32,
                    text: w.ssid.clone(),
                    sub: format!("{state}  ·  {}%", w.signal),
                    on: w.connected,
                    sig: Some(w.signal),
                });
            }
            if on && self.allowed && self.wifi.is_empty() {
                r.push(Row::Text(if self.scanning() {
                    "Searching for networks...".into()
                } else {
                    "No networks found".into()
                }));
            }
        }
        r.push(Row::Sep);
        r.push(Row::Link {
            id: 1,
            text: "Network & Internet settings".into(),
        });
        r.push(Row::Link {
            id: 2,
            text: "Change adapter options".into(),
        });
        r.push(Row::Link {
            id: 3,
            text: "Network and Sharing Center".into(),
        });
        r
    }
    fn click(&mut self, id: u32) -> Act {
        match id {
            1 => crate::bar::settings_page("network"),
            2 | 10..=99 => open("ncpa.cpl"),
            3 => open("shell:::{8E908FC9-BECC-40f6-915B-F4CA0E70D03D}"),
            5 => {
                let on = self.ifs.iter().any(|i| i.radio_on);
                wifi::set_radio(!on);
                self.refresh();
                return Act::Refresh;
            }
            6 => {
                // The user asked: Windows may show its location prompt now.
                self.allowed = true;
                self.scanned = None;
                self.refresh();
                return Act::Refresh;
            }
            k if k >= 100 => {
                let Some(w) = self.wifi.get((k - 100) as usize) else {
                    return Act::None;
                };
                if w.connected || !w.profile.is_empty() {
                    wifi::toggle(w);
                    return Act::None; // the tick picks up the new state
                }
                // New network: Windows' own picker asks for the password.
                open("ms-availablenetworks:");
            }
            _ => return Act::None,
        }
        Act::Close
    }
    fn interval(&self) -> u32 {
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
            GetDateFormatEx(
                null(),
                DATE_LONGDATE,
                &now,
                null(),
                b.as_mut_ptr(),
                128,
                null(),
            )
        } else {
            GetTimeFormatEx(null(), 0, &now, null(), b.as_mut_ptr(), 128)
        };
        String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
    }
}

impl Clock {
    pub fn new() -> Self {
        Clock {
            cal: null_mut(),
            size: (230, 160),
        }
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
        use windows_sys::Win32::UI::Controls::{
            InitCommonControlsEx, ICC_DATE_CLASSES, INITCOMMONCONTROLSEX,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, SendMessageW, WM_SETFONT, WS_CHILD, WS_VISIBLE,
        };
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: size_of_icc(),
                dwICC: ICC_DATE_CLASSES,
            };
            InitCommonControlsEx(&icc);
            let cls = wide("SysMonthCal32");
            self.cal = CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                230,
                160,
                h,
                null_mut(),
                null_mut(),
                null(),
            );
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
            Row::Link {
                id: 1,
                text: "Change date and time settings".into(),
            },
        ]
    }
    fn place(&mut self, gap: RECT) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
        };
        if self.cal.is_null() {
            return;
        }
        let x = gap.left + (gap.right - gap.left - self.size.0) / 2;
        unsafe {
            SetWindowPos(
                self.cal,
                null_mut(),
                x,
                gap.top + 4,
                self.size.0,
                self.size.1,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        };
    }
    fn click(&mut self, id: u32) -> Act {
        if id == 1 {
            crate::bar::settings_page("dateandtime");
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

type Found = std::sync::Arc<std::sync::Mutex<(bool, Option<Vec<common::bt::Dev>>)>>;

pub struct Bluetooth {
    on: bool,
    devs: Vec<common::bt::Dev>,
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
        let v = common::bt::devices(true);
        *f.lock().unwrap() = (false, Some(v));
        crate::flyout::poke();
    });
}

impl Bluetooth {
    pub fn new() -> Self {
        let on = common::bt::radio();
        let found: Found = Default::default();
        if on {
            bt_scan(&found);
        }
        Bluetooth {
            on,
            devs: common::bt::devices(false),
            found,
            last_scan: std::time::Instant::now(),
        }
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
        let head = if scanning {
            "Devices  -  searching nearby..."
        } else {
            "Devices"
        };
        let mut r = vec![
            Row::Big("Bluetooth".into()),
            Row::Text(if self.on { "On".into() } else { "Off".into() }),
            Row::Head(head.into()),
        ];
        if self.devs.is_empty() {
            r.push(Row::Text(if scanning {
                "Looking for devices in pairing mode...".into()
            } else {
                "No devices found".into()
            }));
        }
        for (i, d) in self.devs.iter().enumerate() {
            let sub = if d.connected {
                "Connected"
            } else if d.paired {
                "Paired"
            } else {
                "Found - click to pair"
            };
            r.push(Row::Item {
                id: 10 + i as u32,
                text: d.name.clone(),
                sub: sub.into(),
                on: d.connected,
                sig: None,
            });
        }
        r.push(Row::Sep);
        r.push(Row::Link {
            id: 1,
            text: "Add a device".into(),
        });
        r.push(Row::Link {
            id: 2,
            text: "Send or receive files".into(),
        });
        r.push(Row::Link {
            id: 3,
            text: "Bluetooth settings".into(),
        });
        r
    }
    fn click(&mut self, id: u32) -> Act {
        match id {
            1 => open("DevicePairingWizard.exe"),
            2 => open("fsquirt.exe"),
            k if k >= 10 => {
                if let Some(d) = self.devs.get((k - 10) as usize) {
                    if !d.paired {
                        let f = self.found.clone();
                        common::bt::pair(d.addr, move |_| {
                            if let Ok(mut g) = f.lock() {
                                g.1 = Some(common::bt::devices(false));
                            }
                            crate::flyout::poke();
                        });
                        return Act::None;
                    }
                }
                crate::bar::settings_page("bluetooth");
            }
            _ => crate::bar::settings_page("bluetooth"),
        }
        Act::Close
    }
    fn interval(&self) -> u32 {
        3
    }
    fn tick(&mut self) -> bool {
        self.on = common::bt::radio();
        // A fresh search every 15 s while open; none while closed.
        if self.on && self.last_scan.elapsed().as_secs() >= 15 && !self.scanning() {
            self.last_scan = std::time::Instant::now();
            bt_scan(&self.found);
        }
        true
    }
}
