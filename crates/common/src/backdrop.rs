//! Shader backdrop protocol between apps and tb-compositor.
//!
//! The compositor owns a message-only window (`CLASS`). An app window registers with
//! WM_COPYDATA (`CD_ATTACH`, an `Attach`), after creating a shared-memory section
//! (`mapping_name`) of w * h premultiplied BGRA pixels (top-down). The reply is a
//! composition surface handle already duplicated into the app; the app shows it with
//! DirectComposition and needs no GPU device itself. After each paint the app copies its
//! pixels into the section and posts `WM_CONTENT`. New size = new section (`gen` + 1) and
//! `CD_RESIZE`. The compositor follows window moves itself (WinEvent hook).

use crate::wide;
use std::cell::RefCell;
use std::ptr::{null, null_mut};
use windows::Win32::Foundation::{HANDLE as WHANDLE, HWND as WHWND};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionTarget,
    IDCompositionVisual2,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, RegisterWaitForSingleObject, UnregisterWait, INFINITE, PROCESS_SYNCHRONIZE,
    WT_EXECUTEONLYONCE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const CLASS: &str = "TbCompositor";
pub const VERSION: u32 = 1;
/// WM_COPYDATA dwData values.
pub const CD_ATTACH: usize = 0x7442_0001;
pub const CD_RESIZE: usize = 0x7442_0002;
/// wParam = app window: new pixels in its section.
pub const WM_CONTENT: u32 = WM_APP + 1;
/// wParam = app window: stop drawing for it.
pub const WM_DETACH: u32 = WM_APP + 2;
/// wParam = app window: test aid, writes `<data>\logs\backdrop.bmp`.
pub const WM_DUMP: u32 = WM_APP + 9;
/// Largest accepted side (px).
pub const MAX_SIDE: u32 = 16384;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Attach {
    pub version: u32,
    pub hwnd: u64,
    pub w: u32,
    pub h: u32,
    pub gen: u32,
    pub dark: u32,
    /// Shader name, NUL padded: "aero", "liquid" or `<data>\shaders\<name>.hlsl`.
    pub shader: [u16; 32],
}

pub fn mapping_name(hwnd: u64, gen: u32) -> String {
    format!(r"Local\Taskbar.backdrop.{hwnd:x}.{gen}")
}

/// The running compositor's window, or null.
pub fn find() -> HWND {
    let c = wide(CLASS);
    unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), c.as_ptr(), null()) }
}

/// Shader names are file names: letters, digits, '-' and '_' only.
pub fn valid_shader(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 32
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

// ---- App side ----

/// The compositor went away: back to DWM glass.
pub const WM_BACKDROP_LOST: u32 = WM_APP + 20;
/// Test aid: ask the compositor for `<data>\logs\backdrop.bmp` (screenshots cannot show
/// this window: it is excluded from capture).
pub const WM_BACKDROP_DUMP: u32 = WM_APP + 21;

struct Section {
    gen: u32,
    w: u32,
    h: u32,
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

impl Drop for Section {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.map);
        }
    }
}

struct Client {
    h: HWND,
    comp: HWND,
    sec: Section,
    _dcomp: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual2,
    surface: HANDLE,
    proc: HANDLE,
    wait: HANDLE,
    dark: bool,
    shader: String,
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            if !self.wait.is_null() {
                UnregisterWait(self.wait);
            }
            if !self.proc.is_null() {
                CloseHandle(self.proc);
            }
            CloseHandle(self.surface);
            PostMessageW(self.comp, WM_DETACH, self.h as usize, 0);
            SetWindowDisplayAffinity(self.h, 0);
        }
    }
}

thread_local! {
    /// This thread's windows with a backdrop.
    static CL: RefCell<Vec<Client>> = const { RefCell::new(Vec::new()) };
}

fn section(h: HWND, gen: u32, w: u32, hh: u32) -> Option<Section> {
    let name = wide(&mapping_name(h as u64, gen));
    let size = w as u64 * hh as u64 * 4;
    unsafe {
        let map = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            null(),
            PAGE_READWRITE,
            (size >> 32) as u32,
            size as u32,
            name.as_ptr(),
        );
        if map.is_null() {
            return None;
        }
        let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, size as usize);
        if view.Value.is_null() {
            CloseHandle(map);
            return None;
        }
        Some(Section {
            gen,
            w,
            h: hh,
            map,
            view,
        })
    }
}

fn request(comp: HWND, kind: usize, a: &Attach) -> isize {
    let cd = COPYDATASTRUCT {
        dwData: kind,
        cbData: std::mem::size_of::<Attach>() as u32,
        lpData: a as *const Attach as _,
    };
    let mut r = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            comp,
            WM_COPYDATA,
            0,
            &cd as *const _ as isize,
            SMTO_ABORTIFHUNG,
            3000,
            &mut r,
        )
    };
    if ok == 0 {
        0
    } else {
        r as isize
    }
}

fn attach_msg(h: HWND, s: &Section, dark: bool, shader: &str) -> Attach {
    let mut name = [0u16; 32];
    for (d, c) in name.iter_mut().zip(shader.encode_utf16().take(31)) {
        *d = c;
    }
    Attach {
        version: VERSION,
        hwnd: h as u64,
        w: s.w,
        h: s.h,
        gen: s.gen,
        dark: dark as u32,
        shader: name,
    }
}

