//! Bluetooth & devices: Bluetooth, Mouse, Keyboard.

use super::{exec, msg, spi_get, spi_set, spi_set_pv, Act, Go, Page};
use crate::ui::*;
use common::bt;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------- Bluetooth

type Found = Arc<Mutex<(bool, Option<Vec<bt::Dev>>)>>;

pub struct Bluetooth {
    on: bool,
    devs: Vec<bt::Dev>,
    found: Found,
    last: Instant,
}

/// Search nearby on a short-lived thread; the page picks the result up.
fn scan(found: &Found) {
    {
        let mut g = found.lock().unwrap();
        if g.0 {
            return;
        }
        g.0 = true;
    }
    let f = found.clone();
    std::thread::spawn(move || {
        let v = bt::devices(true);
        *f.lock().unwrap() = (false, Some(v));
        crate::poke();
    });
}

impl Bluetooth {
    pub fn new() -> Self {
        let on = bt::radio();
        let found: Found = Default::default();
        if on {
            scan(&found);
        }
        Bluetooth {
            on,
            devs: bt::devices(false),
            found,
            last: Instant::now(),
        }
    }
    fn scanning(&self) -> bool {
        self.found.lock().map(|g| g.0).unwrap_or(false)
    }
}

impl Page for Bluetooth {
    fn rows(&mut self) -> Vec<Row> {
        if let Some(v) = self.found.lock().ok().and_then(|mut g| g.1.take()) {
            self.devs = v;
        }
        let mut r = vec![if self.on {
            card(
                1,
                '\u{E702}',
                "Bluetooth",
                "On",
                Ctl::Button("Add device".into()),
            )
        } else {
            card(
                2,
                '\u{E702}',
                "Bluetooth",
                "Off or no adapter - turn it on in Windows Settings",
                Ctl::Ext,
            )
        }];
        let paired: Vec<usize> = (0..self.devs.len())
            .filter(|&i| self.devs[i].paired)
            .collect();
        let near: Vec<usize> = (0..self.devs.len())
            .filter(|&i| !self.devs[i].paired)
            .collect();
        r.push(head("Your devices"));
        if paired.is_empty() {
            r.push(note("No paired devices."));
        }
        for i in paired {
            let d = &self.devs[i];
            r.push(card(
                100 + i as u32,
                bt::glyph(d.major),
                d.name.clone(),
                if d.connected { "Connected" } else { "Paired" },
                Ctl::Button("Remove".into()),
            ));
        }
        if self.on {
            let scanning = self.scanning();
            r.push(head(if scanning {
                "Nearby  -  searching..."
            } else {
                "Nearby"
            }));
            if near.is_empty() {
                r.push(note(if scanning {
                    "Looking for devices in pairing mode..."
                } else {
                    "Nothing found. Put the device in pairing mode; it shows up here."
                }));
            }
            for i in near {
                let d = &self.devs[i];
                r.push(card(
                    100 + i as u32,
                    bt::glyph(d.major),
                    d.name.clone(),
                    "Ready to pair",
                    Ctl::Button("Pair".into()),
                ));
            }
        }
        r.push(head("Related"));
        r.push(card(
            3,
            '\u{E8A7}',
            "Send or receive files via Bluetooth",
            "",
            Ctl::Ext,
        ));
        r.push(card(4, '\u{E772}', "Devices and printers", "", Ctl::Ext));
        r.push(card(
            2,
            '\u{E713}',
            "More Bluetooth settings",
            "Opens Windows Settings",
            Ctl::Ext,
        ));
        r
    }

    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match id {
            1 => exec("DevicePairingWizard.exe"),
            2 => exec("ms-settings:bluetooth"),
            3 => exec("fsquirt.exe"),
            4 => exec("shell:::{A8A91A66-3A7D-4424-8D24-04E180695C7A}"),
            k if k >= 100 && matches!(a, Act::Click) => {
                let Some(d) = self.devs.get((k - 100) as usize).cloned() else {
                    return Go::None;
                };
                if d.paired {
                    if msg(
                        h,
                        &format!("Remove \"{}\"? You can pair it again later.", d.name),
                        MB_YESNO | MB_ICONQUESTION,
                    ) == IDYES
                    {
                        if !bt::remove(d.addr) {
                            msg(h, "Could not remove the device.", MB_ICONWARNING);
                        }
                        self.devs = bt::devices(false);
                        return Go::Refresh;
                    }
                } else {
                    let f = self.found.clone();
                    bt::pair(d.addr, move |_| {
                        if let Ok(mut g) = f.lock() {
                            g.1 = Some(bt::devices(false));
                        }
                        crate::poke();
                    });
                }
            }
            _ => {}
        }
        Go::None
    }

    fn ticks(&self) -> bool {
        self.on
    }
    fn tick(&mut self) -> bool {
        // A fresh search every 15 s while the page is open; none otherwise.
        if self.last.elapsed().as_secs() >= 15 && !self.scanning() {
            self.last = Instant::now();
            scan(&self.found);
            return true;
        }
        false
    }
}

