//! Client of tb-search (the elevated whole-drive file name index).

use std::io::{Read, Write};
use std::time::Duration;

const PIPE: &str = r"\\.\pipe\tb-search";

/// Up to `max` ranked paths for `q` (directories end with `\`), or None when the
/// index is not running. Typically a few milliseconds.
pub fn query(q: &str, max: usize, hidden: bool) -> Option<Vec<String>> {
    let mut f = open()?;
    let req = format!(
        "{max}\t{}\t{}\n",
        if hidden { "h" } else { "" },
        q.replace(['\t', '\n'], " ")
    );
    f.write_all(req.as_bytes()).ok()?;
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    Some(
        s.lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect(),
    )
}

fn open() -> Option<std::fs::File> {
    for _ in 0..3 {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(PIPE)
        {
            Ok(f) => return Some(f),
            // ERROR_PIPE_BUSY: all instances busy for a moment.
            Err(e) if e.raw_os_error() == Some(231) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(_) => return None,
        }
    }
    None
}
