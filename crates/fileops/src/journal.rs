//! Disk journal of a job: the plan is written and flushed before anything executes,
//! then one line per finished item is appended. After a crash, `load` returns the
//! items still to do. Text format, one record per line (Windows paths cannot contain
//! control characters, so TAB and LF are safe separators):
//!
//! ```text
//! TBJ1
//! I <kind> <src>\t<dst>     plan item, in execution order
//! P                         plan complete (nothing ran before this line exists)
//! B <index>...              copies started: a dst that exists on resume is ours (partial)
//! D <index>...              items done
//! F <index> <os error>      item failed (not retried on resume)
//! ```

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAGIC: &str = "TBJ1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Create directory `dst`.
    Mkdir,
    /// Copy file `src` to `dst` (via a temp file + rename).
    Copy,
    /// Rename `src` to `dst` (same-volume move).
    Rename,
    /// Delete file `src`.
    DelFile,
    /// Remove (empty) directory `src`.
    DelDir,
    /// Send `src` (file or folder tree) to the Recycle Bin.
    Recycle,
    /// Copy the timestamps of directory `src` to `dst` (after its contents were written).
    DirTime,
}

impl Kind {
    fn ch(self) -> char {
        match self {
            Kind::Mkdir => 'M',
            Kind::Copy => 'C',
            Kind::Rename => 'R',
            Kind::DelFile => 'X',
            Kind::DelDir => 'Y',
            Kind::Recycle => 'Z',
            Kind::DirTime => 'T',
        }
    }
    fn from_ch(c: char) -> Option<Self> {
        Some(match c {
            'M' => Kind::Mkdir,
            'C' => Kind::Copy,
            'R' => Kind::Rename,
            'X' => Kind::DelFile,
            'Y' => Kind::DelDir,
            'Z' => Kind::Recycle,
            'T' => Kind::DirTime,
            _ => return None,
        })
    }
    /// Items of this kind may run in parallel with neighbours of the same kind.
    pub fn parallel(self) -> bool {
        matches!(self, Kind::Copy | Kind::DelFile)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub src: PathBuf,
    pub dst: PathBuf,
}

fn valid(p: &str) -> bool {
    !p.chars().any(|c| (c as u32) < 32)
}

pub struct Journal {
    file: Mutex<File>,
    path: PathBuf,
}

impl Journal {
    /// Write the full plan and flush it to disk.
    pub fn create(path: &Path, items: &[Item]) -> io::Result<Journal> {
        let mut s = String::from(MAGIC);
        s.push('\n');
        for it in items {
            let (a, b) = (it.src.to_string_lossy(), it.dst.to_string_lossy());
            if !valid(&a) || !valid(&b) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "control char in path",
                ));
            }
            s.push_str(&format!("I {} {a}\t{b}\n", it.kind.ch()));
        }
        s.push_str("P\n");
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        // Exclusive (share mode 0): a running job's journal cannot be opened for resume.
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .share_mode(0)
            .open(path)?;
        f.write_all(s.as_bytes())?;
        f.sync_all()?;
        Ok(Journal {
            file: Mutex::new(f),
            path: path.to_owned(),
        })
    }

    /// Open an existing journal exclusively and read it. Fails while its job runs.
    pub fn open_existing(path: &Path) -> io::Result<(Journal, Option<Loaded>)> {
        let mut f = OpenOptions::new()
            .read(true)
            .append(true)
            .share_mode(0)
            .open(path)?;
        let mut b = Vec::new();
        f.read_to_end(&mut b)?;
        let loaded = parse(&String::from_utf8_lossy(&b));
        Ok((
            Journal {
                file: Mutex::new(f),
                path: path.to_owned(),
            },
            loaded,
        ))
    }

    fn line(&self, s: &str) {
        if let Ok(mut f) = self.file.lock() {
            let _ = f.write_all(s.as_bytes());
        }
    }
    fn many(&self, tag: char, ks: &[usize]) {
        if ks.is_empty() {
            return;
        }
        let mut s = String::with_capacity(2 + ks.len() * 7);
        s.push(tag);
        for k in ks {
            s.push_str(&format!(" {k}"));
        }
        s.push('\n');
        self.line(&s);
    }
    /// Before copies touch their dst (files are written in place, no temp file).
    pub fn begin_many(&self, ks: &[usize]) {
        self.many('B', ks);
    }
    pub fn done_many(&self, ks: &[usize]) {
        self.many('D', ks);
    }
    pub fn failed(&self, i: usize, code: i32) {
        self.line(&format!("F {i} {code}\n"));
    }

    /// Flush appended records (pause, shutdown).
    pub fn sync(&self) {
        if let Ok(f) = self.file.lock() {
            let _ = f.sync_all();
        }
    }

    /// Job finished: the journal is no longer needed.
    pub fn finish(self) -> io::Result<()> {
        drop(self.file);
        std::fs::remove_file(&self.path)
    }
}

