//! Copying and removing whole trees. A copy is built under a temporary name; the caller renames it into place.

use super::{Control, sys};
use rayon::prelude::*;
use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// What the workers of one run share.
pub struct Cx<'a> {
    pub ctl: &'a Control,
    /// Set when going on is pointless, such as a full drive.
    pub stop: AtomicBool,
    clone: AtomicBool,
    range: AtomicBool,
}

impl<'a> Cx<'a> {
    pub fn new(ctl: &'a Control) -> Self {
        Cx { ctl, stop: false.into(), clone: true.into(), range: true.into() }
    }

    /// Waits while paused; an error once cancelled or stopped.
    pub fn check(&self) -> io::Result<()> {
        if self.stop.load(Relaxed) { Err(cancelled()) } else { self.ctl.check() }
    }

    /// Looks at an error on its way out and stops everything when the drive itself is the problem.
    pub fn note(&self, e: io::Error) -> io::Error {
        if sys::is(&e, &[libc::ENOSPC, libc::EDQUOT, libc::EROFS, libc::ENODEV, libc::ENOTCONN, libc::ESTALE]) {
            self.stop.store(true, Relaxed);
        }
        e
    }
}

pub fn cancelled() -> io::Error {
    io::Error::from_raw_os_error(libc::ECANCELED)
}

pub fn is_cancelled(e: &io::Error) -> bool {
    sys::is(e, &[libc::ECANCELED])
}

pub struct Node {
    /// Relative to the top of the tree; empty for the top itself.
    pub rel: PathBuf,
    pub st: Metadata,
}

/// Everything under a path. Parents come before their children in `dirs`.
#[derive(Default)]
pub struct Tree {
    pub dirs: Vec<Node>,
    pub files: Vec<Node>,
    pub failed: Vec<(PathBuf, io::Error)>,
}

impl Tree {
    pub fn count(&self) -> u64 {
        (self.dirs.len() + self.files.len()) as u64
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().filter(|n| n.st.is_file()).map(|n| n.st.len()).sum()
    }

    /// What it takes on a disk; a sparse file takes less than its length.
    pub fn disk_bytes(&self) -> u64 {
        let on_disk = |st: &Metadata| if st.blocks() == 0 { st.len() } else { st.len().min(st.blocks() * 512) };
        self.files.iter().filter(|n| n.st.is_file()).map(|n| on_disk(&n.st)).sum()
    }
}

/// `join("")` would add a slash, which opens a link instead of naming it.
pub fn at(top: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() { top.into() } else { top.join(rel) }
}

/// `stay`: leave out other drives mounted inside, and report them.
pub fn scan(top: &Path, cx: &Cx, stay: bool) -> io::Result<Tree> {
    let mut tree = Tree::default();
    let st = std::fs::symlink_metadata(top)?;
    if !st.is_dir() {
        tree.files.push(Node { rel: PathBuf::new(), st });
        return Ok(tree);
    }
    let mount = if stay { sys::mount_id(top) } else { None };
    tree.dirs.push(Node { rel: PathBuf::new(), st });
    let mut next = 0;
    while next < tree.dirs.len() {
        cx.check()?;
        let rel = tree.dirs[next].rel.clone();
        next += 1;
        let dir = at(top, &rel);
        let names: Vec<_> = match std::fs::read_dir(&dir).and_then(|d| d.map(|e| e.map(|e| e.file_name())).collect()) {
            Ok(names) => names,
            Err(e) => {
                tree.failed.push((rel, e));
                continue;
            }
        };
        let look = |name| (rel.join(&name), std::fs::symlink_metadata(dir.join(&name)));
        let found: Vec<_> = if names.len() < 64 { names.into_iter().map(look).collect() } else { names.into_par_iter().with_min_len(32).map(look).collect() };
        for (rel, st) in found {
            match st {
                Ok(st) if st.is_dir() => {
                    if mount.is_some() && sys::mount_id(&top.join(&rel)) != mount {
                        tree.failed.push((rel, io::Error::other("Another drive is mounted here, so it was left alone.")));
                    } else {
                        tree.dirs.push(Node { rel, st });
                    }
                }
                Ok(st) => tree.files.push(Node { rel, st }),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => tree.failed.push((rel, e)),
            }
        }
    }
    Ok(tree)
}

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A name for unfinished work. Listings hide everything that starts with `TEMP`.
pub const TEMP: &str = ".obsidra-";

