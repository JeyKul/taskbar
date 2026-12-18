//! File actions: open, clipboard (CF_HDROP + Preferred DropEffect, interoperable with
//! Explorer), copy/move/delete through tb-fileops, rename, new folder, properties.

use common::wide;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_COPY_ALLOWED};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Shell::{
    DragQueryFileW, ShellExecuteExW, DROPFILES, HDROP, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONWARNING, MB_YESNO, SW_SHOWNORMAL,
};

const CF_HDROP: u32 = 15;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

/// Default verb (open / run) with the folder as working directory.
pub fn open(h: HWND, p: &Path) {
    verb(h, p, None);
}

pub fn properties(h: HWND, p: &Path) {
    verb(h, p, Some("properties"));
}

fn verb(h: HWND, p: &Path, v: Option<&str>) {
    if v.is_none() {
        // Opening runs in a helper process: a slow handler never freezes our window.
        // (Properties stays here: its sheet lives in the calling process.)
        let dir = p.parent().map(|d| d.to_string_lossy().into_owned());
        common::shell::exec(&p.to_string_lossy(), "", None, dir.as_deref());
        return;
    }
    let f = wide(&p.to_string_lossy());
    let dir = p.parent().map(|d| wide(&d.to_string_lossy()));
    let vw = v.map(wide);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = if v.is_some() {
        SEE_MASK_INVOKEIDLIST
    } else {
        0
    };
    sei.hwnd = h;
    sei.lpVerb = vw.as_ref().map_or(null(), |v| v.as_ptr());
    sei.lpFile = f.as_ptr();
    sei.lpDirectory = dir.as_ref().map_or(null(), |d| d.as_ptr());
    sei.nShow = SW_SHOWNORMAL as i32;
    unsafe { ShellExecuteExW(&mut sei) };
}

fn drop_effect_format() -> u32 {
    let n = wide("Preferred DropEffect");
    unsafe { RegisterClipboardFormatW(n.as_ptr()) }
}

/// Paths we cut, with the clipboard sequence number of that cut: shown dimmed until the
/// clipboard changes (paste, or anything else copied anywhere).
static CUT: std::sync::Mutex<(u32, Vec<PathBuf>)> = std::sync::Mutex::new((0, Vec::new()));

/// True when `p` is one of the cut items still on the clipboard.
pub fn is_cut(p: &Path) -> bool {
    let Ok(mut g) = CUT.lock() else { return false };
    if g.1.is_empty() {
        return false;
    }
    if g.0 != unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() } {
        g.1.clear();
        return false;
    }
    g.1.iter().any(|c| c == p)
}

/// Any cut items pending (cheap check before building paths).
pub fn cut_pending() -> bool {
    CUT.lock().map(|g| !g.1.is_empty()).unwrap_or(false)
}

/// Put paths on the clipboard; `cut` marks them for move on paste.
pub fn set_clipboard(h: HWND, paths: &[PathBuf], cut: bool) {
    if paths.is_empty() {
        return;
    }
    let mut list: Vec<u16> = Vec::new();
    for p in paths {
        list.extend(p.to_string_lossy().encode_utf16());
        list.push(0);
    }
    list.push(0);
    let head = std::mem::size_of::<DROPFILES>();
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, head + list.len() * 2);
        if g.is_null() {
            return;
        }
        let m = GlobalLock(g) as *mut u8;
        let df = DROPFILES {
            pFiles: head as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: 0,
            fWide: 1,
        };
        std::ptr::copy_nonoverlapping(&df as *const DROPFILES as *const u8, m, head);
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, m.add(head), list.len() * 2);
        GlobalUnlock(g);
        let ge = GlobalAlloc(GMEM_MOVEABLE, 4);
        if !ge.is_null() {
            *(GlobalLock(ge) as *mut u32) = if cut {
                DROPEFFECT_MOVE
            } else {
                DROPEFFECT_COPY
            };
            GlobalUnlock(ge);
        }
        if OpenClipboard(h) != 0 {
            EmptyClipboard();
            SetClipboardData(CF_HDROP, g);
            if !ge.is_null() {
                SetClipboardData(drop_effect_format(), ge);
            }
            CloseClipboard();
            if let Ok(mut g) = CUT.lock() {
                *g = (
                    windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber(),
                    if cut { paths.to_vec() } else { Vec::new() },
                );
            }
        }
    }
}

pub fn can_paste() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
}

