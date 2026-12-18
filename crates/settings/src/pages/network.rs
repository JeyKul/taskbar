//! Network & internet: Status (adapters) and Wi-Fi.

use super::{exec, msg, Act, Go, Page};
use crate::ui::*;
use common::{net, wifi};
use std::time::Instant;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_YESNO};

pub struct Status {
    adapters: Vec<net::Adapter>,
}

impl Status {
    pub fn new() -> Self {
        Status {
            adapters: net::adapters(),
        }
    }
}

impl Page for Status {
    fn rows(&mut self) -> Vec<Row> {
        let main = self.adapters.iter().find(|a| a.main);
        let mut r = vec![match main {
            Some(a) => card(
                0,
                if a.kind == "Wi-Fi" {
                    '\u{E701}'
                } else {
                    '\u{E839}'
                },
                format!("Connected  -  {}", a.name),
                a.sub(),
                Ctl::None,
            ),
            None => card(
                0,
                '\u{F384}',
                "Not connected",
                "No adapter has a gateway",
                Ctl::None,
            ),
        }];
        r.push(head("Adapters"));
        if self.adapters.is_empty() {
            r.push(note("No active network adapter."));
        }
        for (i, a) in self.adapters.iter().enumerate() {
            let mut sub = vec![a.desc.clone()];
            if !a.mac.is_empty() {
                sub.push(format!("MAC {}", a.mac));
            }
            r.push(card(
                1 + i as u32,
                if a.kind == "Wi-Fi" {
                    '\u{E701}'
                } else {
                    '\u{E839}'
                },
                format!("{} ({})", a.name, a.kind),
                sub.join("  \u{00B7}  "),
                Ctl::Value(if a.ip.is_empty() {
                    a.speed.clone()
                } else {
                    a.ip.clone()
                }),
            ));
        }
        r.push(head("Related"));
        r.push(card(
            900,
            '\u{E713}',
            "Change adapter options",
            "IP addresses, DNS, enable or disable adapters",
            Ctl::Ext,
        ));
        r.push(card(
            901,
            '\u{E774}',
            "Network and Sharing Center",
            "",
            Ctl::Ext,
        ));
        r.push(card(
            902,
            '\u{E713}',
            "Advanced network settings",
            "Opens Windows Settings (network reset, data usage)",
            Ctl::Ext,
        ));
        r
    }
    fn act(&mut self, id: u32, _a: Act, _h: HWND) -> Go {
        match id {
            900 => exec("ncpa.cpl"),
            901 => exec("shell:::{8E908FC9-BECC-40f6-915B-F4CA0E70D03D}"),
            902 => exec("ms-settings:network-advancedsettings"),
            _ => return Go::None,
        }
        Go::None
    }
}

pub struct Wifi {
    ifs: Vec<wifi::Iface>,
    nets: Vec<wifi::Net>,
    saved: Vec<String>,
    allowed: bool,
    scanned: Option<Instant>,
}

impl Wifi {
    pub fn new() -> Self {
        let mut w = Wifi {
            ifs: Vec::new(),
            nets: Vec::new(),
            saved: wifi::profiles(),
            allowed: wifi::location_allowed(),
            scanned: None,
        };
        w.refresh();
        w
    }
    fn scanning(&self) -> bool {
        self.scanned.is_some_and(|t| t.elapsed().as_secs() < 5)
    }
    fn refresh(&mut self) {
        if let Some(h) = wifi::Handle::open() {
            self.ifs = h.ifaces();
            // Scan on open, then every 15 s while the page is open.
            if self.allowed && self.scanned.is_none_or(|t| t.elapsed().as_secs() >= 15) {
                h.scan(&self.ifs);
                self.scanned = Some(Instant::now());
            }
            self.nets = if self.allowed {
                h.networks(&self.ifs, 30)
            } else {
                Vec::new()
            };
        }
    }
}

