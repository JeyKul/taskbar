//! Turns a request (op, sources, destination folder) into an ordered item list:
//! directories first (pre-order), then files, then deletions (children before parents).

use crate::journal::{Item, Kind};
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Copy,
    Move,
    /// Permanent delete.
    Delete,
    /// Delete to the Recycle Bin (the default delete).
    Recycle,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub items: Vec<Item>,
    /// Not followed: directory symlinks/junctions (copied/moved later, see BACKLOG).
    pub skipped: Vec<PathBuf>,
    pub bytes: u64,
    /// Per item: file size for Copy items (0 otherwise). Saves a stat per file.
    pub sizes: Vec<u64>,
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

/// Walk `src` (a directory) into mkdirs (pre-order) and files.
fn walk(
    src: &Path,
    dst: &Path,
    dirs: &mut Vec<(PathBuf, PathBuf)>,
    files: &mut Vec<(PathBuf, PathBuf)>,
    p: &mut Plan,
) -> io::Result<()> {
    dirs.push((src.to_owned(), dst.to_owned()));
    // Unreadable folders/entries (System32 has some even for admins) are skipped,
    // not fatal: the rest of the tree still copies.
    let Ok(rd) = std::fs::read_dir(src) else {
        p.skipped.push(src.to_owned());
        return Ok(());
    };
    for e in rd {
        let Ok(e) = e else { continue };
        let Ok(m) = e.metadata() else {
            p.skipped.push(e.path());
            continue;
        }; // does not follow links
        let (s, d) = (e.path(), dst.join(e.file_name()));
        if m.is_dir() {
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                p.skipped.push(s);
            } else {
                walk(&s, &d, dirs, files, p)?;
            }
        } else {
            p.bytes += m.len();
            p.sizes.push(m.len());
            files.push((s, d));
        }
    }
    Ok(())
}

