//! The files that are shared, and nothing else of the disk.
//!
//! Every step down is one `openat` that refuses links, so neither a name from outside nor a link inside leads out,
//! also when somebody moves folders around meanwhile.

use crate::t;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

pub struct Tree {
    /// What the user picked, by the name it is shown under.
    roots: Vec<(OsString, PathBuf)>,
}

pub struct Item {
    pub name: OsString,
    pub about: Metadata,
}

fn no() -> io::Error {
    io::ErrorKind::NotFound.into()
}

/// Hidden files are left out: a folder that is shared for its pictures may hold settings and keys.
fn is_shown(name: &OsStr) -> bool {
    !name.as_bytes().starts_with(b".")
}

impl Tree {
    /// Links that were picked are followed once, here. What is no file or folder is left out.
    pub fn new(picked: &[PathBuf]) -> Self {
        let named = |p: &PathBuf| Some((p.file_name().unwrap_or(OsStr::new(t!("Files"))).to_owned(), p.canonicalize().ok()?));
        Tree { roots: picked.iter().filter_map(named).filter(|(_, p)| p.is_file() || p.is_dir()).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// The folder that was picked, when it was only that.
    pub fn only_folder(&self) -> Option<&OsStr> {
        match &self.roots[..] {
            [(name, path)] if path.is_dir() => Some(name),
            _ => None,
        }
    }

    pub fn roots(&self) -> Vec<Item> {
        self.roots.iter().filter_map(|(name, path)| Some(Item { name: name.clone(), about: open_root(path).ok()?.metadata().ok()? })).collect()
    }

    pub fn name(&self, root: usize) -> Option<&OsStr> {
        Some(&self.roots.get(root)?.0)
    }

    /// `below` comes from outside.
    pub fn open(&self, root: usize, below: &[OsString]) -> io::Result<(File, Metadata, PathBuf)> {
        let mut path = self.roots.get(root).ok_or_else(no)?.1.clone();
        let mut at = open_root(&path)?;
        for name in below {
            let bytes = name.as_bytes();
            if bytes.is_empty() || !is_shown(name) || bytes.contains(&b'/') || bytes.len() > 255 {
                return Err(no());
            }
            let c = CString::new(bytes).map_err(|_| no())?;
            // SAFETY: the folder is open and the name ends in NUL.
            at = file(unsafe { libc::openat(at.as_raw_fd(), c.as_ptr(), FLAGS) })?;
            path.push(name);
        }
        let about = at.metadata()?;
        if !about.is_file() && !about.is_dir() {
            return Err(no());
        }
        Ok((at, about, path))
    }

    /// What is in a folder that `open` gave, folders first, at most `most` things.
    pub fn list(folder: &File, most: usize) -> io::Result<Vec<Item>> {
        let read = std::fs::read_dir(format!("/proc/self/fd/{}", folder.as_raw_fd()))?;
        let item = |e: std::fs::DirEntry| Some(Item { name: e.file_name(), about: e.metadata().ok().filter(|m| m.is_file() || m.is_dir())? });
        let mut all: Vec<Item> = read.flatten().filter(|e| is_shown(&e.file_name())).filter_map(item).take(most).collect();
        all.sort_by(|a, b| b.about.is_dir().cmp(&a.about.is_dir()).then_with(|| crate::sort::natural(a.name.as_bytes(), b.name.as_bytes())));
        Ok(all)
    }
}

/// A pipe would wait for its other end, and a link would lead away.
const FLAGS: i32 = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY;

fn file(fd: i32) -> io::Result<File> {
    // SAFETY: a number that open gave belongs to nobody else.
    if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(unsafe { File::from_raw_fd(fd) }) }
}

fn open_root(path: &Path) -> io::Result<File> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| no())?;
    // SAFETY: the name ends in NUL.
    file(unsafe { libc::open(c.as_ptr(), FLAGS) })
}

/// "a%20b/c" as names. None for anything that is not written the usual way.
pub fn names(path: &str) -> Option<Vec<OsString>> {
    let part = |part: &str| {
        let (mut out, mut bytes) = (vec![], part.bytes());
        while let Some(b) = bytes.next() {
            let mut hex = || bytes.next().and_then(|b| (b as char).to_digit(16));
            out.push(if b == b'%' { (hex()? * 16 + hex()?) as u8 } else { b });
        }
        let bad = out.is_empty() || out == b"." || out == b".." || out.iter().any(|b| matches!(b, 0 | b'/'));
        (!bad).then(|| OsString::from_vec(out))
    };
    let path = path.trim_end_matches('/');
    let all: Vec<&str> = if path.is_empty() { vec![] } else { path.split('/').collect() };
    if all.len() > 128 { None } else { all.into_iter().map(part).collect() }
}

pub fn escaped(name: &OsStr) -> String {
    name.as_bytes().iter().map(|&b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
