//! The system calls the standard library has no wrapper for, and the mount table.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn c(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

pub fn check(result: i64) -> io::Result<i64> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

pub fn is(e: &io::Error, codes: &[i32]) -> bool {
    e.raw_os_error().is_some_and(|c| codes.contains(&c))
}

fn renameat2(from: &Path, to: &Path, flags: u32) -> io::Result<()> {
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: both paths are NUL-terminated and outlive the call.
    check(unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), flags) }).map(drop)
}

const NO_FLAGS: [i32; 3] = [libc::EINVAL, libc::ENOSYS, libc::EOPNOTSUPP];

pub fn exists(path: &Path) -> bool {
    // A path that can't be looked at counts as taken: better a refusal than an overwrite.
    !matches!(std::fs::symlink_metadata(path), Err(e) if is(&e, &[libc::ENOENT, libc::ENOTDIR]))
}

/// Renames, never over something that is already there.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let go = || match renameat2(from, to, libc::RENAME_NOREPLACE) {
        // FAT, exFAT on older kernels, NFS and FUSE know no flags.
        Err(e) if is(&e, &NO_FLAGS) => {
            if exists(to) {
                return Err(io::Error::from_raw_os_error(libc::EEXIST));
            }
            std::fs::rename(from, to)
        }
        done => done,
    };
    let done = go();
    // The kernel wants write access to a folder that changes parents; its owner may grant that.
    if let Err(e) = &done
        && is(e, &[libc::EACCES])
        && let Ok(st) = std::fs::symlink_metadata(from)
        && st.is_dir()
        && st.mode() & 0o200 == 0
        && std::fs::set_permissions(from, PermissionsExt::from_mode(st.mode() | 0o700)).is_ok()
    {
        let again = go();
        let _ = std::fs::set_permissions(if again.is_ok() { to } else { from }, st.permissions());
        return again;
    }
    done
}

/// Swaps two paths in one step; false when the filesystem can't.
pub fn exchange(a: &Path, b: &Path) -> io::Result<bool> {
    match renameat2(a, b, libc::RENAME_EXCHANGE) {
        Ok(()) => Ok(true),
        Err(e) if is(&e, &NO_FLAGS) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Changes at every mount point but not at a btrfs subvolume. None on kernels before 5.8.
pub fn mount_id(path: &Path) -> Option<u64> {
    let path = c(path).ok()?;
    let mut out = std::mem::MaybeUninit::<libc::statx>::zeroed();
    let flags = libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT;
    // SAFETY: `path` is NUL-terminated and `out` is a writable, zeroed statx buffer.
    let st = unsafe {
        (libc::statx(libc::AT_FDCWD, path.as_ptr(), flags, libc::STATX_MNT_ID, out.as_mut_ptr()) == 0).then(|| out.assume_init())
    }?;
    (st.stx_mask & libc::STATX_MNT_ID != 0).then_some(st.stx_mnt_id)
}

pub fn is_mount_point(path: &Path) -> bool {
    let Some(parent) = path.parent() else { return true };
    let is_dir = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    is_dir && matches!((mount_id(path), mount_id(parent)), (Some(a), Some(b)) if a != b)
}

pub fn set_times(path: &Path, st: &Metadata) -> io::Result<()> {
    put_times(path, (st.mtime(), st.mtime_nsec()), (st.atime(), st.atime_nsec()))
}

/// Seconds and nanoseconds of the last change and the last opening.
pub fn put_times(path: &Path, modified: (i64, i64), opened: (i64, i64)) -> io::Result<()> {
    let path = c(path)?;
    let times = [opened, modified].map(|t| libc::timespec { tv_sec: t.0 as _, tv_nsec: t.1 as _ });
    // SAFETY: `times` holds the two entries the call reads.
    check(unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) } as i64).map(drop)
}

/// Copies what the target can hold; FAT and most network drives hold none, and that is fine.
pub fn copy_xattrs(from: &File, to: &File) {
    let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
    // SAFETY: a null buffer of size 0 asks for the length only.
    let len = unsafe { libc::flistxattr(from, std::ptr::null_mut(), 0) };
    if len <= 0 {
        return;
    }
    let mut names = vec![0u8; len as usize];
    // SAFETY: the buffer is as long as stated.
    let len = unsafe { libc::flistxattr(from, names.as_mut_ptr().cast(), names.len()) };
    names.truncate(len.max(0) as usize);
    for name in names.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let name = CString::new(name).expect("split at NUL");
        // SAFETY: as above, and `name` is NUL-terminated.
        unsafe {
            let size = libc::fgetxattr(from, name.as_ptr(), std::ptr::null_mut(), 0);
            if size < 0 {
                continue;
            }
            let mut value = vec![0u8; size as usize];
            let size = libc::fgetxattr(from, name.as_ptr(), value.as_mut_ptr().cast(), value.len());
            if size >= 0 {
                libc::fsetxattr(to, name.as_ptr(), value.as_ptr().cast(), size as usize, 0);
            }
        }
    }
}

/// Waits until everything written to the filesystem that holds `path` is on the disk.
pub fn sync_fs(path: &Path) -> io::Result<()> {
    let dir = File::open(path)?;
    // SAFETY: the descriptor is open for the length of the call.
    match check(unsafe { libc::syncfs(dir.as_raw_fd()) } as i64) {
        Err(e) if !is(&e, &[libc::ENOSYS, libc::EINVAL, libc::EOPNOTSUPP]) => Err(e),
        _ => Ok(()),
    }
}