/// Paths on the clipboard and whether they were cut.
pub fn get_clipboard(h: HWND) -> Option<(Vec<PathBuf>, bool)> {
    unsafe {
        if OpenClipboard(h) == 0 {
            return None;
        }
        let mut out = Vec::new();
        let d = GetClipboardData(CF_HDROP) as HDROP;
        if !d.is_null() {
            let n = DragQueryFileW(d, u32::MAX, null_mut(), 0);
            for i in 0..n {
                let len = DragQueryFileW(d, i, null_mut(), 0) as usize;
                let mut b = vec![0u16; len + 1];
                DragQueryFileW(d, i, b.as_mut_ptr(), b.len() as u32);
                out.push(PathBuf::from(String::from_utf16_lossy(&b[..len])));
            }
        }
        let mut cut = false;
        let e = GetClipboardData(drop_effect_format());
        if !e.is_null() {
            let p = GlobalLock(e) as *const u32;
            if !p.is_null() {
                cut = *p & DROPEFFECT_MOVE != 0;
                GlobalUnlock(e);
            }
        }
        CloseClipboard();
        if out.is_empty() {
            None
        } else {
            Some((out, cut))
        }
    }
}

fn fileops(args: Vec<String>) {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("tb-fileops.exe")));
    if let Some(exe) = exe {
        let _ = std::process::Command::new(exe).args(args).spawn();
    }
}

/// Copy or move into `dest` with the progress window and conflict prompt.
pub fn transfer(sources: &[PathBuf], dest: &Path, mv: bool) {
    if sources.is_empty() {
        return;
    }
    // Into the folder they came from: a move does nothing, a copy keeps both (like Explorer).
    let here = |p: &PathBuf| {
        p.parent()
            .is_some_and(|d| d.as_os_str().eq_ignore_ascii_case(dest.as_os_str()))
    };
    let (same, other): (Vec<&PathBuf>, Vec<&PathBuf>) = sources.iter().partition(|p| here(p));
    if !same.is_empty() && !mv {
        let mut a = vec!["copy".to_string(), "--ui".into(), "--keep-both".into()];
        a.extend(same.iter().map(|p| p.to_string_lossy().into_owned()));
        a.push(dest.to_string_lossy().into_owned());
        fileops(a);
    }
    if other.is_empty() {
        return;
    }
    let mut a = vec![
        if mv { "move" } else { "copy" }.to_string(),
        "--ui".into(),
        "--ask".into(),
    ];
    a.extend(other.iter().map(|p| p.to_string_lossy().into_owned()));
    a.push(dest.to_string_lossy().into_owned());
    fileops(a);
}

/// Delete to the Recycle Bin, or permanently after a confirmation.
pub fn delete(h: HWND, paths: &[PathBuf], permanent: bool) {
    if paths.is_empty() {
        return;
    }
    if permanent {
        let what = if paths.len() == 1 {
            format!(
                "\"{}\"",
                paths[0]
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            )
        } else {
            format!("these {} items", paths.len())
        };
        let msg = wide(&format!(
            "Are you sure you want to permanently delete {what}?"
        ));
        let title = wide("Delete");
        if unsafe { MessageBoxW(h, msg.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING) }
            != IDYES
        {
            return;
        }
    }
    let mut a = vec![
        if permanent {
            "delete-permanent"
        } else {
            "delete"
        }
        .to_string(),
        "--ui".into(),
    ];
    a.extend(paths.iter().map(|p| p.to_string_lossy().into_owned()));
    fileops(a);
}

/// Rename within the same folder. Err = Win32 error text for the user.
pub fn rename(from: &Path, new_name: &str) -> Result<PathBuf, String> {
    let n = new_name.trim();
    if n.is_empty() || n.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(
            "A file name can't contain any of the following characters:\n\\ / : * ? \" < > |"
                .into(),
        );
    }
    let to = from.with_file_name(n);
    if to == from {
        return Ok(to);
    }
    let (a, b) = (wide(&from.to_string_lossy()), wide(&to.to_string_lossy()));
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_COPY_ALLOWED) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(to)
}

/// Creates "New folder" / "New folder (2)" ... and returns its name.
pub fn new_folder(dir: &Path) -> Option<String> {
    for i in 1..1000 {
        let name = if i == 1 {
            "New folder".to_string()
        } else {
            format!("New folder ({i})")
        };
        match std::fs::create_dir(dir.join(&name)) {
            Ok(()) => return Some(name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}