/// Result of reading a journal back.
#[derive(Debug, PartialEq)]
pub enum Loaded {
    /// Plan never completed: nothing ran, the journal can be deleted.
    Incomplete,
    /// `items` = full plan, `pending[i]` = item i still has to run,
    /// `started[i]` = a copy of item i began (its dst may be a partial file of ours).
    Resume {
        items: Vec<Item>,
        pending: Vec<bool>,
        started: Vec<bool>,
    },
}

pub fn parse(text: &str) -> Option<Loaded> {
    let mut lines = text.split('\n');
    if lines.next()?.trim_end_matches('\r') != MAGIC {
        return None;
    }
    let mut items = Vec::new();
    let mut planned = false;
    let mut pending = Vec::new();
    let mut started = Vec::new();
    for l in lines {
        if l.is_empty() {
            continue;
        }
        let (Some(tag), Some(rest)) = (l.get(..1), l.get(1..)) else {
            continue;
        };
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        match tag {
            "I" if !planned => {
                let mut c = rest.chars();
                let kind = Kind::from_ch(c.next()?)?;
                let (src, dst) = c.as_str().strip_prefix(' ')?.split_once('\t')?;
                items.push(Item {
                    kind,
                    src: src.into(),
                    dst: dst.into(),
                });
            }
            "P" => {
                planned = true;
                pending = vec![true; items.len()];
                started = vec![false; items.len()];
            }
            // Bad numbers (torn last line after a crash) are ignored, not fatal.
            "B" if planned => {
                for i in rest.split(' ').filter_map(|n| n.parse::<usize>().ok()) {
                    if let Some(s) = started.get_mut(i) {
                        *s = true;
                    }
                }
            }
            "D" if planned => {
                for i in rest.split(' ').filter_map(|n| n.parse::<usize>().ok()) {
                    if let Some(p) = pending.get_mut(i) {
                        *p = false;
                    }
                }
            }
            "F" if planned => {
                if let Some(p) = rest
                    .split(' ')
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|i| pending.get_mut(i))
                {
                    *p = false;
                }
            }
            _ => {}
        }
    }
    Some(if planned {
        Loaded::Resume {
            items,
            pending,
            started,
        }
    } else {
        Loaded::Incomplete
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(kind: Kind, s: &str, d: &str) -> Item {
        Item {
            kind,
            src: s.into(),
            dst: d.into(),
        }
    }

    #[test]
    fn roundtrip_and_resume() {
        let dir = std::env::temp_dir().join(format!("tbj-test-{}", std::process::id()));
        let p = dir.join("a.journal");
        let items = vec![
            it(Kind::Mkdir, "", r"D:\x"),
            it(Kind::Copy, r"C:\a b.txt", r"D:\x\a b.txt"),
            it(Kind::DelFile, r"C:\z", ""),
        ];
        let j = Journal::create(&p, &items).unwrap();
        j.done_many(&[0]);
        j.begin_many(&[1]);
        j.failed(2, 5);
        assert!(
            Journal::open_existing(&p).is_err(),
            "exclusive while running"
        );
        drop(j);
        let (j, l) = Journal::open_existing(&p).unwrap();
        let Some(Loaded::Resume {
            items: got,
            pending,
            started,
        }) = l
        else {
            panic!()
        };
        assert_eq!(got, items);
        assert_eq!(pending, vec![false, true, false]);
        assert_eq!(started, vec![false, true, false]);
        j.finish().unwrap();
        assert!(!p.exists());
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn incomplete_plan_and_torn_lines() {
        assert_eq!(parse("TBJ1\nI C a\tb\n"), Some(Loaded::Incomplete));
        let Some(Loaded::Resume { pending, .. }) =
            parse("TBJ1\nI C a\tb\nI C c\td\nI C e\tf\nP\nD 1 9\nD 2 x")
        else {
            panic!()
        };
        assert_eq!(pending, vec![true, false, false]);
        assert_eq!(parse("nope"), None);
        assert!(
            matches!(parse("TBJ1\nI C a\tb\nP\n\u{e9}x\nB 0\nB 7\n"), Some(Loaded::Resume { started, .. }) if started == vec![true])
        );
        assert_eq!(parse("TBJ1\nI Q a\tb\nP\n"), None);
    }

    #[test]
    fn rejects_control_chars() {
        let p = std::env::temp_dir().join(format!("tbj-bad-{}", std::process::id()));
        assert!(Journal::create(&p, &[it(Kind::Copy, "a\nb", "c")]).is_err());
    }
}
