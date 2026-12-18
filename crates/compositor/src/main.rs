//! tb-compositor: shader backdrops for our app windows (protocol: common::backdrop).
//!
//! One process for all windows, so only it loads the GPU driver (tens of MB): the apps
//! stay small. Started by the first app that asks; quits 30 s after the last window left.
//! If it dies, the apps notice (process handle) and fall back to DWM glass.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gpu;
mod wall;

use common::backdrop::{self as proto, Attach};
use common::wide;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows::Win32::Foundation::HWND as WHWND;
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_FRAME: u32 = WM_APP + 20; // wParam = monitor
const WM_MOVED: u32 = WM_APP + 21; // wParam = app window
const TIMER_IDLE: usize = 1;
const IDLE_MS: u32 = 30_000;
/// Picks up the GPU's change checks (they take well under a frame).
const TIMER_PROBE: usize = 2;
/// A captured window has a new frame (wParam = that window).
const WM_WINFRAME: u32 = WM_APP + 22;
/// Some other window moved, showed, hid or came to the front.
const WM_OTHER: u32 = WM_APP + 23;
/// Drops window captures no glass window needs any more (a while later: drags come back).
const TIMER_PRUNE: usize = 3;
static OTHER_POSTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Client {
    t: gpu::Target,
    pid: u32,
    gen: u32,
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    mon: HMONITOR,
    /// What was below it at the last draw: (window, frame).
    sig: Vec<(isize, [i32; 4])>,
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                UnmapViewOfFile(self.view);
            }
            if !self.map.is_null() {
                CloseHandle(self.map);
            }
        }
    }
}

struct State {
    h: HWND,
    gpu: Option<gpu::Gpu>,
    clients: Vec<Client>,
    hooks: Vec<(u32, HWINEVENTHOOK)>,
    /// Change checks the GPU has not answered yet: (app window, query).
    pending: Vec<(usize, windows::Win32::Graphics::Direct3D11::ID3D11Query)>,
    /// look.ini compositor_gpu the device was made for.
    pref: String,
    /// Normal mode: hooks telling us about every window's moves.
    ghooks: Vec<HWINEVENTHOOK>,
}

static mut STATE: Option<State> = None;

#[allow(static_mut_refs)]
fn st() -> &'static mut State {
    unsafe { STATE.as_mut().unwrap() }
}

fn main() {
    common::log::init("compositor");
    let Some(_one) = common::single_instance("compositor") else {
        return;
    };
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(-4isize as _); // per-monitor v2: physical px
        let _ = windows::Win32::System::WinRT::RoInitialize(
            windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
        );
        let cls = wide(proto::CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        );
        if h.is_null() {
            common::log::write(format_args!("no window"));
            return;
        }
        // Message-only windows get no broadcasts: a hidden one hears wallpaper and display changes.
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            cls.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        STATE = Some(State {
            h,
            gpu: None,
            clients: Vec::new(),
            hooks: Vec::new(),
            pending: Vec::new(),
            pref: String::new(),
            ghooks: Vec::new(),
        });
        SetTimer(h, TIMER_IDLE, IDLE_MS, None);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&m);
        }
    }
}

fn log_err<T>(what: &str, r: gpu::Result<T>) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(e) => {
            common::log::write(format_args!("{what}: {e}"));
            None
        }
    }
}

