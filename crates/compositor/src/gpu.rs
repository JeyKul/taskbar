//! D3D11 device, shaders, monitor captures and per-window rendering.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{Interface, PCSTR};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_DRIVER_TYPE_HARDWARE,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::DCompositionCreateSurfaceHandle;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

pub type Result<T> = windows::core::Result<T>;

/// Downscale before blurring (the blur sigma is given in full-size px and scaled).
const DOWN: u32 = 2;

const HEADER: &str = r#"
cbuffer P : register(b0) {
    float4 Region; // window client inside the capture, px: x, y, w, h
    float4 Size;   // output w, h; capture w, h (px)
    float4 Misc;   // time (s), focus (1 = active), dark (1/0), scale (dpi / 96)
    float4 Mouse;  // cursor in output px: x, y; inside (1/0); 0
    float4 Dir;    // blur passes: texel step x, y; sigma (low-res px); 0
    float4 Tint;   // accent colour rgb (0..1); glass tint setting (0..1)
    float4 Screen; // window client in the virtual desktop: x, y; desktop w, h (px)
    float4 Desk;   // desktop origin x, y; 0; 0
    float4 Fx;     // liquid knobs 0..1: refraction, edge width, edge light, blur
};
Texture2D Src : register(t0);     // the monitor (raw)
Texture2D Blur : register(t1);    // window region, blurred, 1/2 size
Texture2D Content : register(t2); // the app's own pixels (premultiplied)
SamplerState Lin : register(s0);
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
float2 screen_uv(float2 uv) { return (Region.xy + uv * Region.zw) / Size.zw; }
float luma(float3 c) { return dot(c, float3(0.2126, 0.7152, 0.0722)); }
"#;

const VS: &str = r#"
V vs(uint id : SV_VertexID) {
    V o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
"#;

/// Capture -> half-size copy of the window's region (box filter).
const DOWNSAMPLE: &str = r#"
float4 main(V i) : SV_Target {
    float2 t = 0.5 / Size.zw;
    float2 u = screen_uv(i.uv);
    float4 c = Src.Sample(Lin, u + t * float2(-1, -1)) + Src.Sample(Lin, u + t * float2(1, -1))
             + Src.Sample(Lin, u + t * float2(-1, 1)) + Src.Sample(Lin, u + t * float2(1, 1));
    return c * 0.25;
}
"#;

/// One direction of a Gaussian, radius ceil(2.3 sigma) taps each side.
const BLUR: &str = r#"
float4 main(V i) : SV_Target {
    float s = max(Dir.z, 0.3);
    int r = min((int)ceil(s * 2.3), 32);
    float4 c = 0; float w = 0;
    [loop] for (int k = -r; k <= r; k++) {
        float g = exp(-(k * k) / (2 * s * s));
        c += Src.Sample(Lin, i.uv + Dir.xy * k) * g; w += g;
    }
    return c / w;
}
"#;

/// Did anything really change? 4x4 captured pixels per output pixel, old (t0) vs new (t1);
/// unchanged blocks are discarded and an occlusion query counts the rest.
const DIFF: &str = r#"
Texture2D Old : register(t0);
Texture2D New : register(t1);
float4 main(V i) : SV_Target {
    int2 b = int2(i.pos.xy) * 4;
    bool same = true;
    [unroll] for (int y = 0; y < 4; y++)
        [unroll] for (int x = 0; x < 4; x++) {
            int3 c = int3(b + int2(x, y), 0);
            same = same && all(Old.Load(c) == New.Load(c));
        }
    if (same) discard;
    return 1;
}
"#;

/// A solid colour (a covered window's title bar, painted back into a backdrop).
const FILL: &str = r#"
float4 main(V i) : SV_Target { return float4(Tint.rgb, 1); }
"#;

/// The app's pixels over the backdrop (blend: one, inverse source alpha).
const CONTENT: &str = r#"
float4 main(V i) : SV_Target { return Content.Sample(Lin, i.uv); }
"#;

/// A captured window, as it is (its alpha says nothing reliable).
const OPAQUE: &str = r#"
float4 main(V i) : SV_Target { return float4(Content.Sample(Lin, i.uv).rgb, 1); }
"#;

/// Windows 7 Aero, the way Win7 (and OpenGlass, reimplemented from its description)
/// composes it: blur * blur balance + luminance * afterglow + colour * colour balance;
/// inactive windows carry 40% of the colour and more blur. Plus the glass reflection:
/// soft diagonal light fixed to the desktop, moving 13% with the window (parallax).
const AERO: &str = r#"
// blur: 3
float4 main(V i) : SV_Target {
    float3 b = Blur.Sample(Lin, i.uv).rgb;
    float t = Tint.w;                                  // glass tint slider 0..1
    float op = lerp(0.4, 1.0, Misc.y);                 // colourisation opacity: inactive 0.4
    float colorBal = (0.08 + 0.42 * t) * op;
    float afterBal = 0.43 * (1 - 0.5 * t);
    float blurBal = 1 - (1 - (0.49 - 0.3 * t)) * op;
    float3 c = blurBal * b + luma(b) * Tint.rgb * afterBal + Tint.rgb * colorBal;
    // Frost knob (Fx.x): towards a solid, slightly accent-tinted theme colour.
    float3 solid = lerp(Misc.z > 0.5 ? float3(0.13, 0.13, 0.14) : float3(0.93, 0.94, 0.95), Tint.rgb, 0.2);
    c = lerp(c, solid, Fx.x * 0.85);
    // Reflection: desktop-anchored, parallax 13% of the window's offset from centre.
    float2 px = Screen.xy + i.uv * Size.xy;
    float2 centre = Desk.xy + Screen.zw * 0.5;
    float2 win = Screen.xy + Size.xy * 0.5;
    float2 rp = (px - Desk.xy - (win - centre) * float2(0.13, 0)) / Misc.w;
    float band = dot(rp, normalize(float2(1, 0.62)));
    float s1 = pow(saturate(sin(band / 260.0) * 0.5 + 0.5), 6);
    float s2 = pow(saturate(sin(band / 97.0 + 1.7) * 0.5 + 0.5), 10);
    c += (0.10 * s1 + 0.05 * s2) * lerp(0.6, 1.0, Misc.y);
    float n = frac(sin(dot(i.uv * Size.xy, float2(12.9898, 78.233))) * 43758.5453);
    c += (n - 0.5) / 255.0;
    return float4(saturate(c), 1);
}
"#;

/// Liquid glass after OverShifted/LiquidGlass (MIT): its lens profile
/// f(x) = 1 - b * (c e)^(-d x - a), but along the window's own rounded edge (radius 8 px,
/// like Windows 11 corners) with a rim of fixed width, so corners stay part of the pane.
/// Inside the rim the background is pulled inward (a magnifying edge); edge light varies
/// with the angle; fine noise.
const LIQUID: &str = r#"
// blur: 10
float rrect(float2 p, float2 half, float r) {
    float2 q = abs(p) - (half - r);
    return length(max(q, 0)) + min(max(q.x, q.y), 0) - r;
}
float4 main(V i) : SV_Target {
    const float a = 0.7, b = 2.3, c = 5.2, d = 6.9;
    float s = max(Misc.w, 1);
    float2 half = Size.xy * 0.5;
    float2 p = i.uv * Size.xy - half;
    float r = 8 * s, rim = lerp(8, 120, Fx.y) * s;
    float sd = rrect(p, half, r);                       // the window's own edge (light)
    // Lens field: corners rounded by the rim width, so its direction turns smoothly.
    float rl = min(max(rim, r), min(half.x, half.y));
    float sl = rrect(p, half, rl);
    float2 e = float2(1, 0);
    float2 nrm = normalize(float2(rrect(p + e.xy, half, rl) - rrect(p - e.xy, half, rl),
                                  rrect(p + e.yx, half, rl) - rrect(p - e.yx, half, rl)) + 1e-6);
    float u = saturate(-sl / rim);                      // 0 at the edge .. 1 at the rim's end
    float lens = 1 - b * pow(c * 2.718281828, -d * u * 0.12 - a);
    float lens1 = 1 - b * pow(c * 2.718281828, -d * 0.12 - a);
    // Bend falls to exactly 0 (with zero slope) at the rim's end: no creases further in.
    float f = 1 - (lens1 - lens) / (lens1 - (1 - b * pow(c * 2.718281828, -a))) * (1 - u * u * (3 - 2 * u)) * 0.36;
    float2 sp = p - nrm * (1 - f) * rim * Fx.x * 4;      // pull samples inward near the edge
    float3 col = Blur.Sample(Lin, (sp + half) / Size.xy).rgb;
    float t0 = saturate(1 + sl / (rim * 0.6));          // 1 at the edge, 0 inside
    float S = t0 * t0 * (3 - 2 * t0);
    float G = sin(atan2(p.y, p.x) - 0.5);
    col *= 1 + (G + 0.3) * Fx.z * S * lerp(0.6, 1.0, Misc.y);
    float nz = frac(sin(dot(i.uv * Size.xy * 1e-3, float2(12.9898, 78.233))) * 43758.5453) - 0.5;
    col += nz * 0.03;
    col = lerp(col, Misc.z > 0.5 ? float3(0.06, 0.06, 0.08) : float3(1, 1, 1), 0.06);
    return float4(saturate(col), 1);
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
    tint: [f32; 4],
    screen: [f32; 4],
    desk: [f32; 4],
    fx: [f32; 4],
}

pub struct Tex {
    pub tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    rtv: Option<ID3D11RenderTargetView>,
    pub w: u32,
    pub h: u32,
}

/// What a backdrop is made from on one monitor: a live capture, or the wallpaper
/// (`src` = None: a still picture, nothing captured).
pub struct Capture {
    pub mon: HMONITOR,
    pub wall: bool,
    rc: RECT,
    src: Option<(Direct3D11CaptureFramePool, GraphicsCaptureSession)>,
    pub pending: Arc<AtomicBool>,
    tex: Option<Tex>,
    /// Live only: the previous frame (changed areas) and a 1/4-size probe target for DIFF.
    prev: Option<(Tex, Tex)>,
    /// Wallpaper only: the whole monitor blurred once (sigma key, result, scratch).
    blurred: Option<(u32, Tex, Tex)>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some((pool, session)) = &self.src {
            let _ = session.Close();
            let _ = pool.Close();
        }
    }
}

