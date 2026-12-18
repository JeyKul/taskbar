//! Shader backdrop client (protocol: common::backdrop). tb-compositor draws the blurred
//! backdrop with our pixels on top into a composition surface; we only show that surface
//! with DirectComposition (no GPU device here) and hand over our pixels after each paint.

use common::backdrop::{self as proto, Attach};
use common::wide;
use std::cell::RefCell;
use std::ptr::{null, null_mut};
use windows::Win32::Foundation::{HANDLE as WHANDLE, HWND as WHWND};
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionTarget, IDCompositionVisual2};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::{OpenProcess, RegisterWaitForSingleObject, UnregisterWait, INFINITE, PROCESS_SYNCHRONIZE, WT_EXECUTEONLYONCE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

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
            PostMessageW(self.comp, proto::WM_DETACH, self.h as usize, 0);
            SetWindowDisplayAffinity(self.h, 0);
        }
    }
}

thread_local! {
    static CL: RefCell<Option<Client>> = const { RefCell::new(None) };
}

fn section(h: HWND, gen: u32, w: u32, hh: u32) -> Option<Section> {
    let name = wide(&proto::mapping_name(h as u64, gen));
    let size = w as u64 * hh as u64 * 4;
    unsafe {
        let map = CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, (size >> 32) as u32, size as u32, name.as_ptr());
        if map.is_null() {
            return None;
        }
        let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, size as usize);
        if view.Value.is_null() {
            CloseHandle(map);
            return None;
        }
        Some(Section { gen, w, h: hh, map, view })
    }
}

fn request(comp: HWND, kind: usize, a: &Attach) -> isize {
    let cd = COPYDATASTRUCT { dwData: kind, cbData: std::mem::size_of::<Attach>() as u32, lpData: a as *const Attach as _ };
    let mut r = 0usize;
    let ok = unsafe { SendMessageTimeoutW(comp, WM_COPYDATA, 0, &cd as *const _ as isize, SMTO_ABORTIFHUNG, 3000, &mut r) };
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
    Attach { version: proto::VERSION, hwnd: h as u64, w: s.w, h: s.h, gen: s.gen, dark: dark as u32, shader: name }
}

/// The running compositor, started from our own folder if needed (waits up to 3 s).
fn compositor() -> HWND {
    let c = proto::find();
    if !c.is_null() {
        return c;
    }
    let Ok(me) = std::env::current_exe() else { return null_mut() };
    let exe = me.with_file_name("tb-compositor.exe");
    if std::process::Command::new(&exe).spawn().is_err() {
        common::log::write(format_args!("backdrop: cannot start {}", exe.display()));
        return null_mut();
    }
    // One-time start-up wait for its window (bounded; not a loop over the app's life).
    for _ in 0..120 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        let c = proto::find();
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
    stop();
    if !proto::valid_shader(shader) {
        return false;
    }
    let mut rc = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut rc) };
    let (w, hh) = ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32);
    let comp = compositor();
    if comp.is_null() {
        return false;
    }
    let Some(sec) = section(h, 1, w, hh) else { return false };
    let surface = request(comp, proto::CD_ATTACH, &attach_msg(h, &sec, dark, shader));
    if surface == 0 {
        common::log::write(format_args!("backdrop: compositor refused"));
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
            common::log::write(format_args!("backdrop: {e}"));
            unsafe {
                CloseHandle(surface);
                PostMessageW(comp, proto::WM_DETACH, h as usize, 0);
            }
            return false;
        }
    };
    unsafe {
        // Our window must not be in the picture it is drawn from.
        SetWindowDisplayAffinity(h, 0x11 /* WDA_EXCLUDEFROMCAPTURE */);
        let mut pid = 0;
        GetWindowThreadProcessId(comp, &mut pid);
        let proc = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        let mut wait: HANDLE = null_mut();
        if !proc.is_null() {
            RegisterWaitForSingleObject(&mut wait, proc, Some(lost), h as _, INFINITE, WT_EXECUTEONLYONCE);
        }
        CL.with(|c| {
            *c.borrow_mut() = Some(Client { h, comp, sec, _dcomp: dcomp, _target: target, _visual: visual, surface, proc, wait, dark, shader: shader.to_string() })
        });
    }
    true
}

pub fn stop() {
    CL.with(|c| c.borrow_mut().take());
}

pub fn active() -> bool {
    CL.with(|c| c.borrow().is_some())
}

/// Our painted window (premultiplied BGRA, top-down) to the compositor. False = failed:
/// the backdrop is stopped and the caller shows the pixels itself.
pub fn present_content(bits: *const u32, w: u32, hh: u32) -> bool {
    let ok = CL.with(|c| {
        let mut b = c.borrow_mut();
        let Some(cl) = b.as_mut() else { return false };
        if (cl.sec.w, cl.sec.h) != (w, hh) {
            let Some(s) = section(cl.h, cl.sec.gen + 1, w, hh) else { return false };
            if request(cl.comp, proto::CD_RESIZE, &attach_msg(cl.h, &s, cl.dark, &cl.shader)) == 0 {
                return false;
            }
            cl.sec = s;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bits as *const u8, cl.sec.view.Value as *mut u8, (w * hh * 4) as usize);
            PostMessageW(cl.comp, proto::WM_CONTENT, cl.h as usize, 0) != 0
        }
    });
    if !ok && active() {
        stop();
    }
    ok
}

pub fn dump() {
    CL.with(|c| {
        if let Some(cl) = c.borrow().as_ref() {
            unsafe { PostMessageW(cl.comp, proto::WM_DUMP, cl.h as usize, 0) };
        }
    });
}