/// Validate a request: a real window of the sending process, sane size, known version.
fn read_attach(cd: &COPYDATASTRUCT) -> Option<(Attach, HWND, u32, String)> {
    if cd.cbData as usize != size_of::<Attach>() || cd.lpData.is_null() {
        return None;
    }
    let a = unsafe { std::ptr::read_unaligned(cd.lpData as *const Attach) };
    if a.version != proto::VERSION
        || a.w == 0
        || a.h == 0
        || a.w > proto::MAX_SIDE
        || a.h > proto::MAX_SIDE
    {
        return None;
    }
    let h = a.hwnd as usize as HWND;
    if unsafe { IsWindow(h) } == 0 {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    let n = a
        .shader
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(a.shader.len());
    let shader = String::from_utf16_lossy(&a.shader[..n]);
    if pid == 0 || !proto::valid_shader(&shader) {
        return None;
    }
    Some((a, h, pid, shader))
}

/// Map the app's pixel section (read only). The size check is MapViewOfFile's: a smaller
/// section than w * h * 4 fails.
fn map(hwnd: u64, gen: u32, w: u32, h: u32) -> Option<(HANDLE, MEMORY_MAPPED_VIEW_ADDRESS)> {
    let name = wide(&proto::mapping_name(hwnd, gen));
    unsafe {
        let m = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
        if m.is_null() {
            return None;
        }
        let v = MapViewOfFile(m, FILE_MAP_READ, 0, 0, (w as usize) * (h as usize) * 4);
        if v.Value.is_null() {
            CloseHandle(m);
            return None;
        }
        Some((m, v))
    }
}

unsafe extern "system" fn on_move(
    _: HWINEVENTHOOK,
    _ev: u32,
    h: HWND,
    obj: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if obj == 0 /* OBJID_WINDOW */ && child == 0 && st().clients.iter().any(|c| c.t.hwnd.0 == h) {
        PostMessageW(st().h, WM_MOVED, h as usize, 0);
    }
}

/// Any top-level window changed place, visibility or order (Normal mode): look again, once.
unsafe extern "system" fn on_other(
    _: HWINEVENTHOOK,
    _ev: u32,
    h: HWND,
    obj: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    use std::sync::atomic::Ordering;
    if obj != 0 /* OBJID_WINDOW */ || child != 0 || h.is_null() || GetAncestor(h, GA_ROOT) != h {
        return;
    }
    if !OTHER_POSTED.swap(true, Ordering::AcqRel) {
        PostMessageW(st().h, WM_OTHER, 0, 0);
    }
}

/// Global hooks on while any window is in Normal mode.
fn hook_all(on: bool) {
    let s = st();
    if on && s.ghooks.is_empty() {
        // Foreground, minimize start/end, destroy/show/hide, location, cloak/uncloak.
        for (a, b) in [
            (0x3, 0x3),
            (0x16, 0x17),
            (0x8001, 0x8003),
            (0x800B, 0x800B),
            (0x8017, 0x8018),
        ] {
            let k = unsafe { SetWinEventHook(a, b, null_mut(), Some(on_other), 0, 0, 0) };
            if !k.is_null() {
                s.ghooks.push(k);
            }
        }
    } else if !on {
        for k in s.ghooks.drain(..) {
            unsafe { UnhookWinEvent(k) };
        }
    }
}

fn hook_pid(pid: u32) {
    let s = st();
    if s.hooks.iter().any(|&(p, _)| p == pid) {
        return;
    }
    // EVENT_OBJECT_LOCATIONCHANGE, out of context: no code goes into the app.
    let k = unsafe { SetWinEventHook(0x800B, 0x800B, null_mut(), Some(on_move), pid, 0, 0) };
    if !k.is_null() {
        s.hooks.push((pid, k));
    }
}

/// Drop hooks and captures nobody needs; start the idle timer when empty.
fn tidy() {
    let s = st();
    s.clients.retain(|c| unsafe { IsWindow(c.t.hwnd.0) } != 0);
    let pids: Vec<u32> = s.clients.iter().map(|c| c.pid).collect();
    s.hooks.retain(|&(p, k)| {
        let keep = pids.contains(&p);
        if !keep {
            unsafe { UnhookWinEvent(k) };
        }
        keep
    });
    let mons: Vec<(HMONITOR, bool)> = s
        .clients
        .iter()
        .map(|c| (c.mon, c.t.wall || c.t.wins))
        .collect();
    hook_all(s.clients.iter().any(|c| c.t.wins));
    if let Some(g) = s.gpu.as_mut() {
        g.prune_captures(&mons);
    }
    if s.clients.is_empty() {
        s.gpu = None; // the driver's memory goes with the device
        unsafe { SetTimer(s.h, TIMER_IDLE, IDLE_MS, None) };
    }
}

fn follow(i: usize) {
    let s = st();
    let m = unsafe { MonitorFromWindow(s.clients[i].t.hwnd, MONITOR_DEFAULTTONEAREST) };
    let Some(g) = s.gpu.as_mut() else { return };
    if m != s.clients[i].mon {
        s.clients[i].mon = m;
        let wall = s.clients[i].t.wall || s.clients[i].t.wins;
        log_err("capture", g.ensure_capture(m, wall, s.h as usize, WM_FRAME));
        tidy();
    }
}

use windows_sys::Win32::Foundation::{POINT, RECT};

fn wrect(r: &RECT) -> windows::Win32::Foundation::RECT {
    windows::Win32::Foundation::RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// What lies below a glass window (see `gpu::Kind`), in screen px.
enum What {
    Glass {
        j: usize,
        client: RECT,
        caption: [f32; 3],
    },
    Win(isize),
}

struct Below {
    what: What,
    frame: RECT,
    vis: Vec<RECT>,
}
fn frame_rect(h: HWND) -> RECT {
    let mut r: RECT = unsafe { zeroed() };
    let ok = unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            h,
            9, /* DWMWA_EXTENDED_FRAME_BOUNDS: no invisible resize borders */
            &mut r as *mut RECT as _,
            size_of::<RECT>() as u32,
        )
    } == 0;
    if !ok {
        unsafe { GetWindowRect(h, &mut r) };
    }
    r
}

fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute(h, 14, &mut v as *mut u32 as _, 4)
            == 0
            && v != 0
    }
}

fn overlaps(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// `r` minus the `cut` rectangles, as rectangles.
fn subtract(r: &RECT, cut: &[RECT]) -> Vec<RECT> {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        let rgn = CreateRectRgnIndirect(r);
        if rgn.is_null() {
            return vec![*r];
        }
        for c in cut.iter().filter(|c| overlaps(r, c)) {
            let t = CreateRectRgnIndirect(c);
            if !t.is_null() {
                CombineRgn(rgn, rgn, t, RGN_DIFF);
                DeleteObject(t);
            }
        }
        let n = GetRegionData(rgn, 0, null_mut());
        let mut out = Vec::new();
        if n as usize >= size_of::<RGNDATAHEADER>() {
            let mut buf = vec![0u8; n as usize];
            if GetRegionData(rgn, n, buf.as_mut_ptr() as *mut RGNDATA) == n {
                let hd = std::ptr::read_unaligned(buf.as_ptr() as *const RGNDATAHEADER);
                let at = hd.dwSize as usize;
                for k in 0..hd.nCount as usize {
                    let o = at + k * size_of::<RECT>();
                    if o + size_of::<RECT>() <= buf.len() {
                        out.push(std::ptr::read_unaligned(buf.as_ptr().add(o) as *const RECT));
                    }
                }
            }
        }
        DeleteObject(rgn);
        out
    }
}

/// Title bar colour of a covered glass window (accent if Windows paints it so).
fn caption(h: HWND, dark: bool) -> [f32; 3] {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER as HKCU;
    let accent = common::reg::dw(HKCU, r"Software\Microsoft\Windows\DWM", "ColorPrevalence")
        .unwrap_or(0)
        != 0;
    if accent && unsafe { GetForegroundWindow() } == h {
        let (mut c, mut op) = (0u32, 0i32);
        if unsafe { windows_sys::Win32::Graphics::Dwm::DwmGetColorizationColor(&mut c, &mut op) }
            == 0
        {
            let f = |s: u32| ((c >> s) & 0xFF) as f32 / 255.0;
            return [f(16), f(8), f(0)];
        }
    }
    if dark {
        [0.125, 0.125, 0.125]
    } else {
        [0.953, 0.953, 0.953]
    }
}

/// Ordinary windows Normal mode paints in (not the desktop: the wallpaper is under all,
/// not see-through overlays).
fn paintable(h: HWND) -> bool {
    let mut cls = [0u16; 16];
    let n = unsafe { GetClassNameW(h, cls.as_mut_ptr(), cls.len() as i32) } as usize;
    let name = String::from_utf16_lossy(&cls[..n]);
    let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
    name != "Progman" && name != "WorkerW" && ex & WS_EX_TRANSPARENT == 0
}

