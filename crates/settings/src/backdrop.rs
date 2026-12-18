//! Shader backdrop (prototype, see docs/DECISIONS.md): the monitor under the window is
//! captured (Windows.Graphics.Capture, our window excluded), blurred and shaded with D3D11
//! and shown through DirectComposition under the app's own painting:
//!
//!   window target -> [backdrop visual: shader output] -> [content visual: our premultiplied DIB]
//!
//! Shaders are HLSL compiled at run time (d3dcompiler_47, ships with Windows). A user shader
//! (`<data>\shaders\<name>.hlsl`) is the final pass: `float4 main(V i) : SV_Target`, with the
//! raw capture in `Src` (use `screen_uv(i.uv)`), the blurred low-res copy in `Blur` and the
//! constants below. Everything runs on the window thread; the capture thread only posts.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{Interface, PCSTR};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget, IDCompositionVisual};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

/// Posted by the capture thread when a new frame is waiting (at most one in the queue).
pub const WM_BACKDROP_FRAME: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 20;
/// Test aid: write what the window shows to <data>\logs\backdrop.bmp (the window is
/// excluded from screen capture, so screenshots cannot show it).
pub const WM_BACKDROP_DUMP: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 21;
/// The window moved. WM_MOVE can arrive inside an input-synchronous SendMessage, where COM
/// calls (the capture) fail with RPC_E_CANTCALLOUT_ININPUTSYNCCALL, so it is re-posted.
pub const WM_BACKDROP_MOVED: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 22;

/// Downscale before blurring: cheap, and a wide blur for free.
const DOWN: u32 = 4;

const HEADER: &str = r#"
cbuffer P : register(b0) {
    float4 Region; // window client inside the capture, px: x, y, w, h
    float4 Size;   // output w, h; capture w, h (px)
    float4 Misc;   // time (s), focus (1 = active), dark (1/0), scale (dpi / 96)
    float4 Mouse;  // cursor in output px: x, y; inside (1/0); 0
    float4 Dir;    // blur passes: texel step x, y
};
Texture2D Src : register(t0);
Texture2D Blur : register(t1);
SamplerState Lin : register(s0);
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
float2 screen_uv(float2 uv) { return (Region.xy + uv * Region.zw) / Size.zw; }
"#;