pub fn temp_in(dir: &Path) -> PathBuf {
    loop {
        let path = dir.join(format!("{TEMP}{:x}-{:x}.part", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        if !sys::exists(&path) {
            return path;
        }
    }
}

/// Copies `from` to `to`, a new path. Files that can't be read are returned, the rest is copied.
/// On an error, and when cancelled, nothing is left at `to`.
pub fn copy_tree(from: &Path, tree: &Tree, to: &Path, cx: &Cx, moving: bool) -> io::Result<Vec<(PathBuf, io::Error)>> {
    let done = build(from, tree, to, cx, moving);
    if done.is_err() {
        discard(to);
    }
    done
}

fn build(from: &Path, tree: &Tree, to: &Path, cx: &Cx, moving: bool) -> io::Result<Vec<(PathBuf, io::Error)>> {
    if tree.dirs.is_empty() {
        copy_one(from, to, &tree.files[0].st, cx, moving)?;
        return Ok(vec![]);
    }
    let mut failed: Vec<(PathBuf, io::Error)> = vec![];
    for dir in &tree.dirs {
        cx.check()?;
        if failed.iter().any(|(bad, _)| dir.rel.starts_with(bad)) {
            continue;
        }
        if let Err(e) = DirBuilder::new().mode(0o700).create(at(to, &dir.rel)) {
            let e = cx.note(e);
            if dir.rel.as_os_str().is_empty() || cx.stop.load(Relaxed) {
                return Err(e);
            }
            failed.push((dir.rel.clone(), e));
        }
    }
    let lost_dirs = failed.len();
    let copy = |file: &Node| {
        if failed.iter().any(|(bad, _)| file.rel.starts_with(bad)) {
            return None;
        }
        copy_one(&from.join(&file.rel), &to.join(&file.rel), &file.st, cx, moving).err().map(|e| (file.rel.clone(), cx.note(e)))
    };
    let bad: Vec<_> = tree.files.par_iter().filter_map(copy).collect();
    if cx.check().is_err() {
        // The error that stopped the run says more than the "cancelled" of its neighbours.
        return Err(bad.into_iter().map(|(_, e)| e).find(|e| !is_cancelled(e)).unwrap_or_else(cancelled));
    }
    failed.extend(bad);
    for dir in tree.dirs.iter().rev() {
        if failed[..lost_dirs].iter().any(|(bad, _)| dir.rel.starts_with(bad)) {
            continue;
        }
        let (source, target) = (at(from, &dir.rel), at(to, &dir.rel));
        if let (Ok(source), Ok(target)) = (File::open(source), File::open(&target)) {
            finish(&source, &target, &dir.st, moving);
        }
        let _ = sys::set_times(&target, &dir.st);
        cx.ctl.advance(1, 0);
    }
    Ok(failed)
}

/// Owner, attributes and mode, as far as the target knows them.
fn finish(from: &File, to: &File, st: &Metadata, moving: bool) {
    if moving {
        let _ = std::os::unix::fs::fchown(to, Some(st.uid()), Some(st.gid()));
    }
    sys::copy_xattrs(from, to);
    let mut mode = st.mode() & 0o7777;
    // Set-user-id must not pass to a new owner.
    if mode & 0o6000 != 0 && !to.metadata().is_ok_and(|t| (t.uid(), t.gid()) == (st.uid(), st.gid())) {
        mode &= 0o1777;
    }
    let _ = to.set_permissions(PermissionsExt::from_mode(mode));
}

fn copy_one(from: &Path, to: &Path, st: &Metadata, cx: &Cx, moving: bool) -> io::Result<()> {
    cx.check()?;
    cx.ctl.set_current(from);
    let kind = st.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        if moving {
            let _ = std::os::unix::fs::lchown(to, Some(st.uid()), Some(st.gid()));
        }
    } else if kind.is_fifo() {
        // SAFETY: the path is NUL-terminated.
        sys::check(unsafe { libc::mkfifo(sys::c(to)?.as_ptr(), st.mode() & 0o777) } as i64)?;
    } else if !kind.is_file() {
        return Err(io::Error::other("This is a socket or a device, which can not be copied."));
    } else {
        // O_NONBLOCK: a file swapped for a fifo since the scan must not hang us.
        let source = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(from)?;
        if !source.metadata()?.is_file() {
            return Err(io::Error::other("This file changed while it was being copied."));
        }
        let target = OpenOptions::new().write(true).create_new(true).mode(0o600).open(to)?;
        let copied = copy_data(&source, &target, st, cx).and_then(|len| {
            if moving && len != st.len() { Err(io::Error::other("This file changed while it was being moved.")) } else { Ok(()) }
        });
        if let Err(e) = copied {
            drop(target);
            let _ = std::fs::remove_file(to);
            return Err(e);
        }
        finish(&source, &target, st, moving);
        // A network drive may only report a failed write when the file is closed.
        // SAFETY: the descriptor is given up here and closed exactly once.
        let closed = sys::check(unsafe { libc::close(std::os::fd::IntoRawFd::into_raw_fd(target)) } as i64);
        if let Err(e) = closed {
            let _ = std::fs::remove_file(to);
            return Err(e);
        }
    }
    let _ = sys::set_times(to, st);
    cx.ctl.advance(1, 0);
    Ok(())
}

/// Returns the length of the new file.
fn copy_data(from: &File, to: &File, st: &Metadata, cx: &Cx) -> io::Result<u64> {
    let len = st.len();
    // SAFETY: both descriptors are open; FICLONE takes the source as a plain integer.
    if len > 0 && cx.clone.load(Relaxed) {
        if unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) } == 0 {
            cx.ctl.advance(0, len);
            return Ok(to.metadata()?.len());
        }
        if sys::is(&io::Error::last_os_error(), &[libc::EXDEV, libc::EOPNOTSUPP, libc::ENOTTY, libc::ENOSYS]) {
            cx.clone.store(false, Relaxed);
        }
    }
    if st.blocks() * 512 >= len || st.blocks() == 0 && len < 1 << 20 {
        return copy_range(from, to, 0, None, len, cx);
    }
    // Sparse: copy the data, leave the holes.
    let seek = |at: u64, whence| {
        // SAFETY: the descriptor is open.
        sys::check(unsafe { libc::lseek(from.as_raw_fd(), at as _, whence) } as i64).map(|n| n as u64)
    };
    let mut pos = 0;
    while pos < len {
        let start = match seek(pos, libc::SEEK_DATA) {
            Ok(start) => start,
            Err(e) if sys::is(&e, &[libc::ENXIO]) => break,
            // No SEEK_DATA here: all of it is data.
            Err(_) => return copy_range(from, to, pos, None, len, cx),
        };
        let end = seek(start, libc::SEEK_HOLE).unwrap_or(len);
        cx.ctl.advance(0, start - pos);
        pos = copy_range(from, to, start, Some(end), len, cx)?;
        if pos < end {
            break;
        }
    }
    let len = from.metadata()?.len();
    to.set_len(len)?;
    Ok(len)
}

