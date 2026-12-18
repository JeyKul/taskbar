//! Minimal .lnk reader (MS-SHLLINK): only what the start menu needs to find an icon,
//! without the shell's COM link resolver (which costs ~2.5 MB private on first use).
//! All input is untrusted: every read is bounds-checked; malformed files yield None.

const HAS_ID_LIST: u32 = 0x1;
const HAS_LINK_INFO: u32 = 0x2;
const HAS_NAME: u32 = 0x4;
const HAS_REL_PATH: u32 = 0x8;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGS: u32 = 0x20;
const HAS_ICON_LOCATION: u32 = 0x40;
const IS_UNICODE: u32 = 0x80;
const SIG_ENV: u32 = 0xA000_0001;
const SIG_ICON_ENV: u32 = 0xA000_0007;

#[derive(Debug, Default, PartialEq)]
pub struct Link {
    /// Icon file (may contain %VARS%) and index from the header.
    pub icon: Option<(String, i32)>,
    /// Target path (may contain %VARS%).
    pub target: Option<String>,
}

impl Link {
    /// Best icon source: explicit icon location, else the target with index 0.
    pub fn icon_source(&self) -> Option<(&str, i32)> {
        match (&self.icon, &self.target) {
            (Some((p, i)), _) => Some((p.as_str(), *i)),
            (None, Some(t)) => Some((t.as_str(), 0)),
            _ => None,
        }
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(o..o.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(o..o.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// NUL-terminated single-byte string starting at `o` (ASCII/Latin-1, lossy).
fn cstr(b: &[u8], o: usize) -> Option<String> {
    let s = b.get(o..)?;
    let n = s.iter().position(|&c| c == 0)?;
    Some(s[..n].iter().map(|&c| c as char).collect())
}

/// NUL-terminated UTF-16 string at `o`, at most `max` units.
fn wstr(b: &[u8], o: usize, max: usize) -> Option<String> {
    let mut v = Vec::new();
    for i in 0..max {
        let c = u16_at(b, o + i * 2)?;
        if c == 0 {
            break;
        }
        v.push(c);
    }
    Some(String::from_utf16_lossy(&v))
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}

pub fn parse(b: &[u8]) -> Option<Link> {
    if u32_at(b, 0)? != 0x4C {
        return None;
    }
    let flags = u32_at(b, 0x14)?;
    let icon_index = u32_at(b, 0x38)? as i32;
    let mut o = 0x4Cusize;
    if flags & HAS_ID_LIST != 0 {
        o = o.checked_add(2 + u16_at(b, o)? as usize)?;
    }
    let mut link = Link::default();
    if flags & HAS_LINK_INFO != 0 {
        let size = u32_at(b, o)? as usize;
        let li = b.get(o..o.checked_add(size)?)?;
        let hdr = u32_at(li, 4)? as usize;
        let li_flags = u32_at(li, 8)?;
        if li_flags & 1 != 0 {
            let base = if hdr >= 0x24 {
                wstr(li, u32_at(li, 0x1C)? as usize, 1024)
            } else {
                cstr(li, u32_at(li, 0x10)? as usize)
            };
            let suffix = if hdr >= 0x24 {
                wstr(li, u32_at(li, 0x20)? as usize, 1024)
            } else {
                cstr(li, u32_at(li, 0x18)? as usize)
            };
            if let Some(mut p) = base {
                p.push_str(&suffix.unwrap_or_default());
                link.target = nonempty(Some(p));
            }
        }
        o += size;
    }
    let unit = if flags & IS_UNICODE != 0 { 2 } else { 1 };
    for f in [
        HAS_NAME,
        HAS_REL_PATH,
        HAS_WORKING_DIR,
        HAS_ARGS,
        HAS_ICON_LOCATION,
    ] {
        if flags & f == 0 {
            continue;
        }
        let n = u16_at(b, o)? as usize;
        let s = b.get(o + 2..o + 2 + n * unit)?;
        if f == HAS_ICON_LOCATION {
            let txt = if unit == 2 {
                String::from_utf16_lossy(
                    &s.chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect::<Vec<_>>(),
                )
            } else {
                s.iter().map(|&c| c as char).collect()
            };
            if let Some(t) = nonempty(Some(txt)) {
                link.icon = Some((t, icon_index));
            }
        }
        o += 2 + n * unit;
    }
    // ExtraData: unexpanded (%VAR%) forms win over the absolute ones above.
    while let (Some(size), Some(sig)) = (u32_at(b, o), u32_at(b, o + 4)) {
        if size < 8 {
            break;
        }
        if (sig == SIG_ENV || sig == SIG_ICON_ENV) && size >= 0x314 {
            let s = nonempty(wstr(b, o + 8 + 260, 260)).or_else(|| nonempty(cstr(b, o + 8)));
            if let Some(s) = s {
                if sig == SIG_ENV {
                    link.target = Some(s);
                } else {
                    link.icon = Some((s, icon_index));
                }
            }
        }
        o = o.checked_add(size as usize)?;
    }
    Some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(flags: u32, icon: i32) -> Vec<u8> {
        let mut b = vec![0u8; 0x4C];
        b[0] = 0x4C;
        b[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
        b[0x38..0x3C].copy_from_slice(&icon.to_le_bytes());
        b
    }
    fn ustr(b: &mut Vec<u8>, s: &str) {
        let w: Vec<u16> = s.encode_utf16().collect();
        b.extend((w.len() as u16).to_le_bytes());
        for c in w {
            b.extend(c.to_le_bytes());
        }
    }

    #[test]
    fn icon_location_unicode() {
        let mut b = header(HAS_ICON_LOCATION | IS_UNICODE, -3);
        ustr(&mut b, r"%SystemRoot%\x.dll");
        b.extend(0u32.to_le_bytes());
        let l = parse(&b).unwrap();
        assert_eq!(l.icon_source(), Some((r"%SystemRoot%\x.dll", -3)));
    }

    #[test]
    fn skips_strings_and_idlist() {
        let mut b = header(
            HAS_ID_LIST | HAS_NAME | HAS_ARGS | HAS_ICON_LOCATION | IS_UNICODE,
            2,
        );
        b.extend(3u16.to_le_bytes());
        b.extend([9, 9, 9]);
        ustr(&mut b, "name");
        ustr(&mut b, "--args");
        ustr(&mut b, r"C:\i.ico");
        assert_eq!(parse(&b).unwrap().icon_source(), Some((r"C:\i.ico", 2)));
    }

    #[test]
    fn link_info_target_and_env_block() {
        let mut b = header(HAS_LINK_INFO, 0);
        // LinkInfo: size, hdr 0x1C, flags 1, volid 0, base off 0x1C, net 0, suffix off 0x25
        let mut li = Vec::new();
        for v in [0u32, 0x1C, 1, 0, 0x1C, 0, 0x25] {
            li.extend(v.to_le_bytes());
        }
        li.extend(b"C:\\a.exe\0\0");
        let n = li.len() as u32;
        li[0..4].copy_from_slice(&n.to_le_bytes());
        b.extend(&li);
        assert_eq!(parse(&b).unwrap().icon_source(), Some((r"C:\a.exe", 0)));
        // env block overrides
        let mut blk = vec![0u8; 0x314];
        blk[0..4].copy_from_slice(&0x314u32.to_le_bytes());
        blk[4..8].copy_from_slice(&SIG_ENV.to_le_bytes());
        for (i, c) in "%windir%\\b.exe".encode_utf16().enumerate() {
            blk[8 + 260 + i * 2..8 + 260 + i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        b.extend(blk);
        b.extend(0u32.to_le_bytes());
        assert_eq!(
            parse(&b).unwrap().target.as_deref(),
            Some(r"%windir%\b.exe")
        );
    }

    #[test]
    fn garbage_is_none_or_empty() {
        assert!(parse(&[]).is_none());
        assert!(parse(&[0x4C, 0, 0, 0]).is_none());
        let mut b = header(HAS_LINK_INFO | HAS_ICON_LOCATION, 0);
        b.extend(0xFFFF_FFF0u32.to_le_bytes());
        assert!(parse(&b).is_none());
    }
}