/// One ordinary window captured on its own (Normal mode): what it shows, at 1/2 size.
pub struct WinCap {
    pub hwnd: isize,
    /// None: Windows would not capture it (it is then left out).
    src: Option<(Direct3D11CaptureFramePool, GraphicsCaptureSession)>,
    pending: Arc<AtomicBool>,
    tex: Option<Tex>,
}

impl Drop for WinCap {
    fn drop(&mut self) {
        if let Some((pool, session)) = &self.src {
            let _ = session.Close();
            let _ = pool.Close();
        }
    }
}

/// Something below the window being drawn, painted into its backdrop bottom to top.
pub enum Kind<'a> {
    /// A glass window (from its last picture: frame in its caption colour, then the client).
    Glass {
        t: &'a Target,
        client: RECT,
        caption: [f32; 3],
    },
    /// An ordinary window from its own capture (Normal mode).
    Win(isize),
}

/// Screen px; `vis` = the parts the windows above it (up to the glass one) leave visible.
pub struct Under<'a> {
    pub kind: Kind<'a>,
    pub frame: RECT,
    pub vis: Vec<RECT>,
}

/// Answer to "did this window's background really change?".
pub enum Probe {
    No,
    Yes,
    /// Asked the GPU; read with `Gpu::answer` a moment later (no waiting).
    Wait(ID3D11Query),
}

/// One app window.
pub struct Target {
    pub hwnd: HWND,
    pub w: u32,
    pub h: u32,
    pub dark: bool,
    pub shader: String,
    /// Accent colour (0..1) and the glass tint setting (0..1), read at attach.
    pub tint: [f32; 4],
    /// Liquid knobs 0..1 (refraction, edge width, edge light, blur); blur > 0 overrides the shader's.
    pub fx: [f32; 4],
    pub swap: IDXGISwapChain1,
    pub handle: HANDLE,
    content: Tex,
    small: (Tex, Tex),
    /// What the window showed last (other glass windows above paint it into their backdrop:
    /// capture cannot see it).
    last: Tex,
    pub has_last: std::cell::Cell<bool>,
    /// The blurred backdrop in `small` is still right (only the app's pixels changed).
    pub blur_ok: std::cell::Cell<bool>,
    /// Downscale of the blur (2, or 4 for strong blurs).
    down: u32,
    pub has_content: bool,
    /// Backdrop from the wallpaper instead of the live screen.
    pub wall: bool,
    /// Normal mode: wallpaper plus every window below, each captured on its own.
    pub wins: bool,
}