const VS: &str = r#"
V vs(uint id : SV_VertexID) {
    V o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
"#;

/// Capture -> low-res copy of the window's region (4 taps: a box filter over DOWN x DOWN).
const DOWNSAMPLE: &str = r#"
float4 main(V i) : SV_Target {
    float2 t = 1.0 / Size.zw;
    float2 u = screen_uv(i.uv);
    float4 c = Src.Sample(Lin, u + t * float2(-1, -1)) + Src.Sample(Lin, u + t * float2(1, -1))
             + Src.Sample(Lin, u + t * float2(-1, 1)) + Src.Sample(Lin, u + t * float2(1, 1));
    return c * 0.25;
}
"#;

/// One direction of a Gaussian (sigma 4 low-res px = 16 full-res px).
const BLUR: &str = r#"
float4 main(V i) : SV_Target {
    float4 c = 0; float w = 0;
    [unroll] for (int k = -8; k <= 8; k++) {
        float g = exp(-(k * k) / 32.0);
        c += Src.Sample(Lin, i.uv + Dir.xy * k) * g; w += g;
    }
    return c / w;
}
"#;

/// Windows 7 Aero: blur, a little more colour, soft diagonal streaks, dithering.
const AERO: &str = r#"
float4 main(V i) : SV_Target {
    float3 c = Blur.Sample(Lin, i.uv).rgb;
    float g = dot(c, float3(0.299, 0.587, 0.114));
    c = lerp(g.xxx, c, 1.2);
    float2 p = i.uv * Size.xy / Misc.w;
    float s = sin((p.x + p.y * 0.55) / 70.0) * 0.5 + 0.5;
    c += 0.05 * s * s * s;
    float n = frac(sin(dot(i.uv * Size.xy, float2(12.9898, 78.233))) * 43758.5453);
    c += (n - 0.5) / 128.0;
    return float4(saturate(c), 1);
}
"#;

/// Liquid glass: a rounded pane that bends the light near its rim (refraction along the
/// edge normal), a hint of chromatic split, and a specular rim lit from the top left.
const LIQUID: &str = r#"
float sd(float2 p, float2 b, float r) { float2 q = abs(p) - b + r; return length(max(q, 0)) + min(max(q.x, q.y), 0) - r; }
float4 main(V i) : SV_Target {
    float2 px = i.uv * Size.xy, h = Size.xy * 0.5;
    float r = 10 * Misc.w, rim = 36 * Misc.w;
    float d = sd(px - h, h, r);
    float t = saturate(1 + d / rim);              // 0 inside .. 1 at the edge
    float2 n = normalize(float2(sd(px + float2(1, 0) - h, h, r) - sd(px - float2(1, 0) - h, h, r),
                                sd(px + float2(0, 1) - h, h, r) - sd(px - float2(0, 1) - h, h, r)) + 1e-5);
    float2 off = -n * (t * t * t * 48 * Misc.w);  // look further in near the rim: a lens edge
    float2 u = i.uv + off / Size.xy, k = n * t * t * 3 * Misc.w / Size.xy;
    float3 raw = float3(Src.Sample(Lin, screen_uv(u - k)).r, Src.Sample(Lin, screen_uv(u)).g, Src.Sample(Lin, screen_uv(u + k)).b);
    float3 c = lerp(raw, Blur.Sample(Lin, u).rgb, 0.9);
    c = lerp(c, Misc.z > 0.5 ? float3(0.08, 0.08, 0.1) : float3(1, 1, 1), 0.08);
    float spec = pow(t, 5) * saturate(dot(n, normalize(float2(-1, -1))) * 0.5 + 0.5);
    c += spec * 0.45 * (0.6 + 0.4 * Misc.y);
    return float4(saturate(c), 1);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Consts {
    region: [f32; 4],
    size: [f32; 4],
    misc: [f32; 4],
    mouse: [f32; 4],
    dir: [f32; 4],
}

struct Tex {
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    rtv: Option<ID3D11RenderTargetView>,
    w: u32,
    h: u32,
}

pub struct Backdrop {
    h: HWND,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    back_v: IDCompositionVisual,
    content_v: IDCompositionVisual,
    back_s: Option<IDCompositionSurface>,
    content_s: Option<IDCompositionSurface>,
    w: u32,
    hh: u32,
    vs: ID3D11VertexShader,
    ps_down: ID3D11PixelShader,
    ps_blur: ID3D11PixelShader,
    ps_final: ID3D11PixelShader,
    cb: ID3D11Buffer,
    samp: ID3D11SamplerState,
    // capture
    wrt: IDirect3DDevice,
    mon: HMONITOR,
    mon_rc: RECT,
    pool: Option<Direct3D11CaptureFramePool>,
    session: Option<GraphicsCaptureSession>,
    pending: Arc<AtomicBool>,
    cap: Option<Tex>,
    small: Option<(Tex, Tex)>,
    t0: std::time::Instant,
    pub focus: f32,
    dark: bool,
    scale: f32,
    pub frames: u32,
    content: Vec<u32>,
}

thread_local! {
    static BD: RefCell<Option<Backdrop>> = const { RefCell::new(None) };
}

/// Start (or restart with another shader) on `h`. False = not available: use DWM glass.
pub fn start(h: windows_sys::Win32::Foundation::HWND, shader: &str, dark: bool, scale: f32) -> bool {
    stop();
    match Backdrop::new(HWND(h), shader, dark, scale) {
        Ok(b) => {
            BD.with(|s| *s.borrow_mut() = Some(b));
            true
        }
        Err(e) => {
            common::log::write(format_args!("backdrop: {e}"));
            stop();
            false
        }
    }
}

pub fn stop() {
    BD.with(|s| {
        if let Some(b) = s.borrow_mut().take() {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(b.h.0, 0);
            }
            if let Some(s) = &b.session {
                let _ = s.Close();
            }
            if let Some(p) = &b.pool {
                let _ = p.Close();
            }
        }
    });
}

pub fn active() -> bool {
    BD.with(|s| s.borrow().is_some())
}

/// Run `f` on the live backdrop; on an error the backdrop is dropped (DWM glass returns).
pub fn with<R>(f: impl FnOnce(&mut Backdrop) -> windows::core::Result<R>) -> Option<R> {
    let r = BD.with(|s| s.borrow_mut().as_mut().map(f));
    match r {
        Some(Ok(v)) => Some(v),
        Some(Err(e)) => {
            common::log::write(format_args!("backdrop failed: {e}"));
            stop();
            None
        }
        None => None,
    }
}

fn compile(src: &str, entry: &str, target: &str) -> windows::core::Result<ID3DBlob> {
    let entry = format!("{entry}\0");
    let target = format!("{target}\0");
    let mut code = None;
    let mut errs = None;
    let r = unsafe {
        D3DCompile(src.as_ptr() as _, src.len(), PCSTR(b"tb\0".as_ptr()), None, None, PCSTR(entry.as_ptr()), PCSTR(target.as_ptr()), 0, 0, &mut code, Some(&mut errs))
    };
    if let Err(e) = r {
        if let Some(b) = errs {
            let msg = unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) };
            common::log::write(format_args!("shader: {}", String::from_utf8_lossy(msg).trim_end_matches('\0')));
        }
        return Err(e);
    }
    code.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
}