/// The same for a few files and folders in `dir` only: the whole filesystem would also have to write what
/// others are busy with.
pub fn sync_few(dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
    for path in paths {
        match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).and_then(|f| f.sync_all()) {
            Ok(()) => {}
            // The kernel tells about a failed write once, so asking in another way could hide it.
            Err(e) if is(&e, &[libc::EIO, libc::ENOSPC, libc::EDQUOT]) => return Err(e),
            // A link, or a file nobody may read.
            Err(_) => return sync_fs(dir),
        }
    }
    Ok(())
}

pub fn statfs(path: &Path) -> Option<libc::statfs> {
    let path = c(path).ok()?;
    let mut out = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    // SAFETY: `path` is NUL-terminated and `out` is a writable, zeroed buffer.
    unsafe { (libc::statfs(path.as_ptr(), out.as_mut_ptr()) == 0).then(|| out.assume_init()) }
}

pub fn uid() -> u32 {
    // SAFETY: always succeeds.
    unsafe { libc::geteuid() }
}

pub struct Mount {
    pub at: PathBuf,
    pub kind: String,
    pub source: PathBuf,
}

pub fn mounts() -> Vec<Mount> {
    std::fs::read("/proc/self/mountinfo").map(|text| parse_mounts(&text)).unwrap_or_default()
}

fn parse_mounts(text: &[u8]) -> Vec<Mount> {
    text.split(|&b| b == b'\n')
        .filter_map(|line| {
            let mut words = line.split(|&b| b == b' ');
            let at = PathBuf::from(unescape(words.nth(4)?));
            let mut rest = words.skip_while(|w| *w != b"-").skip(1);
            Some(Mount { at, kind: String::from_utf8_lossy(rest.next()?).into_owned(), source: unescape(rest.next()?).into() })
        })
        .collect()
}

/// mountinfo writes a space as `\040`.
fn unescape(word: &[u8]) -> OsString {
    let mut out = Vec::with_capacity(word.len());
    let mut i = 0;
    while i < word.len() {
        let octal = word.get(i + 1..i + 4).filter(|_| word[i] == b'\\').and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
        out.push(octal.unwrap_or(word[i]));
        i += if octal.is_some() { 4 } else { 1 };
    }
    OsString::from_vec(out)
}

/// The mount that holds `path`, which must be absolute and free of links.
pub fn mount_of(path: &Path) -> Option<Mount> {
    // The last one listed wins: it covers the earlier ones at the same place.
    mounts().into_iter().rev().filter(|m| path.starts_with(&m.at)).reduce(|best, m| if m.at.as_os_str().len() > best.at.as_os_str().len() { m } else { best })
}

/// What the kernel knows about the disk under a folder. A partition counts as its disk.
fn disk(dir: &Path) -> Option<PathBuf> {
    let dir = dir.canonicalize().ok()?;
    let dev = std::fs::metadata(mount_of(&dir)?.source).ok()?.rdev();
    let base = PathBuf::from(format!("/sys/dev/block/{}:{}", libc::major(dev), libc::minor(dev))).canonicalize().ok()?;
    [base.as_path(), base.parent()?].into_iter().find(|b| b.join("queue/rotational").exists()).map(Path::to_owned)
}

/// A spinning disk, where one stream is faster than eight.
pub fn is_rotational(dir: &Path) -> bool {
    disk(dir).and_then(|d| std::fs::read(d.join("queue/rotational")).ok()).is_some_and(|v| v.first() == Some(&b'1'))
}

/// A stick, a card, or a disk in a USB case: it is pulled out once the copy says it is done.
pub fn is_pluggable(dir: &Path) -> bool {
    disk(dir).is_some_and(|d| std::fs::read(d.join("removable")).is_ok_and(|v| v.first() == Some(&b'1')) || d.components().any(|c| c.as_os_str().as_bytes().starts_with(b"usb")))
}

/// The same for every folder on one disk; a network share counts as a disk.
pub fn drive(dir: &Path) -> PathBuf {
    disk(dir).or_else(|| Some(mount_of(&dir.canonicalize().ok()?)?.source)).unwrap_or_default()
}

pub fn name(path: &Path) -> &OsStr {
    path.file_name().unwrap_or(path.as_os_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_mount_table() {
        let m = parse_mounts(b"36 35 98:0 / /run/media/My\\040Disk rw shared:1 master:2 - vfat /dev/sdb1 rw\n1 2 0:1 / / rw - btrfs /dev/x rw\n");
        assert_eq!((m[0].at.as_path(), m[0].kind.as_str()), (Path::new("/run/media/My Disk"), "vfat"));
        assert_eq!((m[1].at.as_path(), m[1].source.as_path()), (Path::new("/"), Path::new("/dev/x")));
        assert!(mount_of(Path::new("/")).is_some());
        assert_eq!(drive(Path::new("/usr")), drive(Path::new("/usr/bin")));
        assert_ne!(drive(Path::new("/usr")), drive(Path::new("/dev/shm")));
        assert!(is_mount_point(Path::new("/dev/shm")) && !is_mount_point(Path::new("/etc")));
    }
}