/// The running compositor, started from our own folder if needed (waits up to 3 s).
fn compositor() -> HWND {
    let c = find();
    if !c.is_null() {
        return c;
    }
    let Ok(me) = std::env::current_exe() else {
        return null_mut();
    };
    let exe = me.with_file_name("tb-compositor.exe");
    if std::process::Command::new(&exe).spawn().is_err() {
        crate::log::write(format_args!("backdrop: cannot start {}", exe.display()));
        return null_mut();
    }
    // One-time start-up wait for its window (bounded; not a loop over the app's life).
    for _ in 0..120 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        let c = find();
        if !c.is_null() {
            return c;
        }
    }
    null_mut()
}

unsafe extern "system" fn lost(ctx: *mut core::ffi::c_void, _timeout: u8) {
    PostMessageW(ctx as HWND, WM_BACKDROP_LOST, 0, 0);
}

/// Start the backdrop for `h`. False = not available: use DWM glass.
pub fn start(h: HWND, shader: &str, dark: bool) -> bool {
    stop(h);
    if !valid_shader(shader) {
        return false;
    }
    let mut rc = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut rc) };
    let (w, hh) = (
        (rc.right - rc.left).max(1) as u32,
        (rc.bottom - rc.top).max(1) as u32,
    );
    let comp = compositor();
    if comp.is_null() {
        return false;
    }
    let Some(sec) = section(h, 1, w, hh) else {
        return false;
    };
    let surface = request(comp, CD_ATTACH, &attach_msg(h, &sec, dark, shader));
    if surface == 0 {
        crate::log::write(format_args!("backdrop: compositor refused"));
        return false;
    }
    let surface = surface as HANDLE;
    let shown = unsafe {
        (|| -> windows::core::Result<(IDCompositionDesktopDevice, IDCompositionTarget, IDCompositionVisual2)> {
            let d: IDCompositionDesktopDevice = DCompositionCreateDevice2(None)?;
            let t = d.CreateTargetForHwnd(WHWND(h), false)?; // not topmost: child windows stay above
            let v = d.CreateVisual()?;
            let s = d.CreateSurfaceFromHandle(WHANDLE(surface))?;
            v.SetContent(&s)?;
            t.SetRoot(&v)?;
            d.Commit()?;
            Ok((d, t, v))
        })()
    };
    let (dcomp, target, visual) = match shown {
        Ok(x) => x,
        Err(e) => {
            crate::log::write(format_args!("backdrop: {e}"));
            unsafe {
                CloseHandle(surface);
                PostMessageW(comp, WM_DETACH, h as usize, 0);
            }
            return false;
        }
    };
    unsafe {
        // Whole-screen mode: our window must not be in the picture it is drawn from (this also
        // hides it from screenshots). The other modes never capture it, so screenshots see it.
        SetWindowDisplayAffinity(
            h,
            if crate::look::screen_backdrop() {
                0x11 /* WDA_EXCLUDEFROMCAPTURE */
            } else {
                0
            },
        );
        let mut pid = 0;
        GetWindowThreadProcessId(comp, &mut pid);
        let proc = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        let mut wait: HANDLE = null_mut();
        if !proc.is_null() {
            RegisterWaitForSingleObject(
                &mut wait,
                proc,
                Some(lost),
                h as _,
                INFINITE,
                WT_EXECUTEONLYONCE,
            );
        }
        CL.with(|c| {
            c.borrow_mut().push(Client {
                h,
                comp,
                sec,
                _dcomp: dcomp,
                _target: target,
                _visual: visual,
                surface,
                proc,
                wait,
                dark,
                shader: shader.to_string(),
            })
        });
    }
    true
}

/// Back to normal drawing for h (also on WM_BACKDROP_LOST and WM_DESTROY).
pub fn stop(h: HWND) {
    let gone = CL.with(|c| {
        let mut v = c.borrow_mut();
        v.iter().position(|x| x.h == h).map(|i| v.remove(i))
    });
    drop(gone); // outside the borrow: Drop posts and resets affinity
}

pub fn active(h: HWND) -> bool {
    CL.with(|c| c.borrow().iter().any(|x| x.h == h))
}

/// Our painted window (premultiplied BGRA, top-down) to the compositor. False = failed:
/// the backdrop is stopped and the caller shows the pixels itself.
pub fn present_content(h: HWND, bits: *const u32, w: u32, hh: u32) -> bool {
    let ok = CL.with(|c| {
        let mut b = c.borrow_mut();
        let Some(cl) = b.iter_mut().find(|x| x.h == h) else {
            return false;
        };
        if (cl.sec.w, cl.sec.h) != (w, hh) {
            let Some(s) = section(cl.h, cl.sec.gen + 1, w, hh) else {
                return false;
            };
            if request(
                cl.comp,
                CD_RESIZE,
                &attach_msg(cl.h, &s, cl.dark, &cl.shader),
            ) == 0
            {
                return false;
            }
            cl.sec = s;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                bits as *const u8,
                cl.sec.view.Value as *mut u8,
                (w * hh * 4) as usize,
            );
            PostMessageW(cl.comp, WM_CONTENT, cl.h as usize, 0) != 0
        }
    });
    if !ok && active(h) {
        stop(h);
    }
    ok
}

pub fn dump(h: HWND) {
    CL.with(|c| {
        if let Some(cl) = c.borrow().iter().find(|x| x.h == h) {
            unsafe { PostMessageW(cl.comp, WM_DUMP, cl.h as usize, 0) };
        }
    });
}
