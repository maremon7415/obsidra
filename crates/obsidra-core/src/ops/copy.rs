//! Copying and removing whole trees. A copy is built under a temporary name; the caller renames it into place.

use crate::t;
use super::{Control, names, sys};
use rayon::prelude::*;
use std::collections::hash_map::{Entry, HashMap};
use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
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
    /// The target is slow to write: nothing gets far ahead of it.
    pub behind: AtomicBool,
}

impl<'a> Cx<'a> {
    pub fn new(ctl: &'a Control) -> Self {
        Cx { ctl, stop: false.into(), clone: true.into(), range: true.into(), behind: false.into() }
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
    /// Further names of a file in `files`, and the name it was first seen under.
    pub twins: Vec<(Node, PathBuf)>,
    pub failed: Vec<(PathBuf, io::Error)>,
    /// One big file whose unfinished copy is kept when the connection to the drive breaks.
    pub resumable: bool,
}

impl Tree {
    pub fn count(&self) -> u64 {
        (self.dirs.len() + self.files.len() + self.twins.len()) as u64
    }

    pub fn all_files(&self) -> impl Iterator<Item = &Node> {
        self.files.iter().chain(self.twins.iter().map(|t| &t.0))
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

/// Side by side in the pool of a job, one after the other anywhere else.
fn every<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    if rayon::current_thread_index().is_some() { items.par_iter().filter_map(&f).collect() } else { items.iter().filter_map(f).collect() }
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
    let mut seen = HashMap::new();
    let read = |dir: &Node| {
        if let Err(e) = cx.check() {
            return Some(Err((PathBuf::new(), e)));
        }
        let (rel, path) = (&dir.rel, at(top, &dir.rel));
        let names: Vec<_> = match std::fs::read_dir(&path).and_then(|d| d.map(|e| e.map(|e| e.file_name())).collect()) {
            Ok(names) => names,
            Err(e) => return Some(Err((rel.clone(), e))),
        };
        let look = |name| (rel.join(&name), std::fs::symlink_metadata(path.join(&name)));
        Some(Ok(if names.len() < 64 { names.into_iter().map(look).collect::<Vec<_>>() } else { names.into_par_iter().with_min_len(32).map(look).collect() }))
    };
    // All folders of one depth, then the next.
    while next < tree.dirs.len() {
        let level = every(&tree.dirs[next..], read);
        cx.check()?;
        next = tree.dirs.len();
        for found in level {
            let found = match found {
                Ok(found) => found,
                Err(failed) => {
                    tree.failed.push(failed);
                    continue;
                }
            };
            for (rel, st) in found {
                match st {
                    Ok(st) if st.is_dir() => {
                        if mount.is_some() && sys::mount_id(&top.join(&rel)) != mount {
                            tree.failed.push((rel, io::Error::other(t!("Another drive is mounted here, so it was left alone."))));
                        } else {
                            tree.dirs.push(Node { rel, st });
                        }
                    }
                    Ok(st) if st.is_file() && st.nlink() > 1 => match seen.entry((st.dev(), st.ino())) {
                        Entry::Occupied(first) => tree.twins.push((Node { rel, st }, PathBuf::clone(first.get()))),
                        Entry::Vacant(free) => {
                            free.insert(rel.clone());
                            tree.files.push(Node { rel, st });
                        }
                    },
                    Ok(st) => tree.files.push(Node { rel, st }),
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => tree.failed.push((rel, e)),
                }
            }
        }
    }
    Ok(tree)
}

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A name for unfinished work. Listings hide everything that starts with `TEMP`.
pub const TEMP: &str = ".obsidra-";

/// A file to write to and read from that has no name: it is gone when nobody reads it any more.
pub fn nameless(dir: &Path) -> std::io::Result<File> {
    let _ = std::fs::create_dir_all(dir);
    let how = || {
        let mut how = OpenOptions::new();
        how.read(true).write(true).mode(0o600);
        how
    };
    // Not every file system can make files without a name.
    how().custom_flags(libc::O_TMPFILE).open(dir).or_else(|_| {
        let path = temp_in(dir);
        let file = how().create_new(true).open(&path)?;
        std::fs::remove_file(&path)?;
        Ok(file)
    })
}

pub fn temp_in(dir: &Path) -> PathBuf {
    loop {
        let path = dir.join(format!("{TEMP}{:x}-{:x}.part", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        if !sys::exists(&path) {
            return path;
        }
    }
}

/// A name for something real that has to step aside for a moment. Not hidden from listings and never
/// cleaned up: after a crash it is the only copy.
pub fn aside(path: &Path) -> PathBuf {
    loop {
        let mark = format!(".obsidra-{:x}", NEXT.fetch_add(1, Relaxed));
        let made = path.with_file_name(names::join(&[b".", sys::name(path).as_bytes()].concat(), &mark, b"", names::MAX));
        if !sys::exists(&made) {
            return made;
        }
    }
}

/// Smaller files are quicker to copy again than to look at.
const RESUME_FROM: u64 = 32 << 20;

/// Where the unfinished copy of one big file goes. The name says which file it is, down to its size and
/// date, so the same copy started again finds it. With the space it takes up already.
/// None for everything else, and while another copy is writing to it.
pub fn partial(dir: &Path, from: &Path, tree: &Tree) -> Option<(PathBuf, u64)> {
    let [Node { st, .. }] = &tree.files[..] else { return None };
    if !tree.dirs.is_empty() || !st.is_file() || st.len() < RESUME_FROM {
        return None;
    }
    let key = [from.canonicalize().ok()?.as_os_str().as_bytes(), format!("\0{}\0{}\0{}", st.len(), st.mtime(), st.mtime_nsec()).as_bytes()].concat();
    let path = dir.join(format!("{TEMP}r{}.part", &blake3::hash(&key).to_hex()[..20]));
    match open_partial(&path, false) {
        Ok(file) => Some((path, file.metadata().ok()?.blocks() * 512)),
        Err(e) if e.kind() == ErrorKind::NotFound => Some((path, 0)),
        Err(_) => None,
    }
}

/// Opens and locks an unfinished copy. The lock ends with the process, so a free one is a leftover.
fn open_partial(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(true).create(create).mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let st = file.metadata()?;
    // In a shared folder anyone could have put something there.
    if !st.is_file() || st.uid() != sys::uid() || st.nlink() != 1 {
        return Err(ErrorKind::PermissionDenied.into());
    }
    // SAFETY: the descriptor is open. Drives that know no locks answer with an error of their own.
    match sys::check(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } as i64) {
        Err(e) if e.kind() == ErrorKind::WouldBlock => Err(e),
        _ => Ok(file),
    }
}

/// Unfinished copies in a folder that the process `pid`, now gone, left there, and what they take up.
pub fn leftovers(dir: &Path, pid: u32) -> Vec<(PathBuf, u64)> {
    let own = format!("{TEMP}{pid:x}-");
    let quiet = Control::default();
    let left = |path: PathBuf| {
        let name = sys::name(&path).as_bytes();
        let ours = name.ends_with(b".part") && (name.starts_with(own.as_bytes()) || name.starts_with(format!("{TEMP}r").as_bytes()) && open_partial(&path, false).is_ok());
        let size = scan(&path, &Cx::new(&quiet), true).ok().filter(|_| ours)?.disk_bytes();
        Some((path, size))
    };
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_name().as_bytes().starts_with(TEMP.as_bytes())).filter_map(|e| left(e.path())).collect()
}

/// The drive went away in the middle. What is there may be worth going on with.
fn is_lost(e: &io::Error) -> bool {
    sys::is(e, &[libc::EIO, libc::ENODEV, libc::ENXIO, libc::ENOTCONN, libc::ESTALE, libc::EHOSTDOWN, libc::EHOSTUNREACH, libc::ETIMEDOUT, libc::ECONNRESET])
}

/// Copies `from` to `to`, a new path. Files that can't be read are returned, the rest is copied.
/// On an error, and when cancelled, nothing is left at `to`, except the unfinished copy of a big file
/// whose drive went away.
pub fn copy_tree(from: &Path, tree: &Tree, to: &Path, cx: &Cx, moving: bool) -> io::Result<Vec<(PathBuf, io::Error)>> {
    let done = build(from, tree, to, cx, moving);
    if done.as_ref().is_err_and(|e| !(tree.resumable && is_lost(e))) {
        discard(to);
    }
    done
}

fn build(from: &Path, tree: &Tree, to: &Path, cx: &Cx, moving: bool) -> io::Result<Vec<(PathBuf, io::Error)>> {
    if tree.dirs.is_empty() {
        copy_one(from, to, &tree.files[0].st, cx, moving, tree.resumable)?;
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
        copy_one(&from.join(&file.rel), &to.join(&file.rel), &file.st, cx, moving, false).err().map(|e| (file.rel.clone(), cx.note(e)))
    };
    let mut bad: Vec<_> = tree.files.par_iter().filter_map(copy).collect();
    for (twin, first) in &tree.twins {
        // Drives without hard links, and a first one that failed, get a copy of its own.
        if cx.check().is_err() {
            break;
        } else if std::fs::hard_link(to.join(first), to.join(&twin.rel)).is_ok() {
            cx.ctl.advance(1, 0);
        } else {
            cx.ctl.add_total(0, twin.st.len());
            bad.extend(copy(twin));
        }
    }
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

fn copy_one(from: &Path, to: &Path, st: &Metadata, cx: &Cx, moving: bool, resumable: bool) -> io::Result<()> {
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
        return Err(io::Error::other(t!("This is a socket or a device, which can not be copied.")));
    } else {
        // O_NONBLOCK: a file swapped for a fifo since the scan must not hang us.
        let source = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(from)?;
        if !source.metadata()?.is_file() {
            return Err(io::Error::other(t!("This file changed while it was being copied.")));
        }
        let target = if resumable { open_partial(to, true)? } else { OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(to)? };
        let copied = same_start(&source, &target, st.len(), cx).and_then(|done| copy_data(&source, &target, st, done, cx)).and_then(|len| {
            if moving && len != st.len() {
                return Err(io::Error::other(t!("This file changed while it was being moved.")));
            }
            if cx.ctl.0.verify.load(Relaxed) { verify(&source, &target, len, cx) } else { Ok(()) }
        });
        if let Err(e) = copied {
            drop(target);
            if !(resumable && is_lost(&e)) {
                let _ = std::fs::remove_file(to);
            }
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

/// Reads as much as `buffer` holds, or up to the end of the file.
fn read_full(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    let mut have = 0;
    while have < buffer.len() {
        match file.read_at(&mut buffer[have..], at + have as u64) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(have)
}

/// How much of an unfinished copy can stay. Compared rather than believed: after a power cut a file can be
/// longer than what really reached the disk.
fn same_start(from: &File, to: &File, len: u64, cx: &Cx) -> io::Result<u64> {
    let have = to.metadata()?.len().min(len);
    let (mut a, mut b) = (vec![0; if have > 0 { 1 << 20 } else { 0 }], vec![0; if have > 0 { 1 << 20 } else { 0 }]);
    let mut pos = 0;
    while pos < have {
        cx.check()?;
        let (n, m) = (read_full(from, &mut a, pos)?, read_full(to, &mut b, pos)?);
        if m == 0 || n < m || a[..m] != b[..m] {
            break;
        }
        pos += m as u64;
        cx.ctl.advance(0, m as u64);
    }
    if to.metadata()?.len() > pos {
        to.set_len(pos)?;
    }
    Ok(pos)
}

/// Reads the copy back from the drive, not from memory, and compares every byte.
fn verify(from: &File, to: &File, len: u64, cx: &Cx) -> io::Result<()> {
    to.sync_data()?;
    // SAFETY: an open descriptor. Only advice: a filesystem that ignores it still gets compared.
    unsafe { libc::posix_fadvise(to.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    let (mut a, mut b) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    let mut pos = 0;
    loop {
        cx.check()?;
        let (n, m) = (read_full(from, &mut a, pos)?, read_full(to, &mut b, pos)?);
        if a[..n] != b[..m] {
            return Err(io::Error::other(t!("The copy was read back and is not the same as the original, so it was removed. The drive or its cable may be failing, or the file was being changed.")));
        }
        if n == 0 {
            return if pos == len { Ok(()) } else { Err(io::Error::other(t!("This file changed while it was being copied."))) };
        }
        pos += n as u64;
        cx.ctl.advance(0, n as u64);
        // The original is read a second time, which is as much work for its drive as the first.
        cx.ctl.pace(n as u64)?;
    }
}

/// Copies from `pos` on and returns the length of the new file.
fn copy_data(from: &File, to: &File, st: &Metadata, mut pos: u64, cx: &Cx) -> io::Result<u64> {
    let len = st.len();
    // SAFETY: both descriptors are open; FICLONE takes the source as a plain integer.
    if len > 0 && pos == 0 && cx.clone.load(Relaxed) {
        if unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) } == 0 {
            cx.ctl.advance(0, len);
            return Ok(to.metadata()?.len());
        }
        if sys::is(&io::Error::last_os_error(), &[libc::EXDEV, libc::EOPNOTSUPP, libc::ENOTTY, libc::ENOSYS]) {
            cx.clone.store(false, Relaxed);
        }
    }
    // Files in /proc say they are empty and are not.
    if st.blocks() * 512 >= len {
        return copy_range(from, to, pos, None, len, cx);
    }
    // Sparse: copy the data, leave the holes.
    let seek = |at: u64, whence| {
        // SAFETY: the descriptor is open.
        sys::check(unsafe { libc::lseek(from.as_raw_fd(), at as _, whence) } as i64).map(|n| n as u64)
    };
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

/// The contents of one open file into another, new one: shared blocks and holes where the drive can.
pub fn contents(from: &File, to: &File, ctl: &Control) -> io::Result<u64> {
    copy_data(from, to, &from.metadata()?, 0, &Cx::new(ctl))
}

/// Has what was written up to `pos` put on the drive, and waits until all but the last few megabytes are.
/// Without it a slow drive gets gigabytes promised, the bar runs ahead, and whatever else writes waits.
fn drain(to: &File, pos: u64, sent: &mut u64, cx: &Cx) -> io::Result<()> {
    const STEP: u64 = 8 << 20;
    if !cx.behind.load(Relaxed) || pos < *sent + STEP {
        return Ok(());
    }
    let ask = |from: u64, len: u64, how| {
        // SAFETY: the descriptor is open. This only moves pages that are written anyway.
        sys::check(unsafe { libc::sync_file_range(to.as_raw_fd(), from as _, len as _, how) } as i64)
    };
    let before = sent.saturating_sub(STEP);
    let done = ask(*sent, pos - *sent, libc::SYNC_FILE_RANGE_WRITE)
        .and_then(|_| ask(before, *sent - before, libc::SYNC_FILE_RANGE_WAIT_BEFORE | libc::SYNC_FILE_RANGE_WRITE | libc::SYNC_FILE_RANGE_WAIT_AFTER));
    *sent = pos;
    match done {
        // The kernel tells about a failed write once.
        Err(e) if sys::is(&e, &[libc::EIO, libc::ENOSPC, libc::EDQUOT]) => Err(e),
        _ => Ok(()),
    }
}

/// Copies from `pos` to `end`, or to the end of the file, and returns where it stopped.
fn copy_range(from: &File, to: &File, mut pos: u64, end: Option<u64>, len: u64, cx: &Cx) -> io::Result<u64> {
    let stop = end.unwrap_or(len);
    let mut sent = pos;
    while pos < stop && cx.range.load(Relaxed) {
        cx.check()?;
        let (mut read, mut write) = (pos as libc::loff_t, pos as libc::loff_t);
        let chunk = (stop - pos).min(Control::portion(8 << 20)) as usize;
        // SAFETY: open descriptors and two live offsets.
        let n = unsafe { libc::copy_file_range(from.as_raw_fd(), &mut read, to.as_raw_fd(), &mut write, chunk, 0) };
        match sys::check(n as i64) {
            // Some filesystems say 0 when they mean "I can't"; the plain loop below knows the truth.
            Ok(0) => break,
            Ok(n) => {
                pos += n as u64;
                drain(to, pos, &mut sent, cx)?;
                cx.ctl.advance(0, n as u64);
                cx.ctl.pace(n as u64)?;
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
        let want = end.map_or(buffer.len(), |end| buffer.len().min((end - pos) as usize)).min(Control::portion(1 << 20) as usize);
        let n = match from.read_at(&mut buffer[..want], pos) {
            Ok(0) => return Ok(pos),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all_at(&buffer[..n], pos)?;
        pos += n as u64;
        drain(to, pos, &mut sent, cx)?;
        cx.ctl.advance(0, n as u64);
        cx.ctl.pace(n as u64)?;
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
            // Writable already may mean that a neighbour was faster.
            if mode & 0o200 == 0 && std::fs::set_permissions(parent, PermissionsExt::from_mode(mode | 0o700)).is_err() {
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
    let stopped = AtomicBool::new(false);
    let one = |node: &Node, remove: fn(&Path) -> io::Result<()>, blame: bool| {
        if stopped.load(Relaxed) || cx.check().is_err() {
            stopped.store(true, Relaxed);
            return None;
        }
        let path = at(top, &node.rel);
        cx.ctl.set_current(&path);
        let done = insist(&path, remove);
        cx.ctl.advance(1, 0);
        match done {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            // A folder that is not empty because of an earlier failure needs no second message.
            Err(e) if blame && sys::is(&e, &[libc::ENOTEMPTY, libc::EBUSY]) => None,
            Err(e) => Some((node.rel.clone(), e)),
            Ok(()) => None,
        }
    };
    failed.extend(every(&tree.files, |n| one(n, |p| std::fs::remove_file(p), false)));
    failed.extend(every(&tree.twins, |t| one(&t.0, |p| std::fs::remove_file(p), false)));
    // From the deepest level up: what is in a folder goes before the folder.
    let depth = |n: &Node| n.rel.components().count();
    for level in tree.dirs.chunk_by(|a, b| depth(a) == depth(b)).rev() {
        let blame = !failed.is_empty();
        failed.extend(every(level, |n| one(n, |p| std::fs::remove_dir(p), blame)));
    }
    if stopped.load(Relaxed) {
        // Last, where the caller looks for it.
        failed.push((PathBuf::new(), cancelled()));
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
    if let Some(n) = tree.all_files().find(|n| !same(n)) {
        return (false, vec![(n.rel.clone(), io::Error::other(t!("This file changed while it was being moved. It was copied, and the original was kept.")))]);
    }
    let quiet = Control::default();
    (true, remove(top, tree, &Cx::new(&quiet)))
}