fn blob(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

/// Final-pass source: built in, or the user's file.
fn final_source(name: &str) -> String {
    match name {
        "aero" | "1" => AERO.to_string(),
        "liquid" => LIQUID.to_string(),
        n => {
            let safe = n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            let p = common::data_dir().join("shaders").join(format!("{n}.hlsl"));
            match std::fs::read_to_string(&p) {
                Ok(s) if safe => s,
                _ => {
                    common::log::write(format_args!("shader {n}: not found in {}, using aero", p.display()));
                    AERO.to_string()
                }
            }
        }
    }
}

impl Backdrop {
    fn new(h: HWND, shader: &str, dark: bool, scale: f32) -> windows::core::Result<Self> {
        unsafe {
            let mut dev = None;
            let mut ctx = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
            let dev: ID3D11Device = dev.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            let dxgi: IDXGIDevice = dev.cast()?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            // Not topmost: child windows (the search box) stay above our visuals.
            let target = dcomp.CreateTargetForHwnd(h, false)?;
            let root = dcomp.CreateVisual()?;
            let back_v = dcomp.CreateVisual()?;
            let content_v = dcomp.CreateVisual()?;
            root.AddVisual(&back_v, false, None)?;
            root.AddVisual(&content_v, true, &back_v)?;
            target.SetRoot(&root)?;

            let vs_b = compile(&format!("{HEADER}{VS}"), "vs", "vs_4_0")?;
            let mut vs = None;
            dev.CreateVertexShader(blob(&vs_b), None, Some(&mut vs))?;
            let ps = |src: &str| -> windows::core::Result<ID3D11PixelShader> {
                let b = compile(&format!("{HEADER}{src}"), "main", "ps_4_0")?;
                let mut p = None;
                dev.CreatePixelShader(blob(&b), None, Some(&mut p))?;
                Ok(p.unwrap())
            };
            let ps_down = ps(DOWNSAMPLE)?;
            let ps_blur = ps(BLUR)?;
            let ps_final = match ps(&final_source(shader)) {
                Ok(p) => p,
                Err(_) => ps(AERO)?, // a broken user shader: say so in the log, keep going
            };
            let mut cb = None;
            let desc = D3D11_BUFFER_DESC { ByteWidth: std::mem::size_of::<Consts>() as u32, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            dev.CreateBuffer(&desc, None, Some(&mut cb))?;
            let mut samp = None;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            dev.CreateSamplerState(&sd, Some(&mut samp))?;
            let wrt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            // Our own window must not be in the picture it is drawn from.
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(h.0, 0x11 /* WDA_EXCLUDEFROMCAPTURE */);
            let mut b = Backdrop {
                h,
                dev,
                ctx,
                dcomp,
                _target: target,
                back_v,
                content_v,
                back_s: None,
                content_s: None,
                w: 0,
                hh: 0,
                vs: vs.unwrap(),
                ps_down,
                ps_blur,
                ps_final,
                cb: cb.unwrap(),
                samp: samp.unwrap(),
                wrt,
                mon: HMONITOR::default(),
                mon_rc: RECT::default(),
                pool: None,
                session: None,
                pending: Arc::new(AtomicBool::new(false)),
                cap: None,
                small: None,
                t0: std::time::Instant::now(),
                focus: 1.0,
                dark,
                scale,
                frames: 0,
                content: Vec::new(),
            };
            b.follow_monitor()?;
            Ok(b)
        }
    }

    /// (Re)start the capture when the window is on another monitor.
    pub fn follow_monitor(&mut self) -> windows::core::Result<()> {
        unsafe {
            let m = MonitorFromWindow(self.h, MONITOR_DEFAULTTONEAREST);
            if m == self.mon && self.session.is_some() {
                return Ok(());
            }
            if let Some(s) = self.session.take() {
                let _ = s.Close();
            }
            if let Some(p) = self.pool.take() {
                let _ = p.Close();
            }
            self.cap = None;
            self.mon = m;
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(m, &mut mi);
            self.mon_rc = mi.rcMonitor;
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForMonitor(m)?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&self.wrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, item.Size()?)?;
            let (hw, pending) = (self.h.0 as usize, self.pending.clone());
            pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                if !pending.swap(true, Ordering::AcqRel) {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(hw as _, WM_BACKDROP_FRAME, 0, 0);
                }
                Ok(())
            }))?;
            let session = pool.CreateCaptureSession(&item)?;
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false); // no yellow frame (Windows 11)
            session.StartCapture()?;
            self.pool = Some(pool);
            self.session = Some(session);
            Ok(())
        }
    }

    fn tex(&self, w: u32, h: u32, rt: bool) -> windows::core::Result<Tex> {
        unsafe {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w.max(1),
                Height: h.max(1),
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | if rt { D3D11_BIND_RENDER_TARGET.0 } else { 0 }) as u32,
                ..Default::default()
            };
            let mut t = None;
            self.dev.CreateTexture2D(&d, None, Some(&mut t))?;
            let tex: ID3D11Texture2D = t.unwrap();
            let mut srv = None;
            self.dev.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            let mut rtv = None;
            if rt {
                self.dev.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
            }
            Ok(Tex { tex, srv: srv.unwrap(), rtv, w: w.max(1), h: h.max(1) })
        }
    }

    /// New client size: new surfaces, new low-res buffers.
    pub fn resize(&mut self, w: u32, h: u32) -> windows::core::Result<()> {
        if w == self.w && h == self.hh && self.back_s.is_some() {
            return Ok(());
        }
        self.w = w.max(1);
        self.hh = h.max(1);
        unsafe {
            let b = self.dcomp.CreateSurface(self.w, self.hh, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_IGNORE)?;
            let c = self.dcomp.CreateSurface(self.w, self.hh, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            self.back_v.SetContent(&b)?;
            self.content_v.SetContent(&c)?;
            self.back_s = Some(b);
            self.content_s = Some(c);
        }
        let (sw, sh) = ((self.w / DOWN).max(1), (self.hh / DOWN).max(1));
        self.small = Some((self.tex(sw, sh, true)?, self.tex(sw, sh, true)?));
        Ok(())
    }

    /// Our painted window (premultiplied BGRA, top-down, w x h) on top of the backdrop.
    pub fn present_content(&mut self, bits: *const u32, w: u32, h: u32) -> windows::core::Result<()> {
        self.resize(w, h)?;
        let Some(s) = &self.content_s else { return Ok(()) };
        unsafe {
            let mut off = POINT::default();
            let tex: ID3D11Texture2D = s.BeginDraw(None, &mut off)?;
            let bx = D3D11_BOX { left: off.x as u32, top: off.y as u32, front: 0, right: off.x as u32 + w, bottom: off.y as u32 + h, back: 1 };
            self.ctx.UpdateSubresource(&tex, 0, Some(&bx), bits as _, w * 4, 0);
            self.content.clear();
            self.content.extend_from_slice(std::slice::from_raw_parts(bits, (w * h) as usize));
            s.EndDraw()?;
        }
        if self.cap.is_some() {
            self.render()?; // also commits
        } else {
            unsafe { self.dcomp.Commit()? };
        }
        Ok(())
    }

    /// A capture frame is waiting: keep a copy (it is reused when only our window moves).
    pub fn on_frame(&mut self) -> windows::core::Result<()> {
        self.pending.store(false, Ordering::Release);
        let Some(pool) = &self.pool else { return Ok(()) };
        let mut got = None;
        // Drain to the newest frame.
        while let Ok(f) = pool.TryGetNextFrame() {
            if let Some(old) = got.replace(f) {
                let _ = old.Close();
            }
        }
        let Some(f) = got else {
            return Ok(());
        };
        unsafe {
            let size = f.ContentSize()?;
            let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            let src: ID3D11Texture2D = access.GetInterface()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            if self.cap.as_ref().map(|c| (c.w, c.h)) != Some((d.Width, d.Height)) {
                self.cap = Some(self.tex(d.Width, d.Height, false)?);
            }
            if let Some(c) = &self.cap {
                self.ctx.CopyResource(&c.tex, &src);
            }
            let _ = f.Close();
            let cur = self.pool.as_ref().map(|_| ());
            if cur.is_some() && (size.Width as u32 != d.Width || size.Height as u32 != d.Height) {
                // Resolution changed: resize the pool to the monitor.
                if let Some(p) = &self.pool {
                    p.Recreate(&self.wrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
                }
            }
        }
        // Fully faded to solid: nothing of the backdrop shows, skip the GPU work.
        if crate::ui::fade() >= 1.0 {
            return Ok(());
        }
        self.render()
    }

    fn consts(&self, dir: [f32; 2]) -> Consts {
        let mut rc = RECT::default();
        let mut p = POINT::default();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(self.h, &mut rc);
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.h, &mut p);
        }
        let (cw, ch) = self.cap.as_ref().map(|c| (c.w as f32, c.h as f32)).unwrap_or((1.0, 1.0));
        let mut cur = POINT::default();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur);
        }
        let (mx, my) = ((cur.x - p.x) as f32, (cur.y - p.y) as f32);
        let inside = mx >= 0.0 && my >= 0.0 && mx < self.w as f32 && my < self.hh as f32;
        Consts {
            region: [(p.x - self.mon_rc.left) as f32, (p.y - self.mon_rc.top) as f32, (rc.right - rc.left) as f32, (rc.bottom - rc.top) as f32],
            size: [self.w as f32, self.hh as f32, cw, ch],
            misc: [self.t0.elapsed().as_secs_f32(), self.focus, if self.dark { 1.0 } else { 0.0 }, self.scale],
            mouse: [mx, my, if inside { 1.0 } else { 0.0 }, 0.0],
            dir: [dir[0], dir[1], 0.0, 0.0],
        }
    }

    fn pass(&self, ps: &ID3D11PixelShader, rtv: &ID3D11RenderTargetView, vp: (f32, f32, f32, f32), t0: &ID3D11ShaderResourceView, t1: Option<&ID3D11ShaderResourceView>, c: &Consts) {
        unsafe {
            self.ctx.UpdateSubresource(&self.cb, 0, None, c as *const Consts as _, 0, 0);
            self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            let v = D3D11_VIEWPORT { TopLeftX: vp.0, TopLeftY: vp.1, Width: vp.2, Height: vp.3, MinDepth: 0.0, MaxDepth: 1.0 };
            self.ctx.RSSetViewports(Some(&[v]));
            self.ctx.PSSetShader(ps, None);
            self.ctx.PSSetShaderResources(0, Some(&[Some(t0.clone()), t1.cloned()]));
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None, None]));
            self.ctx.OMSetRenderTargets(None, None);
        }
    }

    /// Test aid: final pass into a texture, read back, our content on top, BMP to the logs.
    pub fn dump(&mut self) -> windows::core::Result<()> {
        let (Some(cap), Some((a, _))) = (&self.cap, &self.small) else { return Ok(()) };
        let (w, h) = (self.w, self.hh);
        let out = self.tex(w, h, true)?;
        let c = self.consts([0.0, 0.0]);
        self.pass(&self.ps_final, out.rtv.as_ref().unwrap(), (0.0, 0.0, w as f32, h as f32), &cap.srv, Some(&a.srv), &c);
        unsafe {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut st = None;
            self.dev.CreateTexture2D(&d, None, Some(&mut st))?;
            let st: ID3D11Texture2D = st.unwrap();
            self.ctx.CopyResource(&st, &out.tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let mut px = vec![0u8; (w * h * 4) as usize];
            for y in 0..h as usize {
                let row = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), (w * 4) as usize);
                for x in 0..w as usize {
                    let s = &row[x * 4..x * 4 + 4];
                    let k = self.content.get(y * w as usize + x).copied().unwrap_or(0);
                    let al = (k >> 24) & 0xFF;
                    let o = (y * w as usize + x) * 4;
                    for (i, sh) in [0u32, 8, 16].iter().enumerate() {
                        let fg = (k >> sh) & 0xFF; // premultiplied
                        px[o + i] = (fg + s[i] as u32 * (255 - al) / 255).min(255) as u8;
                    }
                    px[o + 3] = 255;
                }
            }
            self.ctx.Unmap(&st, 0);
            let mut f = Vec::with_capacity(px.len() + 54);
            let le = |v: u32| v.to_le_bytes();
            f.extend_from_slice(b"BM");
            f.extend_from_slice(&le(54 + px.len() as u32));
            f.extend_from_slice(&[0; 4]);
            f.extend_from_slice(&le(54));
            f.extend_from_slice(&le(40));
            f.extend_from_slice(&le(w));
            f.extend_from_slice(&(-(h as i32)).to_le_bytes());
            f.extend_from_slice(&[1, 0, 32, 0]);
            f.extend_from_slice(&[0; 24]);
            f.extend_from_slice(&px);
            let _ = std::fs::write(common::data_dir().join("logs").join("backdrop.bmp"), f);
        }
        Ok(())
    }

    /// Down-sample, blur, then the final shader into the backdrop surface; commit.
    pub fn render(&mut self) -> windows::core::Result<()> {
        let (Some(cap), Some((a, b)), Some(s)) = (&self.cap, &self.small, &self.back_s) else { return Ok(()) };
        unsafe {
            if windows::Win32::UI::WindowsAndMessaging::IsIconic(self.h).as_bool() {
                return Ok(());
            }
            self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetSamplers(0, Some(&[Some(self.samp.clone())]));
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            let small = (0.0, 0.0, a.w as f32, a.h as f32);
            let c = self.consts([0.0, 0.0]);
            self.pass(&self.ps_down, a.rtv.as_ref().unwrap(), small, &cap.srv, None, &c);
            let c = self.consts([1.0 / a.w as f32, 0.0]);
            self.pass(&self.ps_blur, b.rtv.as_ref().unwrap(), small, &a.srv, None, &c);
            let c = self.consts([0.0, 1.0 / a.h as f32]);
            self.pass(&self.ps_blur, a.rtv.as_ref().unwrap(), small, &b.srv, None, &c);
            let mut off = POINT::default();
            let tex: ID3D11Texture2D = s.BeginDraw(None, &mut off)?;
            let mut rtv = None;
            self.dev.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
            let c = self.consts([0.0, 0.0]);
            self.pass(&self.ps_final, rtv.as_ref().unwrap(), (off.x as f32, off.y as f32, self.w as f32, self.hh as f32), &cap.srv, Some(&a.srv), &c);
            s.EndDraw()?;
            self.dcomp.Commit()?;
        }
        self.frames = self.frames.wrapping_add(1);
        Ok(())
    }
}