/// What is below client `i` (top first). Glass windows: capture cannot see them, they are
/// painted back in. Normal mode: the ordinary windows too, each from its own capture, down
/// to where they cover the glass window completely.
fn below(i: usize) -> Vec<Below> {
    let s = st();
    if s.clients[i].t.wall {
        return Vec::new();
    }
    let wins = s.clients[i].t.wins;
    let w = s.clients[i].t.hwnd.0;
    let wr = frame_rect(w);
    let mut between: Vec<RECT> = Vec::new();
    let mut out = Vec::new();
    let mut h = unsafe { GetWindow(w, GW_HWNDNEXT) };
    let mut n = 0;
    while !h.is_null() && n < 2000 {
        n += 1;
        let next = unsafe { GetWindow(h, GW_HWNDNEXT) };
        let shown = unsafe { IsWindowVisible(h) != 0 && IsIconic(h) == 0 } && !cloaked(h);
        let r = if shown {
            frame_rect(h)
        } else {
            unsafe { zeroed() }
        };
        if shown && r.right > r.left && r.bottom > r.top && overlaps(&r, &wr) {
            match s.clients.iter().position(|c| c.t.hwnd.0 == h) {
                Some(j) if !s.clients[j].t.wall => {
                    let mut cr: RECT = unsafe { zeroed() };
                    let mut p = POINT { x: 0, y: 0 };
                    unsafe {
                        GetClientRect(h, &mut cr);
                        windows_sys::Win32::Graphics::Gdi::ClientToScreen(h, &mut p);
                    }
                    let client = RECT {
                        left: p.x,
                        top: p.y,
                        right: p.x + cr.right,
                        bottom: p.y + cr.bottom,
                    };
                    out.push(Below {
                        what: What::Glass {
                            j,
                            client,
                            caption: caption(h, s.clients[j].t.dark),
                        },
                        frame: r,
                        vis: subtract(&r, &between),
                    });
                }
                Some(_) => {}
                None if !wins => between.push(r),
                None if paintable(h) => {
                    let clip = RECT {
                        left: r.left.max(wr.left),
                        top: r.top.max(wr.top),
                        right: r.right.min(wr.right),
                        bottom: r.bottom.min(wr.bottom),
                    };
                    let vis = subtract(&clip, &between);
                    if !vis.is_empty() {
                        out.push(Below {
                            what: What::Win(h as isize),
                            frame: r,
                            vis,
                        });
                    }
                    between.push(r);
                    if subtract(&wr, &between).is_empty() {
                        break; // nothing further down shows
                    }
                }
                None => {}
            }
        }
        h = next;
    }
    out
}

fn sig(bl: &[Below]) -> Vec<(isize, [i32; 4])> {
    bl.iter()
        .map(|b| {
            let h = match b.what {
                What::Glass { j, .. } => st().clients[j].t.hwnd.0 as isize,
                What::Win(h) => h,
            };
            (
                h,
                [b.frame.left, b.frame.top, b.frame.right, b.frame.bottom],
            )
        })
        .collect()
}

/// Draw client `i` over what is below it (`path`: into a BMP instead, a test aid).
fn draw_one(i: usize, path: Option<&std::path::Path>) {
    let s = st();
    let bl = below(i);
    let Some(g) = s.gpu.as_mut() else { return };
    for b in &bl {
        if let What::Win(h) = b.what {
            g.ensure_window(h, s.h as usize, WM_WINFRAME);
        }
    }
    s.clients[i].sig = sig(&bl);
    let under: Vec<gpu::Under> = bl
        .iter()
        .rev()
        .map(|b| gpu::Under {
            kind: match b.what {
                What::Glass { j, client, caption } => gpu::Kind::Glass {
                    t: &s.clients[j].t,
                    client: wrect(&client),
                    caption,
                },
                What::Win(h) => gpu::Kind::Win(h),
            },
            frame: wrect(&b.frame),
            vis: b.vis.iter().map(wrect).collect(),
        })
        .collect();
    match path {
        Some(p) => log_err("dump", g.dump(&s.clients[i].t, &under, p)),
        None => log_err("present", g.present(&s.clients[i].t, &under)), // the next frame tries again
    };
}
/// Clients bottom to top (z-order).
fn zorder() -> Vec<usize> {
    let s = st();
    let mut top = Vec::new();
    let mut h = unsafe { GetTopWindow(null_mut()) };
    let mut n = 0;
    while !h.is_null() && n < 5000 {
        n += 1;
        if let Some(j) = s.clients.iter().position(|c| c.t.hwnd.0 == h) {
            top.push(j);
        }
        h = unsafe { GetWindow(h, GW_HWNDNEXT) };
    }
    let mut v: Vec<usize> = (0..s.clients.len()).filter(|j| !top.contains(j)).collect();
    v.extend(top.into_iter().rev());
    v
}

