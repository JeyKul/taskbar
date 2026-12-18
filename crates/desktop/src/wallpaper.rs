//! The wallpaper, drawn by us: since Windows 8, Explorer paints it, not user32, so
//! without Explorer PaintDesktop only gives the background color. Rendered once with
//! GDI+ into a screen-sized bitmap (Control Panel\Desktop: WallPaper, WallpaperStyle),
//! then every paint is a BitBlt.

use common::wide;
use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::Gdi::{GetSysColor, COLOR_DESKTOP};
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

struct Cache {
    bmp: HBITMAP,
    w: i32,
    h: i32,
}

thread_local! {
    static CACHE: RefCell<Option<Cache>> = const { RefCell::new(None) };
}

fn reg(name: &str) -> String {
    let key = wide(r"Control Panel\Desktop");
    let val = wide(name);
    let mut buf = [0u16; 520];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr() as _,
            &mut size,
        )
    };
    if r != 0 {
        return String::new();
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&buf[..n])
}

/// GDI+ only lives while rendering (it keeps a few MB of heap and a thread).
fn startup() -> usize {
    let mut token = 0usize;
    let input = GdiplusStartupInput {
        GdiplusVersion: 1,
        DebugEventCallback: 0,
        SuppressBackgroundThread: 0,
        SuppressExternalCodecs: 0,
    };
    unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
    token
}

/// Drop the cached bitmap (wallpaper or screen size changed).
pub fn reset() {
    CACHE.with(|c| {
        if let Some(old) = c.borrow_mut().take() {
            unsafe { DeleteObject(old.bmp) };
        }
    });
}

fn render(w: i32, h: i32) -> HBITMAP {
    unsafe {
        let screen = GetDC(null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        ReleaseDC(null_mut(), screen);
        let old = SelectObject(dc, bmp);
        let brush = CreateSolidBrush(GetSysColor(COLOR_DESKTOP));
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            brush,
        );
        DeleteObject(brush);

        let path = reg("WallPaper");
        let style: i32 = reg("WallpaperStyle").parse().unwrap_or(10);
        let tile = reg("TileWallpaper") == "1";
        if !path.is_empty() {
            let token = startup();
            let p = wide(&path);
            let mut img: *mut GpBitmap = null_mut();
            let st = GdipCreateBitmapFromFile(p.as_ptr(), &mut img);
            common::slog!("wallpaper {path} style {style}: status {st}, {w}x{h}");
            if st == 0 && !img.is_null() {
                let (mut iw, mut ih) = (0u32, 0u32);
                GdipGetImageWidth(img as _, &mut iw);
                GdipGetImageHeight(img as _, &mut ih);
                let mut g: *mut GpGraphics = null_mut();
                GdipCreateFromHDC(dc, &mut g);
                GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                let (iw, ih) = (iw.max(1) as f64, ih.max(1) as f64);
                let draw = |x: f64, y: f64, dw: f64, dh: f64| {
                    GdipDrawImageRectI(
                        g,
                        img as _,
                        x.round() as i32,
                        y.round() as i32,
                        dw.round() as i32,
                        dh.round() as i32,
                    );
                };
                // Like Explorer: every monitor gets the whole picture, except Span (22) and
                // Tile, which run across the whole virtual screen.
                let areas: Vec<RECT> = if style == 22 || (style == 0 && tile) {
                    vec![RECT {
                        left: 0,
                        top: 0,
                        right: w,
                        bottom: h,
                    }]
                } else {
                    monitor_rects()
                };
                for a in areas {
                    let (ox, oy, fw, fh) = (
                        a.left as f64,
                        a.top as f64,
                        (a.right - a.left) as f64,
                        (a.bottom - a.top) as f64,
                    );
                    // Clip, so Fill does not spill onto the neighbour monitor.
                    GdipSetClipRectI(
                        g,
                        a.left,
                        a.top,
                        a.right - a.left,
                        a.bottom - a.top,
                        CombineModeReplace,
                    );
                    match (style, tile) {
                        (0, true) => {
                            let mut y = 0.0;
                            while y < fh {
                                let mut x = 0.0;
                                while x < fw {
                                    draw(ox + x, oy + y, iw, ih);
                                    x += iw;
                                }
                                y += ih;
                            }
                        }
                        (2, _) => draw(ox, oy, fw, fh), // stretch
                        (6, _) => {
                            // fit
                            let s = (fw / iw).min(fh / ih);
                            draw(
                                ox + (fw - iw * s) / 2.0,
                                oy + (fh - ih * s) / 2.0,
                                iw * s,
                                ih * s,
                            );
                        }
                        (0, false) => draw(ox + (fw - iw) / 2.0, oy + (fh - ih) / 2.0, iw, ih), // center
                        _ => {
                            // fill (10) and span (22): cover, centered
                            let s = (fw / iw).max(fh / ih);
                            draw(
                                ox + (fw - iw * s) / 2.0,
                                oy + (fh - ih * s) / 2.0,
                                iw * s,
                                ih * s,
                            );
                        }
                    }
                }
                GdipDeleteGraphics(g);
                GdipDisposeImage(img as _);
            }
            GdiplusShutdown(token);
        }
        SelectObject(dc, old);
        DeleteDC(dc);
        bmp
    }
}

/// Paint the wallpaper into `dc`, whose (0,0) is the virtual screen's top-left corner.
pub fn paint(dc: HDC) {
    let (w, h) = unsafe {
        (
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let _ = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        )
    };
    let bmp = CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if !matches!(&*c, Some(k) if k.w == w && k.h == h) {
            if let Some(old) = c.take() {
                unsafe { DeleteObject(old.bmp) };
            }
            *c = Some(Cache {
                bmp: render(w, h),
                w,
                h,
            });
        }
        c.as_ref().map(|k| k.bmp).unwrap_or(null_mut())
    });
    unsafe {
        let mem = CreateCompatibleDC(dc);
        let old = SelectObject(mem, bmp);
        BitBlt(dc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteDC(mem);
    }
    let _ = (null::<u8>(), unsafe { zeroed::<RECT>() });
}

/// Monitor rects relative to the virtual screen's top-left corner (our bitmap's origin).
fn monitor_rects() -> Vec<RECT> {
    unsafe extern "system" fn cb(_: HMONITOR, _: HDC, r: *mut RECT, lp: isize) -> i32 {
        (*(lp as *mut Vec<RECT>)).push(*r);
        1
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(cb), &mut v as *mut _ as isize) };
    let (vx, vy) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        )
    };
    for r in &mut v {
        *r = RECT {
            left: r.left - vx,
            top: r.top - vy,
            right: r.right - vx,
            bottom: r.bottom - vy,
        };
    }
    if v.is_empty() {
        let (w, h) = unsafe {
            (
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        v.push(RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        });
    }
    v
}
