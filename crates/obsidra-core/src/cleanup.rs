//! What a folder could do without: empty folders and files, broken links, big files, and files nobody
//! touched for long. Only finds them; nothing here changes the disk.

use crate::t;
use crate::ops::sys;
use crate::{Cancel, search};
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    EmptyFolder,
    EmptyFile,
    BrokenLink,
    /// Large, old, or both: the caller draws the line.
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub kind: Kind,
    /// What it takes on the disk.
    pub size: u64,
    /// The last time it was changed, opened or put here.
    pub touched: i64,
}

/// Files smaller and younger than both of these are not reported.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub size: u64,
    /// Seconds since 1970.
    pub before: i64,
}

/// A list this long is read by nobody, and has to fit in memory.
const MOST: usize = 300_000;

struct Dir {
    path: PathBuf,
    parent: usize,
    touched: i64,
    /// Holds something besides empty folders, or may not be read, or is not ours to judge.
    full: bool,
}

struct Seen {
    dirs: Vec<(PathBuf, Metadata)>,
    found: Vec<Found>,
    full: bool,
}

fn touched(st: &Metadata) -> i64 {
    // A file copied here yesterday keeps its old date, but was hardly forgotten.
    let made = st.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    st.mtime().max(st.atime()).max(made)
}

fn on_disk(st: &Metadata) -> u64 {
    // Some network drives do not say how many blocks a file has.
    if st.blocks() == 0 { st.len() } else { st.len().min(st.blocks() * 512) }
}

fn look(dir: &Path, limits: Limits, seen: &AtomicU64, cancel: &Cancel) -> Seen {
    let mut all = Seen { dirs: vec![], found: vec![], full: false };
    let Ok(items) = std::fs::read_dir(dir) else { return Seen { full: true, ..all } };
    for item in items {
        let (Ok(item), false) = (item, cancel.is_cancelled()) else {
            all.full = true;
            continue;
        };
        // Hidden files belong to programs, which expect to find even the empty ones.
        if item.file_name().as_encoded_bytes().starts_with(b".") {
            all.full = true;
            continue;
        }
        let path = item.path();
        // Of the link itself, never of what it points to.
        let Ok(st) = item.metadata() else {
            all.full = true;
            continue;
        };
        if st.is_dir() {
            all.dirs.push((path, st));
            continue;
        }
        all.full = true;
        seen.fetch_add(1, Relaxed);
        let mut add = |kind| all.found.push(Found { path: path.clone(), kind, size: on_disk(&st), touched: touched(&st) });
        if st.is_symlink() {
            if std::fs::metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                add(Kind::BrokenLink);
            }
        } else if st.is_file() {
            if st.len() == 0 {
                add(Kind::EmptyFile);
            } else if on_disk(&st) >= limits.size || touched(&st) < limits.before {
                add(Kind::File);
            }
        }
    }
    all
}

/// Everything below `root` that could go. Hidden files and folders are left alone, links are never followed,
/// and other drives mounted inside are not entered. Folders in `keep` are never called empty.
/// `tick` hears how many files were seen. True when there was more than fits in a list.
pub fn find(root: &Path, limits: Limits, keep: &[PathBuf], cancel: &Cancel, tick: &(dyn Fn(u64) + Sync)) -> Result<(Vec<Found>, bool)> {
    std::fs::read_dir(root)?;
    let drive = std::fs::metadata(root)?.dev();
    let mount = sys::mount_id(root);
    let seen = AtomicU64::new(0);
    let mut dirs = vec![Dir { path: root.into(), parent: 0, touched: 0, full: true }];
    let mut found = vec![];
    let mut from = 0;
    let pool = search::walkers().context(t!("No threads left to read the folders"))?;
    // Level by level, so a chain of folders a thousand deep needs no deep stack.
    while from < dirs.len() && found.len() < MOST {
        ensure!(!cancel.is_cancelled(), t!("Cancelled"));
        let to = dirs.len();
        let level: Vec<Seen> = pool.install(|| dirs[from..to].par_iter().map(|d| look(&d.path, limits, &seen, cancel)).collect());
        for (at, here) in level.into_iter().enumerate() {
            dirs[from + at].full |= here.full;
            found.extend(here.found);
            for (path, st) in here.dirs {
                if st.dev() != drive && sys::mount_id(&path) != mount {
                    dirs[from + at].full = true;
                } else {
                    dirs.push(Dir { full: keep.contains(&path), path, parent: from + at, touched: touched(&st) });
                }
            }
        }
        from = to;
        tick(seen.load(Relaxed));
    }
    ensure!(!cancel.is_cancelled(), t!("Cancelled"));
    let cut = found.len() >= MOST || from < dirs.len();
    // Folders that were not reached are not known to be empty.
    dirs[from..].iter_mut().for_each(|d| d.full = true);
    for at in (1..dirs.len()).rev() {
        if dirs[at].full {
            let parent = dirs[at].parent;
            dirs[parent].full = true;
        }
    }
    // The uppermost empty folder stands for all the empty ones inside.
    let empty = (1..dirs.len()).filter(|&i| !dirs[i].full && dirs[dirs[i].parent].full);
    found.extend(empty.map(|i| Found { path: dirs[i].path.clone(), kind: Kind::EmptyFolder, size: 0, touched: dirs[i].touched }));
    found.truncate(MOST);
    Ok((found, cut))
}

