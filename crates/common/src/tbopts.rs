//! Taskbar options, shared by tb-taskbar (reads) and tb-settings (writes).
//! Stored as `key=0|1` lines in `taskbar.ini` next to the logs.

/// Registered window message tb-settings posts to `Shell_TrayWnd` after saving.
pub const CHANGED_MSG: &str = "TbTaskbarOptionsChanged";

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Opts {
    /// A taskbar on every display (else only on the main one).
    pub all_displays: bool,
    /// Every open window on every taskbar (else each window on the taskbar of its
    /// display; the main taskbar always shows all).
    pub all_windows: bool,
    /// Pinned programs on every taskbar (else only on the main one).
    pub pins_everywhere: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            all_displays: true,
            all_windows: false,
            pins_everywhere: false,
        }
    }
}

fn file() -> std::path::PathBuf {
    crate::data_dir().join("taskbar.ini")
}

pub fn parse(s: &str) -> Opts {
    let mut o = Opts::default();
    for line in s.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let on = v.trim() == "1";
        match k.trim() {
            "all_displays" => o.all_displays = on,
            "all_windows" => o.all_windows = on,
            "pins_everywhere" => o.pins_everywhere = on,
            _ => {}
        }
    }
    o
}

pub fn load() -> Opts {
    std::fs::read_to_string(file())
        .map(|s| parse(&s))
        .unwrap_or_default()
}

pub fn save(o: &Opts) -> bool {
    let b = |v: bool| if v { 1 } else { 0 };
    let s = format!(
        "all_displays={}\nall_windows={}\npins_everywhere={}\n",
        b(o.all_displays),
        b(o.all_windows),
        b(o.pins_everywhere)
    );
    let _ = std::fs::create_dir_all(crate::data_dir());
    std::fs::write(file(), s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        assert_eq!(parse(""), Opts::default());
        let o = parse("all_displays=0\nall_windows=1\npins_everywhere=1\njunk\n");
        assert_eq!(
            o,
            Opts {
                all_displays: false,
                all_windows: true,
                pins_everywhere: true
            }
        );
    }
}
