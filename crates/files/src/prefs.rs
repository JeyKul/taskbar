//! Files settings, kept in `%LOCALAPPDATA%\Taskbar\files.ini` (one `key=value` per
//! line; `fav=` and `place=` repeat). Read once per process, saved on every change.

use std::cell::RefCell;
use std::path::PathBuf;

/// A saved network location that is not mounted as a drive letter.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Place {
    pub name: String,
    /// `\\host\share`, `\\host`, or `ftp://[user@]host[:port]/path`.
    pub url: String,
}

#[derive(Clone)]
pub struct Prefs {
    pub show_hidden: bool,
    pub show_ext: bool,
    /// Folder view (list view mode, extra-large icons).
    pub mode: (usize, bool),
    /// Computer view.
    pub cmode: (usize, bool),
    pub favs: Vec<PathBuf>,
    pub places: Vec<Place>,
}

thread_local! {
    static P: RefCell<Option<Prefs>> = const { RefCell::new(None) };
}

fn file() -> PathBuf {
    common::data_dir().join("files.ini")
}

fn defaults() -> Prefs {
    let favs = ["Desktop", "Downloads"]
        .iter()
        .filter_map(|n| std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join(n)))
        .filter(|p| p.is_dir())
        .collect();
    Prefs {
        show_hidden: true,
        show_ext: true,
        mode: (1, false),
        cmode: (4, true),
        favs,
        places: Vec::new(),
    }
}

fn parse(s: &str) -> Prefs {
    let mut p = defaults();
    let mut favs = Vec::new();
    let mut fav_seen = false;
    let mode = |v: &str| -> Option<(usize, bool)> {
        let (a, b) = v.split_once(',')?;
        let m: usize = a.trim().parse().ok()?;
        (m <= 4).then_some((m, b.trim() == "1"))
    };
    for line in s.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "hidden" => p.show_hidden = v == "1",
            "ext" => p.show_ext = v == "1",
            "view" => p.mode = mode(v).unwrap_or(p.mode),
            "cview" => p.cmode = mode(v).unwrap_or(p.cmode),
            "favs" => fav_seen = true,
            "fav" if !v.is_empty() => favs.push(PathBuf::from(v)),
            "place" => {
                if let Some((n, u)) = v.split_once('|') {
                    if !u.is_empty() {
                        p.places.push(Place {
                            name: n.to_string(),
                            url: u.to_string(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    if fav_seen {
        p.favs = favs;
    }
    p
}

fn render(p: &Prefs) -> String {
    let b = |x: bool| if x { "1" } else { "0" };
    let mut s = format!(
        "hidden={}\next={}\nview={},{}\ncview={},{}\nfavs=1\n",
        b(p.show_hidden),
        b(p.show_ext),
        p.mode.0,
        b(p.mode.1),
        p.cmode.0,
        b(p.cmode.1)
    );
    for f in &p.favs {
        s += &format!("fav={}\n", f.display());
    }
    for pl in &p.places {
        s += &format!("place={}|{}\n", pl.name.replace('|', " "), pl.url);
    }
    s
}

pub fn get() -> Prefs {
    P.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| parse(&std::fs::read_to_string(file()).unwrap_or_default()))
            .clone()
    })
}

/// Change and save.
pub fn update(f: impl FnOnce(&mut Prefs)) {
    let mut p = get();
    f(&mut p);
    let _ = std::fs::create_dir_all(common::data_dir());
    let _ = std::fs::write(file(), render(&p));
    P.with(|c| *c.borrow_mut() = Some(p));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let mut p = defaults();
        p.show_ext = false;
        p.mode = (0, true);
        p.favs = vec![PathBuf::from(r"C:\x y")];
        p.places = vec![Place {
            name: "NAS".into(),
            url: r"\\192.168.1.2\share".into(),
        }];
        let q = parse(&render(&p));
        assert!(!q.show_ext && q.show_hidden);
        assert_eq!(q.mode, (0, true));
        assert_eq!(q.favs, p.favs);
        assert_eq!(q.places, p.places);
    }
    #[test]
    fn empty_favs_stay_empty() {
        let mut p = defaults();
        p.favs.clear();
        assert!(parse(&render(&p)).favs.is_empty());
    }
}