/// Whether it is still what it was found to be, and still inside `root`. Asked right before it goes.
pub fn still(root: &Path, item: &Found) -> bool {
    let inside = || Some(item.path.parent()?.canonicalize().ok()?.starts_with(root.canonicalize().ok()?));
    let Ok(st) = std::fs::symlink_metadata(&item.path) else { return false };
    inside() == Some(true)
        && match item.kind {
            Kind::EmptyFolder => st.is_dir() && is_empty(&item.path),
            Kind::EmptyFile => st.is_file() && st.len() == 0,
            Kind::BrokenLink => st.is_symlink() && std::fs::metadata(&item.path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            Kind::File => st.is_file() && on_disk(&st) == item.size && touched(&st) == item.touched,
        }
}

fn is_empty(dir: &Path) -> bool {
    let mut open = vec![dir.to_owned()];
    while let Some(dir) = open.pop() {
        let Ok(items) = std::fs::read_dir(&dir) else { return false };
        for item in items {
            match item.and_then(|i| Ok((i.path(), i.file_type()?))) {
                Ok((path, kind)) if kind.is_dir() => open.push(path),
                _ => return false,
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_could_go() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        for d in ["none/deeper/still", "keep", "half/empty", "half/full", "dots", ".secret/empty", "out"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        for (f, text) in [("half/full/a", "text"), ("dots/.b", ""), ("zero", ""), ("big", "0123456789")] {
            std::fs::write(p.join(f), text).unwrap();
        }
        let away = tempfile::tempdir().unwrap();
        std::fs::write(away.path().join("far"), "").unwrap();
        std::os::unix::fs::symlink(away.path(), p.join("out/link")).unwrap();
        std::os::unix::fs::symlink("nowhere", p.join("gone")).unwrap();
        std::os::unix::fs::symlink(".", p.join("half/loop")).unwrap();
        let look = |limits| {
            let mut all: Vec<_> = find(p, limits, &[p.join("keep")], &Cancel::default(), &|_| {}).unwrap().0;
            all.sort_by(|a, b| a.path.cmp(&b.path));
            all
        };
        let all = look(Limits { size: 8, before: 0 });
        let names: Vec<_> = all.iter().map(|f| (f.path.strip_prefix(p).unwrap().to_str().unwrap(), f.kind)).collect();
        assert_eq!(names, [("big", Kind::File), ("gone", Kind::BrokenLink), ("half/empty", Kind::EmptyFolder), ("none", Kind::EmptyFolder), ("zero", Kind::EmptyFile)]);
        assert!(all.iter().all(|f| still(p, f)));
        assert_eq!(look(Limits { size: u64::MAX, before: i64::MAX }).iter().filter(|f| f.kind == Kind::File).count(), 2, "both files are older than the end of time");

        // Everything changes between the search and the click.
        std::fs::write(p.join("none/deeper/still/new"), "").unwrap();
        std::fs::write(p.join("zero"), "now it has text").unwrap();
        std::fs::write(p.join("nowhere"), "").unwrap();
        std::fs::write(p.join("big"), "short").unwrap();
        std::fs::remove_dir_all(p.join("half")).unwrap();
        std::fs::create_dir(away.path().join("empty")).unwrap();
        std::os::unix::fs::symlink(away.path(), p.join("half")).unwrap();
        assert!(all.iter().all(|f| !still(p, f)));
    }

    #[test]
    fn a_deep_chain() {
        let t = tempfile::tempdir().unwrap();
        let mut deep = t.path().to_owned();
        (0..1500).for_each(|_| deep.push("d"));
        std::fs::create_dir_all(&deep).unwrap();
        let (all, cut) = find(t.path(), Limits { size: 1, before: 0 }, &[], &Cancel::default(), &|_| {}).unwrap();
        assert_eq!((all.len(), cut), (1, false));
        assert_eq!(all[0].path, t.path().join("d"));
    }
}