// ---------------------------------------------------------------- Mouse

const SPI_GETMOUSEWHEELROUTING: u32 = 0x201C;
const SPI_SETMOUSEWHEELROUTING: u32 = 0x201D;
const LINES: [u32; 13] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 15, 20, u32::MAX];

pub struct Mouse {
    speed: u32,
    dbl: u32,
}

impl Mouse {
    pub fn new() -> Self {
        Mouse {
            speed: spi_get(SPI_GETMOUSESPEED).clamp(1, 20),
            dbl: unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() },
        }
    }
}

fn mouse_accel() -> bool {
    let mut m = [0i32; 3];
    unsafe { SystemParametersInfoW(SPI_GETMOUSE, 0, m.as_mut_ptr() as _, 0) };
    m[2] != 0
}

impl Page for Mouse {
    fn rows(&mut self) -> Vec<Row> {
        let swap = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let lines = spi_get(SPI_GETWHEELSCROLLLINES);
        let mut opts: Vec<String> = LINES
            .iter()
            .map(|&l| {
                if l == u32::MAX {
                    "One screen at a time".into()
                } else {
                    l.to_string()
                }
            })
            .collect();
        let sel = LINES.iter().position(|&l| l == lines).unwrap_or_else(|| {
            opts.push(lines.to_string());
            opts.len() - 1
        });
        let sp = (self.speed - 1) as f32 / 19.0;
        let dv = (900.0 - self.dbl as f32) / 700.0;
        vec![
            card(
                1,
                '\u{E962}',
                "Primary mouse button",
                "",
                Ctl::Choice(vec!["Left".into(), "Right".into()], swap as usize),
            ),
            card(
                2,
                '\u{E7C9}',
                "Mouse pointer speed",
                "",
                Ctl::Slider(sp, self.speed.to_string()),
            ),
            card(
                3,
                '\u{E7C9}',
                "Enhance pointer precision",
                "Pointer moves further when you move the mouse fast",
                Ctl::Toggle(mouse_accel()),
            ),
            head("Scrolling"),
            card(
                4,
                '\u{EC8F}',
                "Lines to scroll at a time",
                "",
                Ctl::Choice(opts, sel),
            ),
            card(
                5,
                '\u{EC8F}',
                "Scroll inactive windows when hovering over them",
                "",
                Ctl::Toggle(spi_get(SPI_GETMOUSEWHEELROUTING) == 2),
            ),
            card(
                6,
                '\u{E962}',
                "Double-click speed",
                "Slower to the left, faster to the right",
                Ctl::Slider(dv.clamp(0.0, 1.0), format!("{} ms", self.dbl)),
            ),
            head("Related"),
            card(
                7,
                '\u{E713}',
                "Additional mouse settings",
                "Pointers, pointer trails, wheel",
                Ctl::Ext,
            ),
            card(
                8,
                '\u{E7C9}',
                "Mouse pointer size and color",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
        ]
    }

    fn act(&mut self, id: u32, a: Act, _h: HWND) -> Go {
        match (id, a) {
            (1, Act::Choose(i)) => unsafe {
                windows_sys::Win32::UI::Input::KeyboardAndMouse::SwapMouseButton((i == 1) as i32);
                spi_set(SPI_SETMOUSEBUTTONSWAP, (i == 1) as u32);
            },
            (2, Act::Slide(v, done)) => {
                self.speed = 1 + (v * 19.0).round() as u32;
                if done {
                    spi_set_pv(SPI_SETMOUSESPEED, self.speed as usize);
                }
            }
            (3, Act::Toggle(on)) => {
                let mut m: [i32; 3] = if on { [6, 10, 1] } else { [0, 0, 0] };
                spi_set_pv(SPI_SETMOUSE, m.as_mut_ptr() as usize);
            }
            (4, Act::Choose(i)) => {
                if let Some(&l) = LINES.get(i) {
                    spi_set(SPI_SETWHEELSCROLLLINES, l);
                }
            }
            (5, Act::Toggle(on)) => {
                spi_set_pv(SPI_SETMOUSEWHEELROUTING, if on { 2 } else { 0 });
            }
            (6, Act::Slide(v, done)) => {
                self.dbl = (900.0 - v * 700.0).round() as u32;
                if done {
                    spi_set(SPI_SETDOUBLECLICKTIME, self.dbl);
                }
            }
            (7, _) => exec("main.cpl"),
            (8, _) => exec("ms-settings:easeofaccess-mousepointer"),
            _ => return Go::None,
        }
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Keyboard

pub struct Keyboard {
    delay: u32,
    rate: u32,
    blink: u32,
}

impl Keyboard {
    pub fn new() -> Self {
        Keyboard {
            delay: spi_get(SPI_GETKEYBOARDDELAY).min(3),
            rate: spi_get(SPI_GETKEYBOARDSPEED).min(31),
            blink: unsafe { GetCaretBlinkTime() },
        }
    }
}

impl Page for Keyboard {
    fn rows(&mut self) -> Vec<Row> {
        let blink = if self.blink == u32::MAX {
            1200
        } else {
            self.blink.clamp(200, 1200)
        };
        let delays = ["Short", "Medium short", "Medium long", "Long"];
        vec![
            head("Character repeat"),
            card(
                1,
                '\u{E765}',
                "Repeat delay",
                "Time before a held key starts repeating",
                Ctl::Slider(self.delay as f32 / 3.0, delays[self.delay as usize].into()),
            ),
            card(
                2,
                '\u{E765}',
                "Repeat rate",
                "How fast a held key repeats",
                Ctl::Slider(self.rate as f32 / 31.0, self.rate.to_string()),
            ),
            head("Text cursor"),
            card(
                3,
                '\u{E8D2}',
                "Cursor blink rate",
                "Slower to the left, faster to the right",
                Ctl::Slider((1200 - blink) as f32 / 1000.0, format!("{blink} ms")),
            ),
            card(
                4,
                '\u{E8D2}',
                "Underline access keys",
                "Shows the shortcut letters in menus and dialogs",
                Ctl::Toggle(spi_get(SPI_GETKEYBOARDCUES) != 0),
            ),
            head("Related"),
            card(
                5,
                '\u{E8D3}',
                "Languages and keyboard layouts",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
            card(
                6,
                '\u{E8D3}',
                "Typing (autocorrect, suggestions)",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
            card(7, '\u{E713}', "Classic keyboard settings", "", Ctl::Ext),
        ]
    }

    fn act(&mut self, id: u32, a: Act, _h: HWND) -> Go {
        match (id, a) {
            (1, Act::Slide(v, done)) => {
                self.delay = (v * 3.0).round() as u32;
                if done {
                    spi_set(SPI_SETKEYBOARDDELAY, self.delay);
                }
            }
            (2, Act::Slide(v, done)) => {
                self.rate = (v * 31.0).round() as u32;
                if done {
                    spi_set(SPI_SETKEYBOARDSPEED, self.rate);
                }
            }
            (3, Act::Slide(v, done)) => {
                self.blink = (1200.0 - v * 1000.0).round() as u32;
                if done {
                    unsafe { SetCaretBlinkTime(self.blink) };
                    common::reg::set_sz(
                        windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
                        r"Control Panel\Desktop",
                        "CursorBlinkRate",
                        &self.blink.to_string(),
                    );
                }
            }
            (4, Act::Toggle(on)) => {
                spi_set_pv(SPI_SETKEYBOARDCUES, on as usize);
            }
            (5, _) => exec("ms-settings:regionlanguage"),
            (6, _) => exec("ms-settings:typing"),
            (7, _) => exec("control.exe main.cpl @1"),
            _ => return Go::None,
        }
        Go::Refresh
    }
}