/// `same_volume(src, dest_dir)` decides rename vs copy+delete for moves.
pub fn build(
    op: Op,
    sources: &[PathBuf],
    dest: Option<&Path>,
    same_volume: impl Fn(&Path, &Path) -> bool,
) -> io::Result<Plan> {
    let mut p = Plan::default();
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut renames = Vec::new();
    if op == Op::Recycle {
        for src in sources {
            std::fs::symlink_metadata(src)?;
            p.items.push(Item {
                kind: Kind::Recycle,
                src: src.clone(),
                dst: PathBuf::new(),
            });
        }
        return Ok(p);
    }
    for src in sources {
        let m = std::fs::symlink_metadata(src)?;
        let tree = m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0;
        let dst = match (op, dest) {
            (Op::Delete | Op::Recycle, _) => PathBuf::new(),
            (_, Some(d)) => {
                let name = src.file_name().ok_or_else(|| bad("source has no name"))?;
                if tree && d.starts_with(src) {
                    return Err(bad("destination is inside the source"));
                }
                d.join(name)
            }
            (_, None) => return Err(bad("destination missing")),
        };
        if op == Op::Move && same_volume(src, dest.unwrap_or(Path::new(""))) {
            renames.push((src.clone(), dst));
        } else if tree {
            walk(src, &dst, &mut dirs, &mut files, &mut p)?;
        } else if m.is_dir() {
            p.skipped.push(src.clone());
        } else {
            p.bytes += m.len();
            p.sizes.push(m.len());
            files.push((src.clone(), dst));
        }
    }
    let it = |kind, (src, dst): (PathBuf, PathBuf)| Item { kind, src, dst };
    match op {
        // Plain delete: empty dst. Move deletes keep dst so the executor can verify the
        // copy exists before removing the source (also after a resume).
        Op::Delete | Op::Recycle => {
            p.sizes.clear();
            p.items.extend(
                files
                    .into_iter()
                    .map(|(s, _)| it(Kind::DelFile, (s, PathBuf::new()))),
            );
            p.items.extend(
                dirs.into_iter()
                    .rev()
                    .map(|(s, _)| it(Kind::DelDir, (s, PathBuf::new()))),
            );
        }
        Op::Copy | Op::Move => {
            p.items
                .extend(renames.into_iter().map(|r| it(Kind::Rename, r)));
            p.items
                .extend(dirs.iter().cloned().map(|d| it(Kind::Mkdir, d)));
            let fs = std::mem::take(&mut p.sizes);
            p.sizes = vec![0; p.items.len()];
            p.sizes.extend(fs);
            p.items
                .extend(files.iter().cloned().map(|f| it(Kind::Copy, f)));
            // Writing into a folder changes its dates: restore them once its files are in.
            p.items
                .extend(dirs.iter().rev().cloned().map(|d| it(Kind::DirTime, d)));
            if op == Op::Move {
                p.items
                    .extend(files.into_iter().map(|f| it(Kind::DelFile, f)));
                p.items
                    .extend(dirs.into_iter().rev().map(|d| it(Kind::DelDir, d)));
            }
        }
    }
    p.sizes.resize(p.items.len(), 0);
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree(tag: &str) -> PathBuf {
        let r = std::env::temp_dir().join(format!("tbplan-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&r);
        fs::create_dir_all(r.join("src/sub")).unwrap();
        fs::write(r.join("src/a.txt"), b"12345").unwrap();
        fs::write(r.join("src/sub/b.txt"), b"xy").unwrap();
        fs::create_dir_all(r.join("dst")).unwrap();
        r
    }
    fn kinds(p: &Plan) -> Vec<Kind> {
        p.items.iter().map(|i| i.kind).collect()
    }

    #[test]
    fn copy_dirs_before_files() {
        let r = tree("c");
        let p = build(Op::Copy, &[r.join("src")], Some(&r.join("dst")), |_, _| {
            true
        })
        .unwrap();
        assert_eq!(
            kinds(&p),
            vec![
                Kind::Mkdir,
                Kind::Mkdir,
                Kind::Copy,
                Kind::Copy,
                Kind::DirTime,
                Kind::DirTime
            ]
        );
        assert_eq!(p.sizes.len(), p.items.len());
        let mut cs: Vec<u64> = p
            .items
            .iter()
            .zip(&p.sizes)
            .filter(|(i, _)| i.kind == Kind::Copy)
            .map(|(_, s)| *s)
            .collect();
        cs.sort();
        assert_eq!(cs, vec![2, 5]);
        assert_eq!(p.items[0].dst, r.join("dst/src"));
        assert_eq!(p.bytes, 7);
        fs::remove_dir_all(r).unwrap();
    }

    #[test]
    fn move_same_volume_is_rename_else_copy_delete() {
        let r = tree("m");
        let p = build(Op::Move, &[r.join("src")], Some(&r.join("dst")), |_, _| {
            true
        })
        .unwrap();
        assert_eq!(kinds(&p), vec![Kind::Rename]);
        let p = build(Op::Move, &[r.join("src")], Some(&r.join("dst")), |_, _| {
            false
        })
        .unwrap();
        assert_eq!(
            kinds(&p),
            vec![
                Kind::Mkdir,
                Kind::Mkdir,
                Kind::Copy,
                Kind::Copy,
                Kind::DirTime,
                Kind::DirTime,
                Kind::DelFile,
                Kind::DelFile,
                Kind::DelDir,
                Kind::DelDir
            ]
        );
        // children removed before parents
        assert_eq!(p.items[9].src, r.join("src"));
        fs::remove_dir_all(r).unwrap();
    }

    #[test]
    fn delete_and_guards() {
        let r = tree("d");
        let p = build(Op::Delete, &[r.join("src")], None, |_, _| true).unwrap();
        assert_eq!(
            kinds(&p),
            vec![Kind::DelFile, Kind::DelFile, Kind::DelDir, Kind::DelDir]
        );
        assert!(p.items.iter().all(|i| i.dst.as_os_str().is_empty()));
        let p = build(Op::Recycle, &[r.join("src")], None, |_, _| true).unwrap();
        assert_eq!(kinds(&p), vec![Kind::Recycle]);
        assert!(build(
            Op::Copy,
            &[r.join("src")],
            Some(&r.join("src/sub")),
            |_, _| false
        )
        .is_err());
        assert!(build(
            Op::Copy,
            &[r.join("missing")],
            Some(&r.join("dst")),
            |_, _| false
        )
        .is_err());
        fs::remove_dir_all(r).unwrap();
    }
}