impl Page for Wifi {
    fn rows(&mut self) -> Vec<Row> {
        if self.ifs.is_empty() {
            return vec![note("This PC has no Wi-Fi adapter.")];
        }
        let on = self.ifs.iter().any(|i| i.radio_on);
        let mut r = vec![card(
            1,
            '\u{E701}',
            "Wi-Fi",
            if self.ifs.iter().any(|i| i.connected) {
                "Connected"
            } else {
                "Not connected"
            },
            Ctl::Toggle(on),
        )];
        if on {
            r.push(head(if self.scanning() {
                "Available networks  -  scanning..."
            } else {
                "Available networks"
            }));
            if !self.allowed {
                r.push(card(
                    2,
                    '\u{E81D}',
                    "Show available networks",
                    "Windows asks for location access the first time",
                    Ctl::Button("Show".into()),
                ));
            } else if self.nets.is_empty() {
                r.push(note(if self.scanning() {
                    "Searching for networks..."
                } else {
                    "No networks found."
                }));
            }
            for (i, w) in self.nets.iter().enumerate() {
                let bars = match w.signal {
                    0..=24 => '\u{E872}',
                    25..=49 => '\u{E873}',
                    50..=74 => '\u{E874}',
                    _ => '\u{E701}',
                };
                let state = if w.connected {
                    "Connected"
                } else if !w.profile.is_empty() {
                    "Saved"
                } else if w.secure {
                    "Secured"
                } else {
                    "Open"
                };
                let btn = if w.connected { "Disconnect" } else { "Connect" };
                r.push(card(
                    100 + i as u32,
                    bars,
                    w.ssid.clone(),
                    format!("{state}  \u{00B7}  signal {}%", w.signal),
                    Ctl::Button(btn.into()),
                ));
            }
        }
        r.push(head("Saved networks"));
        if self.saved.is_empty() {
            r.push(note("No saved networks."));
        }
        for (i, s) in self.saved.iter().enumerate() {
            r.push(card(
                1000 + i as u32,
                '\u{E701}',
                s.clone(),
                "",
                Ctl::Button("Forget".into()),
            ));
        }
        r.push(head("Related"));
        r.push(card(
            3,
            '\u{E713}',
            "More Wi-Fi settings",
            "Opens Windows Settings (hardware properties, random addresses)",
            Ctl::Ext,
        ));
        r
    }

    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1, Act::Toggle(on)) => wifi::set_radio(on),
            (2, _) => {
                // The user asked: Windows may show its location prompt now.
                self.allowed = true;
                self.scanned = None;
            }
            (3, _) => {
                exec("ms-settings:network-wifi");
                return Go::None;
            }
            (k, _) if (100..1000).contains(&k) => {
                let Some(w) = self.nets.get((k - 100) as usize) else {
                    return Go::None;
                };
                if w.connected || !w.profile.is_empty() {
                    wifi::toggle(w);
                } else {
                    // New network: Windows' own picker asks for the password.
                    exec("ms-availablenetworks:");
                }
            }
            (k, _) if k >= 1000 => {
                let Some(s) = self.saved.get((k - 1000) as usize).cloned() else {
                    return Go::None;
                };
                if msg(
                    h,
                    &format!("Forget \"{s}\"? You will need the password to connect again."),
                    MB_YESNO | MB_ICONQUESTION,
                ) == IDYES
                {
                    wifi::forget(&s);
                    self.saved = wifi::profiles();
                }
            }
            _ => return Go::None,
        }
        self.refresh();
        Go::Refresh
    }

    fn ticks(&self) -> bool {
        true
    }
    fn tick(&mut self) -> bool {
        // Every 2 s: pick up scan results and connection changes.
        thread_local! { static N: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        let n = N.with(|c| {
            c.set(c.get() + 1);
            c.get()
        });
        if n % 2 == 0 {
            self.refresh();
            return true;
        }
        false
    }
}
