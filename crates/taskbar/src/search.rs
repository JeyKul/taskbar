//! File search for the Start menu. First the Windows Search index (a `search-ms:`
//! shell query, the same one Explorer's search box runs), then, if the index gives
//! nothing (service off, location not indexed), a time-boxed walk of the user's folders.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};

fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
            o.push(b as char);
        } else {
            o += &format!("%{b:02X}");
        }
    }
    o
}

/// Windows Search index. None = the query could not run at all.
pub fn indexed(q: &str, scope: &Path, max: usize) -> Option<Vec<PathBuf>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uri = format!(
            "search-ms:query={}&crumb=location:{}",
            enc(q),
            enc(&scope.to_string_lossy())
        );
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(uri), None).ok()?;
        let en: IEnumShellItems = item.BindToHandler(None, &BHID_EnumItems).ok()?;
        let mut out = Vec::new();
        while out.len() < max {
            let mut arr = [None];
            let mut n = 0u32;
            if en.Next(&mut arr, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(it) = arr[0].take() else { break };
            if let Ok(p) = it.GetDisplayName(SIGDN_FILESYSPATH) {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                if !s.is_empty() {
                    out.push(PathBuf::from(s));
                }
            }
        }
        Some(out)
    }
}

/// Breadth-first name search under `root`, bounded by `budget`.
pub fn walk(q: &str, root: &Path, max: usize, budget: Duration) -> Vec<PathBuf> {
    let words: Vec<String> = q
        .to_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect();
    let t0 = Instant::now();
    let mut out = Vec::new();
    let mut queue = VecDeque::from([root.to_path_buf()]);
    while let Some(d) = queue.pop_front() {
        if t0.elapsed() > budget {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let low = name.to_lowercase();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir()
                && !ft.is_symlink()
                && !name.starts_with('.')
                && !["appdata", "node_modules", "target"].contains(&low.as_str())
            {
                queue.push_back(e.path());
            }
            if words.iter().all(|w| low.contains(w)) {
                out.push(e.path());
                if out.len() >= max {
                    return out;
                }
            }
        }
    }
    out
}

/// Files and folders matching `q` in the user's profile.
pub fn files(q: &str, max: usize) -> Vec<PathBuf> {
    let root = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Users"));
    // tb-search (whole drives, milliseconds) when it runs. Programs have their own
    // section, so the user's own files come first, then the rest of the drives.
    if let Some(v) = common::search::query(q, max * 4, false) {
        let home = root.to_string_lossy().to_lowercase();
        let (mut mine, rest): (Vec<PathBuf>, Vec<PathBuf>) = v
            .into_iter()
            .map(|p| PathBuf::from(p.trim_end_matches('\\')))
            .partition(|p| p.to_string_lossy().to_lowercase().starts_with(&home));
        mine.extend(rest);
        mine.truncate(max);
        return mine;
    }
    // Windows Search can take seconds (or hang) while it is still building its index,
    // e.g. right after a clean install: give it a short time, then walk the folders.
    let (tx, rx) = std::sync::mpsc::channel();
    let (q2, root2) = (q.to_string(), root.clone());
    std::thread::spawn(move || {
        let _ = tx.send(indexed(&q2, &root2, max));
    });
    match rx.recv_timeout(Duration::from_millis(700)) {
        Ok(Some(v)) if !v.is_empty() => v,
        _ => walk(q, &root, max, Duration::from_millis(400)),
    }
}
