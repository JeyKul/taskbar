//! The real shell context menu for selected items (Open with, Send to, 7-Zip, ...).
//! Copy/Cut/Paste/Delete/Rename are routed to our own handlers so they go through
//! fileops; everything else is invoked by the shell.

use common::wide;
use std::cell::RefCell;
use std::path::PathBuf;
use windows::core::{Interface, PCSTR, PCWSTR, PSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IContextMenu, IContextMenu2, IContextMenu3, IShellFolder, ILFindLastID, ILFree, SHBindToParent, SHParseDisplayName, CMF_CANRENAME,
    CMF_EXTENDEDVERBS, CMF_NORMAL, CMINVOKECOMMANDINFO, GCS_VERBA,
};
use common::shell;
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, InsertMenuW, TrackPopupMenuEx, MF_BYPOSITION, MF_STRING, TPM_RETURNCMD, TPM_RIGHTBUTTON};

// Our own items, above the shell's id range.
const ID_PIN_TB: u32 = 0x8001;
const ID_PIN_SM: u32 = 0x8002;

/// Our own handling for these shell verbs.
pub enum Action {
    None,
    Cut,
    Copy,
    Paste,
    Delete,
    Rename,
}

thread_local! {
    /// Menu being tracked: owner window forwards WM_INITMENUPOPUP etc. here so
    /// submenus such as "Send to" fill in.
    static ACTIVE: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

/// Forward owner-drawn/submenu messages while a shell menu is open. Some(result) if handled.
pub fn handle_msg(m: u32, wp: usize, lp: isize) -> Option<isize> {
    ACTIVE.with(|a| {
        let a = a.borrow();
        let cm = a.as_ref()?;
        unsafe {
            if let Ok(c3) = cm.cast::<IContextMenu3>() {
                let mut r = LRESULT(0);
                if c3.HandleMenuMsg2(m, WPARAM(wp), LPARAM(lp), Some(&mut r)).is_ok() {
                    return Some(r.0);
                }
            } else if let Ok(c2) = cm.cast::<IContextMenu2>() {
                if c2.HandleMenuMsg(m, WPARAM(wp), LPARAM(lp)).is_ok() {
                    return Some(0);
                }
            }
        }
        None
    })
}

struct Pidls(Vec<*mut ITEMIDLIST>);
impl Drop for Pidls {
    fn drop(&mut self) {
        for &p in &self.0 {
            unsafe { ILFree(Some(p as *const ITEMIDLIST)) };
        }
    }
}

/// Shows the menu for `paths` (all in one folder) at screen x, y.
pub fn show(owner: isize, paths: &[PathBuf], x: i32, y: i32, extended: bool) -> Action {
    unsafe { show_inner(HWND(owner as _), paths, x, y, extended) }.unwrap_or(Action::None)
}

unsafe fn show_inner(owner: HWND, paths: &[PathBuf], x: i32, y: i32, extended: bool) -> windows::core::Result<Action> {
    let mut pidls = Pidls(Vec::new());
    for p in paths {
        let w = wide(&p.to_string_lossy());
        let mut pidl = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None)?;
        pidls.0.push(pidl);
    }
    let Some(&first) = pidls.0.first() else { return Ok(Action::None) };
    let folder: IShellFolder = SHBindToParent(first, None)?;
    let children: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|&p| ILFindLastID(p) as *const ITEMIDLIST).collect();
    let cm: IContextMenu = folder.GetUIObjectOf(owner, &children, None)?;
    let menu = CreatePopupMenu()?;
    const FIRST: u32 = 1;
    let flags = CMF_NORMAL | CMF_CANRENAME | if extended { CMF_EXTENDEDVERBS } else { 0 };
    let r = cm.QueryContextMenu(menu, 0, FIRST, 0x7FFF, flags);
    if r.is_err() {
        let _ = DestroyMenu(menu);
        return r.map(|_| Action::None);
    }
    // Pin items (Windows 7 placement: right under Open), for one program or shortcut.
    let pin_target = (paths.len() == 1 && shell::pinnable(&paths[0])).then(|| paths[0].clone());
    let (tb, sm) = (shell::taskbar_pins(), shell::start_pins());
    if let (Some(p), Some(tb), Some(sm)) = (&pin_target, &tb, &sm) {
        let t1 = if shell::is_pinned(tb, p) { "Unpin from taskbar" } else { "Pin to taskbar" };
        let t2 = if shell::is_pinned(sm, p) { "Unpin from Start menu" } else { "Pin to Start menu" };
        let (w1, w2) = (wide(t1), wide(t2));
        let _ = InsertMenuW(menu, 1, MF_BYPOSITION | MF_STRING, ID_PIN_TB as usize, PCWSTR(w1.as_ptr()));
        let _ = InsertMenuW(menu, 2, MF_BYPOSITION | MF_STRING, ID_PIN_SM as usize, PCWSTR(w2.as_ptr()));
    }
    ACTIVE.with(|a| *a.borrow_mut() = Some(cm.clone()));
    let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, owner, None).0 as u32;
    ACTIVE.with(|a| *a.borrow_mut() = None);
    let mut out = Action::None;
    if let (ID_PIN_TB | ID_PIN_SM, Some(p)) = (cmd, &pin_target) {
        if let Some(d) = if cmd == ID_PIN_TB { tb } else { sm } {
            if shell::is_pinned(&d, p) {
                shell::unpin(&d, p);
            } else {
                shell::pin(&d, p);
            }
        }
        let _ = DestroyMenu(menu);
        return Ok(Action::None);
    }
    if cmd >= FIRST && cmd < ID_PIN_TB {
        let id = (cmd - FIRST) as usize;
        let mut verb = [0u8; 64];
        let v = if cm.GetCommandString(id, GCS_VERBA, None, PSTR(verb.as_mut_ptr()), verb.len() as u32).is_ok() {
            let n = verb.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf8_lossy(&verb[..n]).to_ascii_lowercase()
        } else {
            String::new()
        };
        out = match v.as_str() {
            "cut" => Action::Cut,
            "copy" => Action::Copy,
            "paste" => Action::Paste,
            "delete" => Action::Delete,
            "rename" => Action::Rename,
            _ => {
                let ci = CMINVOKECOMMANDINFO {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                    hwnd: owner,
                    lpVerb: PCSTR(id as *const u8), // MAKEINTRESOURCE(id)
                    nShow: 1,                       // SW_SHOWNORMAL
                    ..Default::default()
                };
                let _ = cm.InvokeCommand(&ci);
                Action::None
            }
        };
    }
    let _ = DestroyMenu(menu);
    Ok(out)
}