impl Drop for Target {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

pub struct Gpu {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    media: IDXGIFactoryMedia,
    wrt: IDirect3DDevice,
    vs: ID3D11VertexShader,
    ps_down: ID3D11PixelShader,
    ps_blur: ID3D11PixelShader,
    ps_content: ID3D11PixelShader,
    ps_fill: ID3D11PixelShader,
    ps_opaque: ID3D11PixelShader,
    ps_diff: ID3D11PixelShader,
    rs_scissor: ID3D11RasterizerState,
    /// Final passes by name, with their blur sigma (full-size px).
    finals: HashMap<String, (ID3D11PixelShader, f32)>,
    cb: ID3D11Buffer,
    samp: ID3D11SamplerState,
    blend: ID3D11BlendState,
    pub caps: Vec<Capture>,
    pub wins: Vec<WinCap>,
    t0: std::time::Instant,
}

fn compile(src: &str, entry: &str, target: &str) -> Result<ID3DBlob> {
    let (entry, target) = (format!("{entry}\0"), format!("{target}\0"));
    let (mut code, mut errs) = (None, None);
    let r = unsafe {
        D3DCompile(
            src.as_ptr() as _,
            src.len(),
            PCSTR(b"tb\0".as_ptr()),
            None,
            None,
            PCSTR(entry.as_ptr()),
            PCSTR(target.as_ptr()),
            0,
            0,
            &mut code,
            Some(&mut errs),
        )
    };
    if let Err(e) = r {
        if let Some(b) = errs {
            common::log::write(format_args!(
                "shader: {}",
                String::from_utf8_lossy(blob(&b)).trim_end_matches('\0')
            ));
        }
        return Err(e);
    }
    code.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
}

fn blob(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

/// Final-pass source: built in, or the user's file (name already validated).
fn final_source(name: &str) -> String {
    match name {
        "aero" => AERO.to_string(),
        "liquid" => LIQUID.to_string(),
        n => {
            let p = common::data_dir().join("shaders").join(format!("{n}.hlsl"));
            std::fs::read_to_string(&p).unwrap_or_else(|_| {
                common::log::write(format_args!(
                    "shader {n}: not found at {}, using aero",
                    p.display()
                ));
                AERO.to_string()
            })
        }
    }
}

impl Gpu {
    pub fn new() -> Result<Self> {
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            // look.ini compositor_gpu=power: the power-saving GPU (usually the integrated one).
            let adapter: Option<IDXGIAdapter1> = if common::look::text("compositor_gpu") == "power"
            {
                CreateDXGIFactory1::<IDXGIFactory6>()
                    .and_then(|f| {
                        f.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER)
                    })
                    .ok()
            } else {
                None
            };
            if let Some(a) = &adapter {
                if let Ok(d) = a.GetDesc1() {
                    let n = d
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(d.Description.len());
                    common::log::write(format_args!(
                        "gpu: {}",
                        String::from_utf16_lossy(&d.Description[..n])
                    ));
                }
            }
            D3D11CreateDevice(
                adapter
                    .as_ref()
                    .map(|a| a.cast::<IDXGIAdapter>())
                    .transpose()?
                    .as_ref(),
                if adapter.is_some() {
                    windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN
                } else {
                    D3D_DRIVER_TYPE_HARDWARE
                },
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
            let dev: ID3D11Device = dev.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            let dxgi: IDXGIDevice = dev.cast()?;
            let media: IDXGIFactoryMedia = dxgi.GetAdapter()?.GetParent()?;
            let wrt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let vs_b = compile(&format!("{HEADER}{VS}"), "vs", "vs_4_0")?;
            let mut vs = None;
            dev.CreateVertexShader(blob(&vs_b), None, Some(&mut vs))?;
            let mut cb = None;
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<Consts>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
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
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            dev.CreateBlendState(&bd, Some(&mut blend))?;
            let mut g = Gpu {
                ps_down: Self::pixel(&dev, DOWNSAMPLE)?,
                ps_blur: Self::pixel(&dev, BLUR)?,
                ps_content: Self::pixel(&dev, CONTENT)?,
                ps_fill: Self::pixel(&dev, FILL)?,
                ps_opaque: Self::pixel(&dev, OPAQUE)?,
                ps_diff: Self::pixel(&dev, DIFF)?,
                rs_scissor: {
                    let d = D3D11_RASTERIZER_DESC {
                        FillMode: D3D11_FILL_SOLID,
                        CullMode: D3D11_CULL_NONE,
                        ScissorEnable: true.into(),
                        DepthClipEnable: true.into(),
                        ..Default::default()
                    };
                    let mut r = None;
                    dev.CreateRasterizerState(&d, Some(&mut r))?;
                    r.unwrap()
                },
                dev,
                ctx,
                media,
                wrt,
                vs: vs.unwrap(),
                finals: HashMap::new(),
                cb: cb.unwrap(),
                samp: samp.unwrap(),
                blend: blend.unwrap(),
                caps: Vec::new(),
                wins: Vec::new(),
                t0: std::time::Instant::now(),
            };
            g.final_shader("aero")?;
            Ok(g)
        }
    }

    fn pixel(dev: &ID3D11Device, src: &str) -> Result<ID3D11PixelShader> {
        let b = compile(&format!("{HEADER}{src}"), "main", "ps_4_0")?;
        let mut p = None;
        unsafe { dev.CreatePixelShader(blob(&b), None, Some(&mut p))? };
        Ok(p.unwrap())
    }

    /// The final pass and its blur. A shader states its blur on a line `// blur: <px>`
    /// (default 8). A broken user shader: the log says why, aero stands in.
    fn final_shader(&mut self, name: &str) -> Result<(ID3D11PixelShader, f32)> {
        if let Some(p) = self.finals.get(name) {
            return Ok(p.clone());
        }
        let src = final_source(name);
        let sigma = |s: &str| {
            s.lines()
                .find_map(|l| {
                    l.trim()
                        .strip_prefix("// blur:")?
                        .trim()
                        .parse::<f32>()
                        .ok()
                })
                .unwrap_or(8.0)
                .clamp(0.5, 60.0)
        };
        let p = match Self::pixel(&self.dev, &src) {
            Ok(p) => (p, sigma(&src)),
            Err(_) => (Self::pixel(&self.dev, AERO)?, sigma(AERO)),
        };
        self.finals.insert(name.to_string(), p.clone());
        Ok(p)
    }

    fn tex(&self, w: u32, h: u32, rt: bool) -> Result<Tex> {
        unsafe {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w.max(1),
                Height: h.max(1),
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0
                    | if rt { D3D11_BIND_RENDER_TARGET.0 } else { 0 })
                    as u32,
                ..Default::default()
            };
            let mut t = None;
            self.dev.CreateTexture2D(&d, None, Some(&mut t))?;
            let tex: ID3D11Texture2D = t.unwrap();
            let mut srv = None;
            self.dev
                .CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            let mut rtv = None;
            if rt {
                self.dev
                    .CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
            }
            Ok(Tex {
                tex,
                srv: srv.unwrap(),
                rtv,
                w: w.max(1),
                h: h.max(1),
            })
        }
    }

    /// A swap chain on a composition surface handle for `hwnd` (the handle goes to its app).
    pub fn target(
        &mut self,
        hwnd: HWND,
        w: u32,
        h: u32,
        dark: bool,
        shader: &str,
        tint: [f32; 4],
        fx: [f32; 4],
    ) -> Result<Target> {
        // Strong blurs lose nothing at 1/4 size: 4x less work per move (iGPUs).
        let sig = if fx[3] > 0.0 {
            fx[3] * 40.0
        } else {
            self.final_shader(shader)?.1
        };
        let down = if sig >= 8.0 { 4 } else { DOWN };
        unsafe {
            let handle = DCompositionCreateSurfaceHandle(
                0x0003, /* COMPOSITIONOBJECT_ALL_ACCESS */
                None,
            )?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.max(1),
                Height: h.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swap = match self
                .media
                .CreateSwapChainForCompositionSurfaceHandle(&self.dev, handle, &desc, None)
            {
                Ok(s) => s,
                Err(e) => {
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                    return Err(e);
                }
            };
            self.final_shader(shader)?;
            let (sw, sh) = ((w / down).max(1), (h / down).max(1));
            Ok(Target {
                hwnd,
                w,
                h,
                dark,
                shader: shader.to_string(),
                tint,
                fx,
                swap,
                handle,
                content: self.tex(w, h, false)?,
                last: self.tex(w, h, true)?,
                has_last: std::cell::Cell::new(false),
                blur_ok: std::cell::Cell::new(false),
                down,
                small: (self.tex(sw, sh, true)?, self.tex(sw, sh, true)?),
                has_content: false,
                wall: false,
                wins: false,
            })
        }
    }

    pub fn resize(&self, t: &mut Target, w: u32, h: u32) -> Result<()> {
        unsafe {
            t.swap.ResizeBuffers(
                2,
                w.max(1),
                h.max(1),
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?
        };
        let (sw, sh) = ((w / t.down).max(1), (h / t.down).max(1));
        t.content = self.tex(w, h, false)?;
        t.last = self.tex(w, h, true)?;
        t.has_last.set(false);
        t.blur_ok.set(false);
        t.small = (self.tex(sw, sh, true)?, self.tex(sw, sh, true)?);
        t.w = w;
        t.h = h;
        t.has_content = false;
        Ok(())
    }

    /// New app pixels (premultiplied BGRA, top-down, t.w x t.h).
    pub fn upload(&self, t: &mut Target, px: *const u8) {
        unsafe {
            self.ctx
                .UpdateSubresource(&t.content.tex, 0, None, px as _, t.w * 4, 0)
        };
        t.has_content = true;
    }

    /// Make sure monitor `m` is being captured; frames are announced to `notify` as
    /// (msg, wParam = monitor).
    /// With `wall`, the monitor's wallpaper is loaded once instead.
    pub fn ensure_capture(
        &mut self,
        m: HMONITOR,
        wall: bool,
        notify: usize,
        msg: u32,
    ) -> Result<()> {
        if self.caps.iter().any(|c| c.mon == m && c.wall == wall) {
            return Ok(());
        }
        unsafe {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(m, &mut mi);
            if wall {
                let rc = mi.rcMonitor;
                let virt = RECT {
                    left: GetSystemMetrics(SM_XVIRTUALSCREEN),
                    top: GetSystemMetrics(SM_YVIRTUALSCREEN),
                    right: GetSystemMetrics(SM_XVIRTUALSCREEN)
                        + GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    bottom: GetSystemMetrics(SM_YVIRTUALSCREEN)
                        + GetSystemMetrics(SM_CYVIRTUALSCREEN),
                };
                let (w, h) = (
                    (rc.right - rc.left).max(1) as u32,
                    (rc.bottom - rc.top).max(1) as u32,
                );
                let px = crate::wall::pixels(rc, virt);
                let t = self.tex(w, h, false)?;
                self.ctx
                    .UpdateSubresource(&t.tex, 0, None, px.as_ptr() as _, w * 4, 0);
                self.caps.push(Capture {
                    mon: m,
                    wall: true,
                    rc,
                    src: None,
                    pending: Arc::new(AtomicBool::new(false)),
                    tex: Some(t),
                    prev: None,
                    blurred: None,
                });
                return Ok(());
            }
            let interop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForMonitor(m)?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &self.wrt,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                item.Size()?,
            )?;
            let pending = Arc::new(AtomicBool::new(false));
            let (p2, mv) = (pending.clone(), m.0 as usize);
            pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                if !p2.swap(true, Ordering::AcqRel) {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        notify as _,
                        msg,
                        mv,
                        0,
                    );
                }
                Ok(())
            }))?;
            let session = pool.CreateCaptureSession(&item)?;
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false);
            // Tell us what changed: a still screen then costs nothing (fails before 24H2: full frames).
            let _ = session.SetDirtyRegionMode(
                windows::Graphics::Capture::GraphicsCaptureDirtyRegionMode::ReportOnly,
            );
            session.StartCapture()?;
            self.caps.push(Capture {
                mon: m,
                wall: false,
                rc: mi.rcMonitor,
                src: Some((pool, session)),
                pending,
                tex: None,
                prev: None,
                blurred: None,
            });
        }
        Ok(())
    }

    /// Make sure window `h` is being captured; frames are announced to `notify` as
    /// (msg, wParam = h). Windows that refuse are remembered and left out.
    pub fn ensure_window(&mut self, h: isize, notify: usize, msg: u32) {
        if self.wins.iter().any(|w| w.hwnd == h) {
            return;
        }
        let pending = Arc::new(AtomicBool::new(false));
        let p2 = pending.clone();
        let make = || -> Result<(Direct3D11CaptureFramePool, GraphicsCaptureSession)> {
            let interop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(h as _))? };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &self.wrt,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                1,
                item.Size()?,
            )?;
            pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                if !p2.swap(true, Ordering::AcqRel) {
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            notify as _,
                            msg,
                            h as usize,
                            0,
                        )
                    };
                }
                Ok(())
            }))?;
            let session = pool.CreateCaptureSession(&item)?;
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture()?;
            Ok((pool, session))
        };
        let src = match make() {
            Ok(s) => Some(s),
            Err(e) => {
                common::log::write(format_args!("capture window {h:#x}: {e}"));
                None
            }
        };
        self.wins.push(WinCap {
            hwnd: h,
            src,
            pending,
            tex: None,
        });
    }

    /// Keep only the window captures in `keep`.
    pub fn prune_windows(&mut self, keep: &[isize]) {
        self.wins.retain(|w| keep.contains(&w.hwnd));
    }

    fn setup(&self) {
        unsafe {
            self.ctx
                .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetSamplers(0, Some(&[Some(self.samp.clone())]));
            self.ctx
                .PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        }
    }

    /// Take window `h`'s newest frame (at 1/2 size). False = nothing new.
    pub fn win_frame(&mut self, h: isize) -> Result<bool> {
        let Some(i) = self.wins.iter().position(|w| w.hwnd == h) else {
            return Ok(false);
        };
        self.wins[i].pending.store(false, Ordering::Release);
        let Some(pool) = self.wins[i].src.as_ref().map(|s| s.0.clone()) else {
            return Ok(false);
        };
        let mut got: Option<windows::Graphics::Capture::Direct3D11CaptureFrame> = None;
        while let Ok(f) = pool.TryGetNextFrame() {
            if let Some(old) = got.replace(f) {
                let _ = old.Close();
            }
        }
        let Some(f) = got else {
            return Ok(false);
        };
        unsafe {
            let size = f.ContentSize()?;
            let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            let src: ID3D11Texture2D = access.GetInterface()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            let (cw, ch) = (
                (size.Width.max(1) as u32).min(d.Width),
                (size.Height.max(1) as u32).min(d.Height),
            );
            let (hw, hh) = ((cw / 2).max(1), (ch / 2).max(1));
            if self.wins[i].tex.as_ref().map(|t| (t.w, t.h)) != Some((hw, hh)) {
                self.wins[i].tex = Some(self.tex(hw, hh, true)?);
            }
            // The frame's own view if it allows one, else through a copy.
            let mut srv = None;
            let tmp;
            let view = if self
                .dev
                .CreateShaderResourceView(&src, None, Some(&mut srv))
                .is_ok()
            {
                srv.unwrap()
            } else {
                tmp = self.tex(d.Width, d.Height, false)?;
                self.ctx.CopyResource(&tmp.tex, &src);
                tmp.srv.clone()
            };
            let c = Consts {
                region: [0.0, 0.0, cw as f32, ch as f32],
                size: [hw as f32, hh as f32, d.Width as f32, d.Height as f32],
                ..Default::default()
            };
            self.setup();
            let dst = self.wins[i].tex.as_ref().unwrap();
            self.pass(
                &self.ps_down,
                dst.rtv.as_ref().unwrap(),
                (hw as f32, hh as f32),
                [Some(view), None, None],
                &c,
                false,
            );
            let _ = f.Close();
            if size.Width as u32 != d.Width || size.Height as u32 != d.Height {
                pool.Recreate(
                    &self.wrt,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    1,
                    size,
                )?;
            }
        }
        Ok(true)
    }

    /// Keep only the captures some window is on.
    pub fn prune_captures(&mut self, used: &[(HMONITOR, bool)]) {
        self.caps.retain(|c| used.contains(&(c.mon, c.wall)));
    }

    /// The wallpaper changed: drop the pictures (`ensure_capture` loads them again).
    pub fn drop_wallpapers(&mut self) {
        self.caps.retain(|c| !c.wall);
    }

    /// Copy the newest frame of monitor `m`. False = nothing new.
    /// Copy the newest frame of monitor `m`. For each of `regions` (screen px): did its
    /// pixels really change? (Windows also reports our own hidden windows' redraws as changes;
    /// trusting that would redraw forever.)
    pub fn on_frame(&mut self, m: HMONITOR, regions: &[RECT]) -> Result<Vec<Probe>> {
        let Some(i) = self.caps.iter().position(|c| c.mon == m && !c.wall) else {
            return Ok(Vec::new());
        };
        self.caps[i].pending.store(false, Ordering::Release);
        let Some(pool) = self.caps[i].src.as_ref().map(|s| s.0.clone()) else {
            return Ok(Vec::new());
        };
        // All frames since the last call: the newest one's pixels, every one's changed areas.
        let all = RECT {
            left: -(1 << 28),
            top: -(1 << 28),
            right: 1 << 28,
            bottom: 1 << 28,
        };
        let rc = self.caps[i].rc;
        let mut dirty: Vec<RECT> = Vec::new();
        let mut got: Option<windows::Graphics::Capture::Direct3D11CaptureFrame> = None;
        while let Ok(f) = pool.TryGetNextFrame() {
            match f.DirtyRegions() {
                Ok(v) => {
                    for r in v {
                        dirty.push(RECT {
                            left: r.X,
                            top: r.Y,
                            right: r.X + r.Width,
                            bottom: r.Y + r.Height,
                        });
                    }
                }
                Err(_) => dirty.push(all),
            }
            if let Some(old) = got.replace(f) {
                let _ = old.Close();
            }
        }
        let Some(f) = got else {
            return Ok(Vec::new());
        };
        let none = || regions.iter().map(|_| Probe::No).collect::<Vec<_>>();
        unsafe {
            let size = f.ContentSize()?;
            let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            let src: ID3D11Texture2D = access.GetInterface()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            let (w, h) = (d.Width, d.Height);
            let _ = f.Close();
            if size.Width as u32 != w || size.Height as u32 != h {
                pool.Recreate(
                    &self.wrt,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    size,
                )?;
            }
            if self.caps[i].tex.as_ref().map(|c| (c.w, c.h)) != Some((w, h)) {
                // First frame or new size: take all of it, everyone redraws.
                let t = self.tex(w, h, false)?;
                self.ctx.CopyResource(&t.tex, &src);
                self.caps[i].tex = Some(t);
                self.caps[i].prev = Some((
                    self.tex(w, h, false)?,
                    self.tex((w / 4).max(1), (h / 4).max(1), true)?,
                ));
                return Ok(regions.iter().map(|_| Probe::Yes).collect());
            }
            let whole = dirty.iter().any(|r| r.left == all.left);
            let boxes: Vec<D3D11_BOX> = if whole {
                vec![D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: w,
                    bottom: h,
                    back: 1,
                }]
            } else {
                dirty
                    .iter()
                    .map(|r| D3D11_BOX {
                        left: r.left.clamp(0, w as i32) as u32,
                        top: r.top.clamp(0, h as i32) as u32,
                        front: 0,
                        right: r.right.clamp(0, w as i32) as u32,
                        bottom: r.bottom.clamp(0, h as i32) as u32,
                        back: 1,
                    })
                    .filter(|b| b.right > b.left && b.bottom > b.top)
                    .collect()
            };
            if boxes.is_empty() {
                return Ok(none());
            }
            let cap = &self.caps[i];
            let (Some(cur), Some((prev, probe))) = (cap.tex.as_ref(), cap.prev.as_ref()) else {
                return Ok(none());
            };
            // Old pixels aside, new ones in: only the changed areas (bandwidth on iGPUs).
            for b in &boxes {
                self.ctx.CopySubresourceRegion(
                    &prev.tex,
                    0,
                    b.left,
                    b.top,
                    0,
                    &cur.tex,
                    0,
                    Some(b),
                );
                self.ctx
                    .CopySubresourceRegion(&cur.tex, 0, b.left, b.top, 0, &src, 0, Some(b));
            }
            let mut out = Vec::with_capacity(regions.len());
            for r in regions {
                // This region's share of the changed areas, in probe px (1/4).
                let (l, t, rr, bb) = (
                    r.left - rc.left,
                    r.top - rc.top,
                    r.right - rc.left,
                    r.bottom - rc.top,
                );
                let sc: Vec<RECT> = boxes
                    .iter()
                    .map(|b| RECT {
                        left: (b.left as i32).max(l) / 4,
                        top: (b.top as i32).max(t) / 4,
                        right: ((b.right as i32).min(rr) + 3) / 4,
                        bottom: ((b.bottom as i32).min(bb) + 3) / 4,
                    })
                    .filter(|s| s.right > s.left && s.bottom > s.top)
                    .collect();
                out.push(if sc.is_empty() {
                    Probe::No
                } else {
                    self.differs(prev, cur, probe, &sc)?
                });
            }
            self.ctx.Flush(); // start the GPU on the checks now
            Ok(out)
        }
    }

    /// Ask the GPU: any pixel different between `a` and `b` inside the scissor rects (probe px)?
    fn differs(&self, a: &Tex, b: &Tex, probe: &Tex, sc: &[RECT]) -> Result<Probe> {
        unsafe {
            let d = D3D11_QUERY_DESC {
                Query: D3D11_QUERY_OCCLUSION,
                MiscFlags: 0,
            };
            let mut q = None;
            self.dev.CreateQuery(&d, Some(&mut q))?;
            let q: ID3D11Query = q.unwrap();
            self.ctx
                .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.RSSetState(&self.rs_scissor);
            self.ctx
                .OMSetRenderTargets(Some(&[Some(probe.rtv.clone().unwrap())]), None);
            self.ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            let v = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: probe.w as f32,
                Height: probe.h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            self.ctx.RSSetViewports(Some(&[v]));
            self.ctx.PSSetShader(&self.ps_diff, None);
            self.ctx
                .PSSetShaderResources(0, Some(&[Some(a.srv.clone()), Some(b.srv.clone()), None]));
            self.ctx.Begin(&q);
            // One rect per draw: D3D11 clips to scissor 0 only (one viewport).
            for r in sc.iter() {
                self.ctx.RSSetScissorRects(Some(std::slice::from_ref(r)));
                self.ctx.Draw(3, 0);
            }
            self.ctx.End(&q);
            self.ctx.PSSetShaderResources(0, Some(&[None, None, None]));
            self.ctx.OMSetRenderTargets(None, None);
            self.ctx.RSSetState(None);
            Ok(Probe::Wait(q))
        }
    }

    /// The GPU's answer to a `Probe::Wait`: None = not yet.
    pub fn answer(&self, q: &ID3D11Query) -> Option<bool> {
        let mut n = u64::MAX;
        unsafe {
            let _ = self.ctx.GetData(
                q,
                Some(&mut n as *mut u64 as _),
                8,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            );
        }
        (n != u64::MAX).then_some(n != 0)
    }
    fn consts(&self, t: &Target, rc: &RECT, cap: &Tex, dir: [f32; 3]) -> Consts {
        unsafe {
            let mut p = POINT::default();
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(t.hwnd, &mut p);
            let mut cur = POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur);
            let focus = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == t.hwnd;
            let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(t.hwnd).max(96);
            let (mx, my) = ((cur.x - p.x) as f32, (cur.y - p.y) as f32);
            let inside = mx >= 0.0 && my >= 0.0 && mx < t.w as f32 && my < t.h as f32;
            Consts {
                region: [
                    (p.x - rc.left) as f32,
                    (p.y - rc.top) as f32,
                    t.w as f32,
                    t.h as f32,
                ],
                size: [t.w as f32, t.h as f32, cap.w as f32, cap.h as f32],
                misc: [
                    self.t0.elapsed().as_secs_f32(),
                    if focus { 1.0 } else { 0.0 },
                    if t.dark { 1.0 } else { 0.0 },
                    dpi as f32 / 96.0,
                ],
                mouse: [mx, my, if inside { 1.0 } else { 0.0 }, 0.0],
                dir: [dir[0], dir[1], dir[2], 0.0],
                tint: t.tint,
                screen: [
                    p.x as f32,
                    p.y as f32,
                    GetSystemMetrics(SM_CXVIRTUALSCREEN) as f32,
                    GetSystemMetrics(SM_CYVIRTUALSCREEN) as f32,
                ],
                desk: [
                    GetSystemMetrics(SM_XVIRTUALSCREEN) as f32,
                    GetSystemMetrics(SM_YVIRTUALSCREEN) as f32,
                    0.0,
                    0.0,
                ],
                fx: t.fx,
            }
        }
    }

    fn pass(
        &self,
        ps: &ID3D11PixelShader,
        rtv: &ID3D11RenderTargetView,
        vp: (f32, f32),
        srvs: [Option<ID3D11ShaderResourceView>; 3],
        c: &Consts,
        blend: bool,
    ) {
        unsafe {
            self.ctx
                .UpdateSubresource(&self.cb, 0, None, c as *const Consts as _, 0, 0);
            self.ctx
                .OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            self.ctx.OMSetBlendState(
                if blend { Some(&self.blend) } else { None },
                None,
                0xFFFF_FFFF,
            );
            let v = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: vp.0,
                Height: vp.1,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            self.ctx.RSSetViewports(Some(&[v]));
            self.ctx.PSSetShader(ps, None);
            self.ctx.PSSetShaderResources(0, Some(&srvs));
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None, None, None]));
            self.ctx.OMSetRenderTargets(None, None);
        }
    }

    /// Paint the glass windows below `t` into `dst` (t's client area at dst's size).
    fn overlay(&self, t: &Target, dst: &Tex, under: &[Under], c: &Consts) {
        if under.is_empty() {
            return;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(t.hwnd, &mut p);
        }
        let (kx, ky) = (dst.w as f32 / t.w as f32, dst.h as f32 / t.h as f32);
        let map = |r: &RECT| {
            (
                (r.left - p.x) as f32 * kx,
                (r.top - p.y) as f32 * ky,
                (r.right - p.x) as f32 * kx,
                (r.bottom - p.y) as f32 * ky,
            )
        };
        let rects: Vec<Vec<RECT>> = under
            .iter()
            .map(|u| {
                u.vis
                    .iter()
                    .map(|r| {
                        let (l, t2, rr, b) = map(r);
                        RECT {
                            left: l.floor().max(0.0) as i32,
                            top: t2.floor().max(0.0) as i32,
                            right: (rr.ceil() as i32).min(dst.w as i32),
                            bottom: (b.ceil() as i32).min(dst.h as i32),
                        }
                    })
                    .filter(|r| r.right > r.left && r.bottom > r.top)
                    .collect()
            })
            .collect();
        unsafe {
            self.ctx.RSSetState(&self.rs_scissor);
            self.ctx
                .OMSetRenderTargets(Some(&[Some(dst.rtv.clone().unwrap())]), None);
            self.ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            for (u, sc) in under.iter().zip(&rects) {
                if sc.is_empty() {
                    continue;
                }
                let (gt, client, caption) = match &u.kind {
                    Kind::Glass { t, client, caption } => (Some(*t), *client, *caption),
                    Kind::Win(h) => {
                        // Its own capture over its frame.
                        let Some(tex) = self
                            .wins
                            .iter()
                            .find(|w| w.hwnd == *h)
                            .and_then(|w| w.tex.as_ref())
                        else {
                            continue;
                        };
                        let (l, t2, rr, b) = map(&u.frame);
                        let v = D3D11_VIEWPORT {
                            TopLeftX: l,
                            TopLeftY: t2,
                            Width: (rr - l).max(1.0),
                            Height: (b - t2).max(1.0),
                            MinDepth: 0.0,
                            MaxDepth: 1.0,
                        };
                        self.ctx.RSSetViewports(Some(&[v]));
                        self.ctx.PSSetShader(&self.ps_opaque, None);
                        self.ctx
                            .PSSetShaderResources(0, Some(&[None, None, Some(tex.srv.clone())]));
                        // One rect per draw: D3D11 clips to scissor 0 only (one viewport).
                        for r in sc.iter() {
                            self.ctx.RSSetScissorRects(Some(std::slice::from_ref(r)));
                            self.ctx.Draw(3, 0);
                        }
                        continue;
                    }
                };
                let gt = gt.unwrap();
                for (area, fill) in [(&u.frame, true), (&client, false)] {
                    if !fill && !gt.has_last.get() {
                        continue;
                    }
                    let (l, t2, rr, b) = map(area);
                    let v = D3D11_VIEWPORT {
                        TopLeftX: l,
                        TopLeftY: t2,
                        Width: (rr - l).max(1.0),
                        Height: (b - t2).max(1.0),
                        MinDepth: 0.0,
                        MaxDepth: 1.0,
                    };
                    let mut cc = *c;
                    cc.tint = [caption[0], caption[1], caption[2], 1.0];
                    self.ctx
                        .UpdateSubresource(&self.cb, 0, None, &cc as *const Consts as _, 0, 0);
                    self.ctx.RSSetViewports(Some(&[v]));
                    if fill {
                        self.ctx.PSSetShader(&self.ps_fill, None);
                        self.ctx.PSSetShaderResources(0, Some(&[None, None, None]));
                    } else {
                        self.ctx.PSSetShader(&self.ps_content, None);
                        self.ctx.PSSetShaderResources(
                            0,
                            Some(&[None, None, Some(gt.last.srv.clone())]),
                        );
                    }
                    // One rect per draw: D3D11 clips to scissor 0 only (one viewport).
                    for r in sc.iter() {
                        self.ctx.RSSetScissorRects(Some(std::slice::from_ref(r)));
                        self.ctx.Draw(3, 0);
                    }
                }
            }
            self.ctx.PSSetShaderResources(0, Some(&[None, None, None]));
            self.ctx.OMSetRenderTargets(None, None);
            self.ctx.RSSetState(None);
        }
    }

    /// Performance mode: blur monitor `m`'s wallpaper once at `sigma` (low-res px); window
    /// moves then only cut their part out of it.
    fn wall_blur(&mut self, t: &Target, m: HMONITOR, sigma: f32) -> Result<()> {
        let key = (sigma * 100.0) as u32;
        let Some(i) = self.caps.iter().position(|c| c.mon == m && c.wall) else {
            return Ok(());
        };
        if self.caps[i].blurred.as_ref().is_some_and(|b| b.0 == key) {
            return Ok(());
        }
        let Some(ct) = self.caps[i].tex.as_ref() else {
            return Ok(());
        };
        let (fw, fh) = (ct.w, ct.h);
        let (w, h) = ((fw / DOWN).max(1), (fh / DOWN).max(1));
        let (a, b) = (self.tex(w, h, true)?, self.tex(w, h, true)?);
        let ct = self.caps[i].tex.as_ref().unwrap();
        let rc = self.caps[i].rc;
        let vp = (w as f32, h as f32);
        let whole = |mut c: Consts| {
            c.region = [0.0, 0.0, fw as f32, fh as f32];
            c
        };
        let c = whole(self.consts(t, &rc, ct, [0.0, 0.0, 0.0]));
        self.pass(
            &self.ps_down,
            a.rtv.as_ref().unwrap(),
            vp,
            [Some(ct.srv.clone()), None, None],
            &c,
            false,
        );
        let c = whole(self.consts(t, &rc, ct, [1.0 / w as f32, 0.0, sigma]));
        self.pass(
            &self.ps_blur,
            b.rtv.as_ref().unwrap(),
            vp,
            [Some(a.srv.clone()), None, None],
            &c,
            false,
        );
        let c = whole(self.consts(t, &rc, ct, [0.0, 1.0 / h as f32, sigma]));
        self.pass(
            &self.ps_blur,
            a.rtv.as_ref().unwrap(),
            vp,
            [Some(b.srv.clone()), None, None],
            &c,
            false,
        );
        self.caps[i].blurred = Some((key, a, b));
        Ok(())
    }

    /// Backdrop + the app's pixels into `rtv` (t.w x t.h). False = no frame of its monitor yet.
    fn draw(&mut self, t: &Target, rtv: &ID3D11RenderTargetView, under: &[Under]) -> Result<bool> {
        let m = unsafe { MonitorFromWindow(t.hwnd, MONITOR_DEFAULTTONEAREST) };
        // Normal mode starts from the wallpaper picture, windows painted over it.
        let pic = t.wall || t.wins;
        if !self
            .caps
            .iter()
            .any(|c| c.mon == m && c.wall == pic && c.tex.is_some())
        {
            return Ok(false);
        }
        let (ps, sigma) = self.final_shader(&t.shader)?;
        let sigma = if t.fx[3] > 0.0 { t.fx[3] * 40.0 } else { sigma } / t.down as f32;
        self.setup();
        if t.wall {
            self.wall_blur(t, m, sigma)?;
        }
        let cap = self
            .caps
            .iter()
            .find(|c| c.mon == m && c.wall == pic)
            .unwrap();
        let ct = cap.tex.as_ref().unwrap();
        let (a, b) = &t.small;
        let small = (a.w as f32, a.h as f32);
        let c = self.consts(t, &cap.rc, ct, [0.0, 0.0, 0.0]);
        if t.blur_ok.get() {
            // Backdrop unchanged: reuse the blur, redo only the final passes.
        } else if let Some((_, bl, _)) = cap.blurred.as_ref().filter(|_| t.wall) {
            // Performance mode: cut this window's part out of the blurred wallpaper.
            self.pass(
                &self.ps_down,
                a.rtv.as_ref().unwrap(),
                small,
                [Some(bl.srv.clone()), None, None],
                &c,
                false,
            );
        } else {
            self.pass(
                &self.ps_down,
                a.rtv.as_ref().unwrap(),
                small,
                [Some(ct.srv.clone()), None, None],
                &c,
                false,
            );
            self.overlay(t, a, under, &c);
            let c = self.consts(t, &cap.rc, ct, [1.0 / a.w as f32, 0.0, sigma]);
            self.pass(
                &self.ps_blur,
                b.rtv.as_ref().unwrap(),
                small,
                [Some(a.srv.clone()), None, None],
                &c,
                false,
            );
            let c = self.consts(t, &cap.rc, ct, [0.0, 1.0 / a.h as f32, sigma]);
            self.pass(
                &self.ps_blur,
                a.rtv.as_ref().unwrap(),
                small,
                [Some(b.srv.clone()), None, None],
                &c,
                false,
            );
        }
        t.blur_ok.set(true);
        let c = self.consts(t, &cap.rc, ct, [0.0, 0.0, 0.0]);
        let full = (t.w as f32, t.h as f32);
        self.pass(
            &ps,
            rtv,
            full,
            [Some(ct.srv.clone()), Some(a.srv.clone()), None],
            &c,
            false,
        );
        if t.has_content {
            self.pass(
                &self.ps_content,
                rtv,
                full,
                [None, None, Some(t.content.srv.clone())],
                &c,
                true,
            );
        }
        Ok(true)
    }

    /// Draw and present one window.
    pub fn present(&mut self, t: &Target, under: &[Under]) -> Result<()> {
        unsafe {
            if self.draw(t, t.last.rtv.as_ref().unwrap(), under)? {
                let buf: ID3D11Texture2D = t.swap.GetBuffer(0)?;
                self.ctx.CopyResource(&buf, &t.last.tex);
                t.has_last.set(true);
                t.swap.Present(0, DXGI_PRESENT(0)).ok()?;
            }
        }
        Ok(())
    }

    /// Test aid: what the window shows, as a BMP.
    pub fn dump(&mut self, t: &Target, under: &[Under], path: &std::path::Path) -> Result<()> {
        let out = self.tex(t.w, t.h, true)?;
        if !self.draw(t, out.rtv.as_ref().unwrap(), under)? {
            return Ok(());
        }
        unsafe {
            let d = D3D11_TEXTURE2D_DESC {
                Width: t.w,
                Height: t.h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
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
            let mut px = Vec::with_capacity((t.w * t.h * 4) as usize);
            for y in 0..t.h as usize {
                let row = std::slice::from_raw_parts(
                    (m.pData as *const u8).add(y * m.RowPitch as usize),
                    (t.w * 4) as usize,
                );
                px.extend(row.chunks(4).flat_map(|p| [p[0], p[1], p[2], 255]));
            }
            self.ctx.Unmap(&st, 0);
            let mut f = Vec::with_capacity(px.len() + 54);
            f.extend_from_slice(b"BM");
            f.extend_from_slice(&(54 + px.len() as u32).to_le_bytes());
            f.extend_from_slice(&[0; 4]);
            f.extend_from_slice(&54u32.to_le_bytes());
            f.extend_from_slice(&40u32.to_le_bytes());
            f.extend_from_slice(&t.w.to_le_bytes());
            f.extend_from_slice(&(-(t.h as i32)).to_le_bytes());
            f.extend_from_slice(&[1, 0, 32, 0]);
            f.extend_from_slice(&[0; 24]);
            f.extend_from_slice(&px);
            let _ = std::fs::write(path, f);
        }
        Ok(())
    }
}
