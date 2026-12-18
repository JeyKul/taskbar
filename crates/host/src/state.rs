//! Atomic key/value state store: `%LOCALAPPDATA%\Taskbar\state\<key>.bin`.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

pub struct Store {
    dir: PathBuf,
    journal: PathBuf,
}

impl Store {
    pub fn open() -> Store {
        let root = common::data_dir();
        let dir = root.join("state");
        let _ = fs::create_dir_all(&dir);
        Store {
            dir,
            journal: root.join("journal"),
        }
    }

    fn path(&self, key: &str) -> io::Result<PathBuf> {
        if !common::proto::valid_key(key) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad state key"));
        }
        Ok(self.dir.join(format!("{key}.bin")))
    }

    /// Write tmp, fsync, rename over. Empty data deletes the key.
    pub fn save(&self, key: &str, data: &[u8]) -> io::Result<()> {
        let p = self.path(key)?;
        if data.is_empty() {
            return match fs::remove_file(&p) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let tmp = self.dir.join(format!("{key}.tmp"));
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(data)?;
            f.sync_all()?;
        }
        fs::rename(&tmp, &p)
    }

    pub fn load(&self, key: &str) -> Option<Vec<u8>> {
        fs::read(self.path(key).ok()?).ok()
    }

    pub fn has(&self, key: &str) -> bool {
        self.path(key).map(|p| p.exists()).unwrap_or(false)
    }

    /// fileops left unfinished jobs.
    pub fn journal_pending(&self) -> bool {
        fs::read_dir(&self.journal)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false)
    }
}
