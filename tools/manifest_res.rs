//! Shared by the crates' build.rs (`#[path]`-included): embeds an application manifest as a
//! compiled resource (.res, RT_MANIFEST id 1). Both link.exe and lld-link take .res inputs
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

pub fn embed(file: &str) {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let m = Path::new(&dir).join(file);
    println!("cargo:rerun-if-changed={}", m.display());
    println!("cargo:rerun-if-changed=../../tools/manifest_res.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let data = std::fs::read(&m).expect("read manifest");
    let mut res = Vec::new();
    header(&mut res, 0, 0, 0, 0, 0); // mandatory empty first entry
    header(&mut res, data.len() as u32, 24, 1, 0x1030, 0x0409); // RT_MANIFEST, CREATEPROCESS_MANIFEST_RESOURCE_ID
    res.extend_from_slice(&data);
    while res.len() % 4 != 0 {
        res.push(0);
    }
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("manifest.res");
    std::fs::write(&out, res).expect("write manifest.res");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