/// App window `wp` moved: follow its monitor, redraw it and the glass windows above.
fn moved(wp: usize) {
    unsafe { SetTimer(st().h, TIMER_PRUNE, 3000, None) };
    let find = |hw: usize| st().clients.iter().position(|c| c.t.hwnd.0 as usize == hw);
    if let Some(i) = find(wp) {
        follow(i);
        if let Some(i) = find(wp) {
            redraw_up(i, true);
        }
    }
}

/// The backdrops of `hits` (app windows) really changed: redraw them and the glass windows
/// above them, bottom to top.
fn changed_redraw(hits: &[usize]) {
    if hits.is_empty() {
        return;
    }
    let mut changed: Vec<RECT> = Vec::new();
    for i in zorder() {
        let c = &st().clients[i];
        if !c.t.has_content || c.t.wall {
            continue;
        }
        let r = frame_rect(c.t.hwnd.0);
        if hits.contains(&(c.t.hwnd.0 as usize)) || changed.iter().any(|d| overlaps(d, &r)) {
            c.t.blur_ok.set(false);
            redraw(i);
            changed.push(r);
        }
    }
}

/// How far outside a window a change still shows in its blurred backdrop (px).
const MARGIN: i32 = 96;

fn redraw(i: usize) {
    draw_one(i, None);
}
/// Redraw `i` and every glass window above it (they show it), bottom to top.
/// `moved`: i's backdrop changed too (else only its own pixels did).
fn redraw_up(i: usize, moved: bool) {
    let z = zorder();
    let from = z.iter().position(|&j| j == i).unwrap_or(0);
    let mut changed = vec![frame_rect(st().clients[i].t.hwnd.0)];
    if moved {
        st().clients[i].t.blur_ok.set(false);
    }
    redraw(i);
    for &j in &z[from + 1..] {
        let c = &st().clients[j];
        if !c.t.has_content || c.t.wall {
            continue;
        }
        let r = frame_rect(c.t.hwnd.0);
        if changed.iter().any(|d| overlaps(d, &r)) {
            c.t.blur_ok.set(false);
            redraw(j);
            changed.push(r);
        }
    }
}

unsafe fn attach(cd: &COPYDATASTRUCT) -> LRESULT {
    let Some((a, hwnd, pid, shader)) = read_attach(cd) else {
        return 0;
    };
    let s = st();
    KillTimer(s.h, TIMER_IDLE);
    // Other GPU asked for: start over on it (every app re-attaches after a look change).
    let want = common::look::text("compositor_gpu");
    if s.gpu.is_some() && want != s.pref {
        s.pending.clear();
        s.clients.clear();
        s.gpu = None;
    }
    s.pref = want;
    if s.gpu.is_none() {
        s.gpu = log_err("gpu", gpu::Gpu::new());
    }
    let Some(g) = s.gpu.as_mut() else { return 0 };
    s.clients.retain(|c| c.t.hwnd.0 != hwnd); // re-attach replaces
    let Some((map, view)) = map(a.hwnd, a.gen, a.w, a.h) else {
        return 0;
    };
    let dark = a.dark != 0;
    let acc = common::look::accent(dark).unwrap_or(if dark { 0x00D8A060 } else { 0x00B85F00 });
    let ch = |s: u32| ((acc >> s) & 0xFF) as f32 / 255.0;
    let tint = [ch(0), ch(8), ch(16), common::look::tint() as f32 / 100.0];
    // Liquid knobs (0..1); other shaders get zeros (their own blur).
    let fx = if shader == "liquid" {
        let k = common::look::liquid().map(|v| v as f32 / 100.0);
        [k[0], k[1], k[2], k[3].max(0.02)] // blur 0 = nearly sharp, not "shader default"
    } else if shader == "aero" {
        let k = common::look::aero_knobs().map(|v| v as f32 / 100.0);
        [k[0], 0.0, 0.0, k[1].max(0.02)]
    } else {
        [0.0; 4]
    };
    let Some(mut t) = log_err(
        "target",
        g.target(WHWND(hwnd), a.w, a.h, dark, &shader, tint, fx),
    ) else {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    };
    t.wall = common::look::wallpaper_backdrop();
    t.wins = !t.wall && !common::look::screen_backdrop();
    // The surface handle goes to the app's process.
    let proc = OpenProcess(PROCESS_DUP_HANDLE, 0, pid);
    if proc.is_null() {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    }
    let mut out: HANDLE = null_mut();
    let ok = DuplicateHandle(
        GetCurrentProcess(),
        t.handle.0,
        proc,
        &mut out,
        0,
        0,
        DUPLICATE_SAME_ACCESS,
    );
    CloseHandle(proc);
    if ok == 0 {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    }
    let mon = MonitorFromWindow(WHWND(hwnd), MONITOR_DEFAULTTONEAREST);
    log_err(
        "capture",
        g.ensure_capture(mon, t.wall || t.wins, s.h as usize, WM_FRAME),
    );
    s.clients.push(Client {
        t,
        pid,
        gen: a.gen,
        map,
        view,
        mon,
        sig: Vec::new(),
    });
    hook_pid(pid);
    hook_all(s.clients.iter().any(|c| c.t.wins));
    common::log::write(format_args!(
        "attach {hwnd:?} pid {pid} {}x{} {shader}{}",
        a.w,
        a.h,
        if s.clients.last().is_some_and(|c| c.t.wall) {
            " (wallpaper)"
        } else {
            ""
        }
    ));
    out as LRESULT
}