/// Copies from `pos` to `end`, or to the end of the file, and returns where it stopped.
fn copy_range(from: &File, to: &File, mut pos: u64, end: Option<u64>, len: u64, cx: &Cx) -> io::Result<u64> {
    let stop = end.unwrap_or(len);
    while pos < stop && cx.range.load(Relaxed) {
        cx.check()?;
        let (mut read, mut write) = (pos as libc::loff_t, pos as libc::loff_t);
        let chunk = (stop - pos).min(8 << 20) as usize;
        // SAFETY: open descriptors and two live offsets.
        let n = unsafe { libc::copy_file_range(from.as_raw_fd(), &mut read, to.as_raw_fd(), &mut write, chunk, 0) };
        match sys::check(n as i64) {
            // Some filesystems say 0 when they mean "I can't"; the plain loop below knows the truth.
            Ok(0) => break,
            Ok(n) => {
                pos += n as u64;
                cx.ctl.advance(0, n as u64);
            }
            Err(e) if sys::is(&e, &[libc::ENOSPC, libc::EDQUOT, libc::EIO, libc::EFBIG]) => return Err(e),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => {
                cx.range.store(false, Relaxed);
            }
        }
    }
    if end == Some(pos) {
        return Ok(pos);
    }
    // One byte more than the rest, so the first short read already meets the end of the file.
    let mut buffer = vec![0u8; (stop.saturating_sub(pos) + 1).clamp(4096, 1 << 20) as usize];
    loop {
        cx.check()?;
        let want = end.map_or(buffer.len(), |end| buffer.len().min((end - pos) as usize));
        let n = match from.read_at(&mut buffer[..want], pos) {
            Ok(0) => return Ok(pos),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all_at(&buffer[..n], pos)?;
        pos += n as u64;
        cx.ctl.advance(0, n as u64);
        if end == Some(pos) {
            return Ok(pos);
        }
    }
}

/// Removes our own unfinished copy.
pub fn discard(path: &Path) {
    let quiet = Control::default();
    delete(path, &Cx::new(&quiet));
}

/// Removes, and when a read-only folder that we own is in the way, makes it writable first.
fn insist(path: &Path, remove: fn(&Path) -> io::Result<()>) -> io::Result<()> {
    match remove(path) {
        Err(e) if sys::is(&e, &[libc::EACCES]) => {
            let parent = path.parent().ok_or(ErrorKind::PermissionDenied)?;
            let mode = std::fs::metadata(parent)?.mode();
            if mode & 0o200 != 0 || std::fs::set_permissions(parent, PermissionsExt::from_mode(mode | 0o700)).is_err() {
                return Err(e);
            }
            remove(path)
        }
        done => done,
    }
}

/// Deletes for good. Links are removed, never followed, and other drives are left alone.
pub fn delete(path: &Path, cx: &Cx) -> Vec<(PathBuf, io::Error)> {
    let tree = match scan(path, cx, true) {
        Ok(tree) => tree,
        Err(e) => return vec![(PathBuf::new(), e)],
    };
    cx.ctl.add_total(tree.count(), 0);
    remove(path, tree, cx)
}

fn remove(top: &Path, tree: Tree, cx: &Cx) -> Vec<(PathBuf, io::Error)> {
    let mut failed = tree.failed;
    let steps = tree.files.iter().map(|n| (n, false)).chain(tree.dirs.iter().rev().map(|n| (n, true)));
    for (node, is_dir) in steps {
        if let Err(e) = cx.check() {
            failed.push((node.rel.clone(), e));
            return failed;
        }
        let path = at(top, &node.rel);
        cx.ctl.set_current(&path);
        match insist(&path, if is_dir { |p| std::fs::remove_dir(p) } else { |p| std::fs::remove_file(p) }) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            // A folder that is not empty because of an earlier failure needs no second message.
            Err(e) if is_dir && !failed.is_empty() && sys::is(&e, &[libc::ENOTEMPTY, libc::EBUSY]) => {}
            Err(e) => failed.push((node.rel.clone(), e)),
            Ok(()) => {}
        }
        cx.ctl.advance(1, 0);
    }
    failed
}

/// The last step of a move between drives: removes exactly the files that were copied, and none of them
/// if any changed since. Files added meanwhile keep their folder.
/// False when nothing was removed.
pub fn remove_moved(top: &Path, tree: Tree) -> (bool, Vec<(PathBuf, io::Error)>) {
    let same = |n: &Node| {
        let key = |st: &Metadata| (st.dev(), st.ino(), st.len(), st.mtime(), st.mtime_nsec());
        std::fs::symlink_metadata(at(top, &n.rel)).is_ok_and(|now| key(&now) == key(&n.st))
    };
    if let Some(n) = tree.files.iter().find(|n| !same(n)) {
        return (false, vec![(n.rel.clone(), io::Error::other("This file changed while it was being moved. It was copied, and the original was kept."))]);
    }
    let quiet = Control::default();
    (true, remove(top, tree, &Cx::new(&quiet)))
}
