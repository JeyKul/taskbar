//! Wallpaper backdrop source: the desktop picture as Windows lays it out on one monitor.
//! Nothing is captured, so app windows need no capture exclusion (screenshots show them).

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{GENERIC_READ, RECT};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::UI::Shell::*;

/// Opaque BGRA pixels of monitor `rc` (`virt` = the virtual desktop, for spanned pictures).
/// Falls back to the desktop background colour (or black).
pub fn pixels(rc: RECT, virt: RECT) -> Vec<u32> {
    let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
    let mut out = vec![0xFF00_0000u32; (w * h) as usize];
    if let Err(e) = unsafe { draw(&mut out, rc, virt) } {
        common::log::write(format_args!("wallpaper: {e}"));
    }
    out
}

unsafe fn draw(out: &mut [u32], rc: RECT, virt: RECT) -> Result<()> {
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    let (file, pos, bg) = shell_pick(rc).unwrap_or_else(classic_pick);
    out.fill(0xFF00_0000 | (bg & 0xFF) << 16 | (bg & 0xFF00) | (bg >> 16) & 0xFF);
    if file.is_empty() {
        return Ok(()); // solid colour
    }
    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)?;
    let name = common::wide(&file);
    let dec = wic.CreateDecoderFromFilename(
        PCWSTR(name.as_ptr()),
        None,
        GENERIC_READ,
        WICDecodeMetadataCacheOnDemand,
    )?;
    let frame = dec.GetFrame(0)?;
    let conv = wic.CreateFormatConverter()?;
    conv.Initialize(
        &frame,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapDitherTypeNone,
        None,
        0.0,
        WICBitmapPaletteTypeCustom,
    )?;
    let (mut iw, mut ih) = (0u32, 0u32);
    conv.GetSize(&mut iw, &mut ih)?;
    if iw == 0 || ih == 0 || iw as u64 * ih as u64 > 1 << 28 {
        return Ok(());
    }
    // Area the picture is laid out in, and this monitor's offset inside it.
    let area = if pos == DWPOS_SPAN { virt } else { rc };
    let (aw, ah) = (
        (area.right - area.left) as f64,
        (area.bottom - area.top) as f64,
    );
    let (mx, my) = (rc.left - area.left, rc.top - area.top);
    let (fw, fh) = (iw as f64, ih as f64);
    let (sx, sy) = match pos {
        DWPOS_CENTER | DWPOS_TILE => (1.0, 1.0),
        DWPOS_STRETCH => (aw / fw, ah / fh),
        DWPOS_FIT => {
            let s = (aw / fw).min(ah / fh);
            (s, s)
        }
        _ => {
            let s = (aw / fw).max(ah / fh); // fill, span
            (s, s)
        }
    };
    let (sw, sh) = (
        ((fw * sx).round() as i32).max(1),
        ((fh * sy).round() as i32).max(1),
    );
    if pos == DWPOS_TILE {
        let mut img = vec![0u32; (iw * ih) as usize];
        conv.CopyPixels(std::ptr::null(), iw * 4, as_bytes(&mut img))?;
        for y in 0..h {
            for x in 0..w {
                let (ix, iy) = ((x + mx) as u32 % iw, (y + my) as u32 % ih);
                out[(y * w + x) as usize] = img[(iy * iw + ix) as usize] | 0xFF00_0000;
            }
        }
        return Ok(());
    }
    // Centered picture; copy only the part that falls on this monitor.
    let (ox, oy) = ((aw as i32 - sw) / 2, (ah as i32 - sh) / 2);
    let (x0, y0) = ((mx - ox).max(0), (my - oy).max(0));
    let (x1, y1) = ((mx - ox + w).min(sw), (my - oy + h).min(sh));
    if x1 <= x0 || y1 <= y0 {
        return Ok(());
    }
    let scaler = wic.CreateBitmapScaler()?;
    scaler.Initialize(&conv, sw as u32, sh as u32, WICBitmapInterpolationModeFant)?;
    let (cw, ch) = (x1 - x0, y1 - y0);
    let mut part = vec![0u32; (cw * ch) as usize];
    let r = WICRect {
        X: x0,
        Y: y0,
        Width: cw,
        Height: ch,
    };
    scaler.CopyPixels(&r, cw as u32 * 4, as_bytes(&mut part))?;
    let (dx, dy) = (x0 - (mx - ox), y0 - (my - oy));
    for y in 0..ch {
        let d = ((y + dy) * w + dx) as usize;
        let s = (y * cw) as usize;
        for (o, p) in out[d..d + cw as usize]
            .iter_mut()
            .zip(&part[s..s + cw as usize])
        {
            *o = *p | 0xFF00_0000;
        }
    }
    Ok(())
}

/// Per-monitor wallpaper from the shell (served by Explorer; fails without it).
unsafe fn shell_pick(rc: RECT) -> Option<(String, DESKTOP_WALLPAPER_POSITION, u32)> {
    let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).ok()?;
    let bg = dw.GetBackgroundColor().map(|c| c.0).unwrap_or(0);
    let pos = dw.GetPosition().unwrap_or(DWPOS_FILL);
    let mut file = String::new();
    for i in 0..dw.GetMonitorDevicePathCount().ok()? {
        let Ok(id) = dw.GetMonitorDevicePathAt(i) else {
            continue;
        };
        let r = dw.GetMonitorRECT(PCWSTR(id.0));
        if matches!(r, Ok(r) if r.left == rc.left && r.top == rc.top) {
            if let Ok(p) = dw.GetWallpaper(PCWSTR(id.0)) {
                file = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
            }
        }
        CoTaskMemFree(Some(id.0 as _));
    }
    Some((file, pos, bg))
}

/// The classic settings: one picture for all monitors (Control Panel\Desktop).
fn classic_pick() -> (String, DESKTOP_WALLPAPER_POSITION, u32) {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER as HKCU;
    const KEY: &str = r"Control Panel\Desktop";
    let file = common::reg::sz(HKCU, KEY, "WallPaper");
    let style = common::reg::sz(HKCU, KEY, "WallpaperStyle")
        .trim()
        .parse::<u32>()
        .unwrap_or(10);
    let tile = common::reg::sz(HKCU, KEY, "TileWallpaper").trim() == "1";
    let pos = match style {
        0 if tile => DWPOS_TILE,
        0 => DWPOS_CENTER,
        2 => DWPOS_STRETCH,
        6 => DWPOS_FIT,
        22 => DWPOS_SPAN,
        _ => DWPOS_FILL,
    };
    let bg = unsafe {
        windows_sys::Win32::Graphics::Gdi::GetSysColor(1 /* COLOR_DESKTOP */)
    };
    (file, pos, bg)
}

fn as_bytes(v: &mut [u32]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(v.as_mut_ptr() as *mut u8, v.len() * 4) }
}
