//! Shared by the crates' build.rs (`#[path]`-included): embeds an application manifest and the
//! app icon as a compiled resource (.res: RT_MANIFEST 1, RT_GROUP_ICON 1). Both link.exe and lld-link take .res inputs
//! directly, so no mt.exe / rc.exe is needed (local builds link with rust-lld + xwin libs).

use std::path::Path;

fn header(out: &mut Vec<u8>, size: u32, ty: u16, name: u16, flags: u16, lang: u16) {
    out.extend_from_slice(&size.to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    for v in [0xFFFFu16, ty, 0xFFFF, name] {
        out.extend_from_slice(&v.to_le_bytes()); // TYPE and NAME as ordinals
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&lang.to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
}

fn pad(res: &mut Vec<u8>) {
    while res.len() % 4 != 0 {
        res.push(0);
    }
}

#[allow(dead_code)]
/// Manifest (RT_MANIFEST 1) plus the app icon (RT_GROUP_ICON 1, the exe's icon).
pub fn embed(file: &str) {
    let name = file.trim_end_matches(".manifest");
    embed_with(Some(file), Some(&format!("../../assets/icons/{name}.ico")));
}

/// `manifest` / `icon`: paths relative to the crate.
pub fn embed_with(manifest: Option<&str>, icon: Option<&str>) {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rerun-if-changed=../../tools/manifest_res.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let mut res = Vec::new();
    header(&mut res, 0, 0, 0, 0, 0); // mandatory empty first entry
    if let Some(file) = manifest {
        let m = Path::new(&dir).join(file);
        println!("cargo:rerun-if-changed={}", m.display());
        let data = std::fs::read(&m).expect("read manifest");
        header(&mut res, data.len() as u32, 24, 1, 0x1030, 0x0409); // RT_MANIFEST, CREATEPROCESS_MANIFEST_RESOURCE_ID
        res.extend_from_slice(&data);
        pad(&mut res);
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    }
    if let Some(file) = icon {
        let p = Path::new(&dir).join(file);
        println!("cargo:rerun-if-changed={}", p.display());
        if let Ok(ico) = std::fs::read(&p) {
            // .ico: ICONDIR (6) + n * ICONDIRENTRY (16) + images. Each image becomes an
            // RT_ICON; RT_GROUP_ICON lists them with GRPICONDIRENTRY (14 bytes: id, not offset).
            let n = u16::from_le_bytes([ico[4], ico[5]]) as usize;
            let mut group = vec![0, 0, 1, 0];
            group.extend_from_slice(&(n as u16).to_le_bytes());
            for i in 0..n {
                let e = &ico[6 + 16 * i..6 + 16 * (i + 1)];
                let len = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
                let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
                let id = (i + 1) as u16;
                header(&mut res, len as u32, 3, id, 0x1010, 0x0409); // RT_ICON
                res.extend_from_slice(&ico[off..off + len]);
                pad(&mut res);
                group.extend_from_slice(&e[..12]);
                group.extend_from_slice(&id.to_le_bytes());
            }
            header(&mut res, group.len() as u32, 14, 1, 0x1030, 0x0409); // RT_GROUP_ICON 1
            res.extend_from_slice(&group);
            pad(&mut res);
        }
    }
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("manifest.res");
    std::fs::write(&out, res).expect("write manifest.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
