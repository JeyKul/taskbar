//! IPC wire format v1. See docs/ARCHITECTURE.md#ipc-protocol-v1.

use std::io;

pub const PROTO_MAJOR: u16 = 1;
pub const PROTO_MINOR: u16 = 1;
pub const MAX_PAYLOAD: usize = 8 << 20;
pub const HEADER: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Role {
    Host = 0,
    Taskbar = 1,
    Desktop = 2,
    Files = 3,
    FileOps = 4,
    Ctl = 5,
}

impl Role {
    pub fn from_u8(v: u8) -> Option<Role> {
        Some(match v {
            0 => Role::Host,
            1 => Role::Taskbar,
            2 => Role::Desktop,
            3 => Role::Files,
            4 => Role::FileOps,
            5 => Role::Ctl,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Host => "host",
            Role::Taskbar => "taskbar",
            Role::Desktop => "desktop",
            Role::Files => "files",
            Role::FileOps => "fileops",
            Role::Ctl => "ctl",
        }
    }

    pub fn exe(self) -> String {
        format!("tb-{}.exe", self.name())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Hello {
        role: Role,
        pid: u32,
        minor: u16,
    },
    Welcome {
        minor: u16,
    },
    Shutdown,
    Closing,
    StateSave {
        key: String,
        data: Vec<u8>,
    },
    StateLoad {
        key: String,
    },
    StateData {
        key: String,
        data: Option<Vec<u8>>,
    },
    Ensure {
        role: Role,
    },
    Open {
        path: String,
    },
    Event {
        name: String,
    },
    Ping,
    Pong,
    /// File operation request (minor 1). op: 0 copy, 1 move, 2 delete. conflict: 0 skip, 1 overwrite.
    /// Routed by host to fileops; receivers must validate everything.
    Job {
        op: u8,
        conflict: u8,
        sources: Vec<String>,
        dest: String,
    },
}

mod kind {
    pub const HELLO: u16 = 1;
    pub const WELCOME: u16 = 2;
    pub const SHUTDOWN: u16 = 3;
    pub const CLOSING: u16 = 4;
    pub const STATE_SAVE: u16 = 5;
    pub const STATE_LOAD: u16 = 6;
    pub const STATE_DATA: u16 = 7;
    pub const ENSURE: u16 = 8;
    pub const OPEN: u16 = 9;
    pub const EVENT: u16 = 10;
    pub const PING: u16 = 11;
    pub const PONG: u16 = 12;
    pub const JOB: u16 = 13;
}

/// State keys: 1..=64 chars of `[a-z0-9._-]`, not starting with '.'. Used as file names.
pub fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 64
        && !k.starts_with('.')
        && k.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "bad frame")
}

fn put_u16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(b: &mut Vec<u8>, v: &[u8]) {
    put_u32(b, v.len() as u32);
    b.extend_from_slice(v);
}

/// Encode a full frame (header + payload).
pub fn encode(m: &Msg) -> Vec<u8> {
    let mut b = Vec::with_capacity(64);
    b.extend_from_slice(&[0u8; HEADER]);
    let k = match m {
        Msg::Hello { role, pid, minor } => {
            b.push(*role as u8);
            put_u32(&mut b, *pid);
            put_u16(&mut b, *minor);
            kind::HELLO
        }
        Msg::Welcome { minor } => {
            put_u16(&mut b, *minor);
            kind::WELCOME
        }
        Msg::Shutdown => kind::SHUTDOWN,
        Msg::Closing => kind::CLOSING,
        Msg::StateSave { key, data } => {
            put_bytes(&mut b, key.as_bytes());
            put_bytes(&mut b, data);
            kind::STATE_SAVE
        }
        Msg::StateLoad { key } => {
            put_bytes(&mut b, key.as_bytes());
            kind::STATE_LOAD
        }
        Msg::StateData { key, data } => {
            put_bytes(&mut b, key.as_bytes());
            b.push(data.is_some() as u8);
            put_bytes(&mut b, data.as_deref().unwrap_or(&[]));
            kind::STATE_DATA
        }
        Msg::Ensure { role } => {
            b.push(*role as u8);
            kind::ENSURE
        }
        Msg::Open { path } => {
            put_bytes(&mut b, path.as_bytes());
            kind::OPEN
        }
        Msg::Event { name } => {
            put_bytes(&mut b, name.as_bytes());
            kind::EVENT
        }
        Msg::Ping => kind::PING,
        Msg::Pong => kind::PONG,
        Msg::Job {
            op,
            conflict,
            sources,
            dest,
        } => {
            b.push(*op);
            b.push(*conflict);
            put_u32(&mut b, sources.len() as u32);
            for s in sources {
                put_bytes(&mut b, s.as_bytes());
            }
            put_bytes(&mut b, dest.as_bytes());
            kind::JOB
        }
    };
    let len = (b.len() - HEADER) as u32;
    b[0..4].copy_from_slice(&len.to_le_bytes());
    b[4..6].copy_from_slice(&PROTO_MAJOR.to_le_bytes());
    b[6..8].copy_from_slice(&k.to_le_bytes());
    b
}