unsafe fn resize(cd: &COPYDATASTRUCT) -> LRESULT {
    let Some((a, hwnd, _, _)) = read_attach(cd) else {
        return 0;
    };
    let s = st();
    let Some(i) = s.clients.iter().position(|c| c.t.hwnd.0 == hwnd) else {
        return 0;
    };
    let Some((map, view)) = map(a.hwnd, a.gen, a.w, a.h) else {
        return 0;
    };
    let Some(g) = s.gpu.as_mut() else { return 0 };
    let c = &mut s.clients[i];
    if log_err("resize", g.resize(&mut c.t, a.w, a.h)).is_none() {
        UnmapViewOfFile(view);
        CloseHandle(map);
        return 0;
    }
    UnmapViewOfFile(c.view);
    CloseHandle(c.map);
    c.map = map;
    c.view = view;
    c.gen = a.gen;
    1
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    #[allow(static_mut_refs)]
    if STATE.is_none() {
        return DefWindowProcW(h, m, wp, lp);
    }
    let s = st();
    let find = |hw: usize| s.clients.iter().position(|c| c.t.hwnd.0 as usize == hw);
    match m {
        WM_COPYDATA => {
            let cd = &*(lp as *const COPYDATASTRUCT);
            match cd.dwData {
                proto::CD_ATTACH => attach(cd),
                proto::CD_RESIZE => resize(cd),
                _ => 0,
            }
        }
        proto::WM_CONTENT => {
            if let Some(i) = find(wp) {
                let c = &mut s.clients[i];
                if let Some(g) = s.gpu.as_ref() {
                    g.upload(&mut c.t, c.view.Value as *const u8);
                }
                redraw_up(i, false);
            }
            0
        }
        proto::WM_DETACH => {
            if let Some(i) = find(wp) {
                s.clients.remove(i);
                tidy();
            }
            0
        }
        proto::WM_DUMP => {
            if let Some(i) = find(wp) {
                let path = common::data_dir().join("logs").join("backdrop.bmp");
                draw_one(i, Some(&path));
            }
            0
        }
        WM_MOVED => {
            // A drag sends many: handle each window once per batch.
            let mut more: MSG = zeroed();
            let mut ws = vec![wp];
            while PeekMessageW(&mut more, h, WM_MOVED, WM_MOVED, PM_REMOVE) != 0 {
                if !ws.contains(&more.wParam) {
                    ws.push(more.wParam);
                }
            }
            for wp in ws {
                moved(wp);
            }
            0
        }

        WM_FRAME => {
            let mon = HMONITOR(wp as _);
            // Each glass window here, with the margin its blur reaches out to.
            let z = zorder();
            let mine: Vec<usize> = z
                .iter()
                .copied()
                .filter(|&i| {
                    let c = &st().clients[i];
                    c.mon == mon && c.t.has_content && !c.t.wall && !c.t.wins
                })
                .collect();
            let near: Vec<RECT> = mine
                .iter()
                .map(|&i| {
                    let r = frame_rect(st().clients[i].t.hwnd.0);
                    RECT {
                        left: r.left - MARGIN,
                        top: r.top - MARGIN,
                        right: r.right + MARGIN,
                        bottom: r.bottom + MARGIN,
                    }
                })
                .collect();
            let regions: Vec<windows::Win32::Foundation::RECT> = near.iter().map(wrect).collect();
            let probes = s
                .gpu
                .as_mut()
                .and_then(|g| log_err("frame", g.on_frame(mon, &regions)))
                .unwrap_or_default();
            let mut hits = Vec::new();
            for (k, p) in probes.into_iter().enumerate() {
                let hw = st().clients[mine[k]].t.hwnd.0 as usize;
                match p {
                    gpu::Probe::Yes => hits.push(hw),
                    gpu::Probe::Wait(q) => {
                        s.pending.retain(|(h0, _)| *h0 != hw);
                        s.pending.push((hw, q));
                        SetTimer(s.h, TIMER_PROBE, 1, None);
                    }
                    gpu::Probe::No => {}
                }
            }
            changed_redraw(&hits);
            0
        }

        // New wallpaper (SPI_SETDESKWALLPAPER) or monitors changed: reload the pictures.
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE if m == WM_DISPLAYCHANGE || wp == 0x14 => {
            if let Some(g) = s.gpu.as_mut() {
                g.drop_wallpapers();
                for i in 0..s.clients.len() {
                    if s.clients[i].t.wall || s.clients[i].t.wins {
                        let (mon, h0) = (s.clients[i].mon, s.h as usize);
                        log_err("capture", g.ensure_capture(mon, true, h0, WM_FRAME));
                    }
                }
            }
            for i in (0..s.clients.len()).rev() {
                if s.clients[i].t.wall || s.clients[i].t.wins {
                    s.clients[i].t.blur_ok.set(false);
                    redraw(i);
                }
            }
            0
        }
        WM_TIMER if wp == TIMER_PROBE => {
            let mut hits = Vec::new();
            if let Some(g) = s.gpu.as_ref() {
                s.pending.retain(|(hw, q)| match g.answer(q) {
                    Some(yes) => {
                        if yes {
                            hits.push(*hw);
                        }
                        false
                    }
                    None => true,
                });
            } else {
                s.pending.clear();
            }
            if s.pending.is_empty() {
                KillTimer(h, TIMER_PROBE);
            }
            changed_redraw(&hits);
            0
        }
        WM_WINFRAME => {
            let fresh = s
                .gpu
                .as_mut()
                .and_then(|g| log_err("window frame", g.win_frame(wp as isize)))
                .unwrap_or(false);
            if fresh {
                let hits: Vec<usize> = s
                    .clients
                    .iter()
                    .filter(|c| c.sig.iter().any(|&(w, _)| w == wp as isize))
                    .map(|c| c.t.hwnd.0 as usize)
                    .collect();
                changed_redraw(&hits);
            }
            0
        }
        WM_OTHER => {
            OTHER_POSTED.store(false, std::sync::atomic::Ordering::Release);
            let hits: Vec<usize> = (0..s.clients.len())
                .filter(|&i| {
                    let c = &st().clients[i];
                    c.t.wins && c.t.has_content && sig(&below(i)) != c.sig
                })
                .map(|i| s.clients[i].t.hwnd.0 as usize)
                .collect();
            changed_redraw(&hits);
            if !hits.is_empty() {
                SetTimer(h, TIMER_PRUNE, 3000, None);
            }
            0
        }
        WM_TIMER if wp == TIMER_PRUNE => {
            KillTimer(h, TIMER_PRUNE);
            let keep: Vec<isize> = s
                .clients
                .iter()
                .flat_map(|c| c.sig.iter().map(|&(w, _)| w))
                .collect();
            if let Some(g) = s.gpu.as_mut() {
                g.prune_windows(&keep);
            }
            0
        }
        WM_TIMER if wp == TIMER_IDLE => {
            KillTimer(h, TIMER_IDLE);
            tidy();
            if s.clients.is_empty() {
                PostQuitMessage(0);
            }
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