/// Returns (payload_len, kind). Rejects other major versions and oversize frames.
pub fn parse_header(h: &[u8; HEADER]) -> io::Result<(usize, u16)> {
    let len = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
    let major = u16::from_le_bytes([h[4], h[5]]);
    let kind = u16::from_le_bytes([h[6], h[7]]);
    if major != PROTO_MAJOR {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "protocol major mismatch",
        ));
    }
    if len > MAX_PAYLOAD {
        return Err(bad());
    }
    Ok((len, kind))
}

struct Rd<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.i.checked_add(n).ok_or_else(bad)?;
        let s = self.b.get(self.i..end).ok_or_else(bad)?;
        self.i = end;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> io::Result<u32> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn str(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| bad())
    }
    fn role(&mut self) -> io::Result<Role> {
        Role::from_u8(self.u8()?).ok_or_else(bad)
    }
}

/// Decode a payload. `Ok(None)` = unknown kind (skip, forward compatible).
pub fn decode(k: u16, p: &[u8]) -> io::Result<Option<Msg>> {
    let mut r = Rd { b: p, i: 0 };
    let m = match k {
        kind::HELLO => Msg::Hello {
            role: r.role()?,
            pid: r.u32()?,
            minor: r.u16()?,
        },
        kind::WELCOME => Msg::Welcome { minor: r.u16()? },
        kind::SHUTDOWN => Msg::Shutdown,
        kind::CLOSING => Msg::Closing,
        kind::STATE_SAVE => Msg::StateSave {
            key: r.str()?,
            data: r.bytes()?,
        },
        kind::STATE_LOAD => Msg::StateLoad { key: r.str()? },
        kind::STATE_DATA => {
            let key = r.str()?;
            let present = r.u8()? != 0;
            let data = r.bytes()?;
            Msg::StateData {
                key,
                data: present.then_some(data),
            }
        }
        kind::ENSURE => Msg::Ensure { role: r.role()? },
        kind::OPEN => Msg::Open { path: r.str()? },
        kind::EVENT => Msg::Event { name: r.str()? },
        kind::PING => Msg::Ping,
        kind::PONG => Msg::Pong,
        kind::JOB => {
            let (op, conflict) = (r.u8()?, r.u8()?);
            let n = r.u32()? as usize;
            // Each str needs >= 4 bytes: bounds n by the payload before allocating.
            if n > p.len() / 4 {
                return Err(bad());
            }
            let mut sources = Vec::with_capacity(n);
            for _ in 0..n {
                sources.push(r.str()?);
            }
            Msg::Job {
                op,
                conflict,
                sources,
                dest: r.str()?,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(m: Msg) {
        let f = encode(&m);
        let h: [u8; HEADER] = f[..HEADER].try_into().unwrap();
        let (len, k) = parse_header(&h).unwrap();
        assert_eq!(len, f.len() - HEADER);
        assert_eq!(decode(k, &f[HEADER..]).unwrap(), Some(m));
    }

    #[test]
    fn roundtrip_all() {
        rt(Msg::Hello {
            role: Role::Files,
            pid: 1234,
            minor: 7,
        });
        rt(Msg::Welcome { minor: 0 });
        rt(Msg::Shutdown);
        rt(Msg::Closing);
        rt(Msg::StateSave {
            key: "files.session".into(),
            data: vec![1, 2, 3],
        });
        rt(Msg::StateLoad { key: "k".into() });
        rt(Msg::StateData {
            key: "k".into(),
            data: None,
        });
        rt(Msg::StateData {
            key: "k".into(),
            data: Some(vec![]),
        });
        rt(Msg::Ensure {
            role: Role::FileOps,
        });
        rt(Msg::Open {
            path: "C:\\Users\\ä".into(),
        });
        rt(Msg::Event {
            name: "taskbar.ready".into(),
        });
        rt(Msg::Ping);
        rt(Msg::Pong);
        rt(Msg::Job {
            op: 1,
            conflict: 0,
            sources: vec!["C:\\a".into(), "C:\\b c".into()],
            dest: "D:\\".into(),
        });
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(kind::HELLO, &[9]).is_err());
        assert!(decode(kind::OPEN, &[255, 255, 255, 255]).is_err());
        assert_eq!(decode(999, &[]).unwrap(), None);
        assert!(decode(kind::JOB, &[0, 0, 255, 255, 255, 255]).is_err());
        let mut h = [0u8; HEADER];
        h[4] = 2;
        assert!(parse_header(&h).is_err());
    }

    #[test]
    fn keys() {
        assert!(valid_key("files.session"));
        assert!(!valid_key("../x"));
        assert!(!valid_key("A"));
        assert!(!valid_key(""));
        assert!(!valid_key(".x"));
    }
}
