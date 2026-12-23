//! Folders held open. A path is walked once, name by name; from then on names are looked up in the folder
//! itself, so nobody can move the ground under a job.

use obsidra_core::mark;
use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

pub fn other(text: &str) -> io::Error {
    io::Error::other(text.to_owned())
}

fn c(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| ErrorKind::InvalidInput.into())
}

fn check(result: i64) -> io::Result<i64> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

pub fn is(e: &io::Error, code: i32) -> bool {
    e.raw_os_error() == Some(code)
}

#[derive(Clone, Copy)]
pub struct Stat(pub libc::stat);

impl Stat {
    fn kind(&self) -> u32 {
        self.0.st_mode & libc::S_IFMT
    }
    pub fn is_dir(&self) -> bool {
        self.kind() == libc::S_IFDIR
    }
    pub fn is_link(&self) -> bool {
        self.kind() == libc::S_IFLNK
    }
    pub fn is_file(&self) -> bool {
        self.kind() == libc::S_IFREG
    }
    pub fn mode(&self) -> u32 {
        self.0.st_mode & 0o7777
    }
    pub fn id(&self) -> (u64, u64) {
        (self.0.st_dev, self.0.st_ino)
    }
    /// Only root can add, remove or replace anything in this folder.
    pub fn is_roots(&self) -> bool {
        self.0.st_uid == 0 && self.0.st_mode & 0o022 == 0
    }
}

/// An open file or folder that is only good for looking at and for reaching what is in it.
pub struct Held(OwnedFd);

impl Held {
    pub fn stat(&self) -> io::Result<Stat> {
        self.stat_at(OsStr::new(""))
    }

    /// What `name` is, without following it. An empty name is the thing itself.
    pub fn stat_at(&self, name: &OsStr) -> io::Result<Stat> {
        let name = c(name)?;
        // SAFETY: a zeroed stat is valid, and the name is NUL-terminated.
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            check(libc::fstatat(self.0.as_raw_fd(), name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW | libc::AT_EMPTY_PATH | libc::AT_NO_AUTOMOUNT) as i64)?;
            Ok(Stat(st))
        }
    }

    pub fn find(&self, name: &OsStr) -> io::Result<Option<Stat>> {
        match self.stat_at(name) {
            Ok(st) => Ok(Some(st)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `name` must be one name. Links are refused, whatever the flags.
    fn open(&self, name: &OsStr, flags: i32, mode: u32) -> io::Result<OwnedFd> {
        if name.as_bytes().contains(&b'/') || name == ".." {
            return Err(ErrorKind::InvalidInput.into());
        }
        let name = c(name)?;
        // SAFETY: the name is NUL-terminated, and a descriptor the kernel hands out is ours alone.
        unsafe {
            let fd = check(libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC, mode) as i64)?;
            Ok(OwnedFd::from_raw_fd(fd as i32))
        }
    }

    pub fn hold(&self, name: &OsStr) -> io::Result<Held> {
        self.open(name, libc::O_PATH, 0).map(Held)
    }

    pub fn enter(&self, name: &OsStr) -> io::Result<Held> {
        self.open(name, libc::O_PATH | libc::O_DIRECTORY, 0).map(Held)
    }

    /// A plain file for reading; anything else is refused, and a pipe does not make us wait.
    pub fn read(&self, name: &OsStr) -> io::Result<File> {
        let file = File::from(self.open(name, libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY, 0)?);
        if file.metadata()?.is_file() { Ok(file) } else { Err(other(mark!("This is not a plain file."))) }
    }

    pub fn create(&self, name: &OsStr) -> io::Result<File> {
        self.open(name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600).map(File::from)
    }

    /// The same thing through /proc, for calls that only know paths. It leads to what is open here and
    /// nowhere else.
    pub fn path(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.0.as_raw_fd()).into()
    }

    pub fn names(&self) -> io::Result<Vec<OsString>> {
        std::fs::read_dir(self.path())?.map(|e| e.map(|e| e.file_name())).collect()
    }

    pub fn read_link(&self, name: &OsStr) -> io::Result<OsString> {
        let name = c(name)?;
        let mut buffer = vec![0u8; libc::PATH_MAX as usize];
        // SAFETY: the buffer is as long as stated.
        let n = check(unsafe { libc::readlinkat(self.0.as_raw_fd(), name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) } as i64)?;
        buffer.truncate(n as usize);
        Ok(OsString::from_vec(buffer))
    }

    pub fn make_link(&self, name: &OsStr, target: &OsStr) -> io::Result<()> {
        let (name, target) = (c(name)?, c(target)?);
        // SAFETY: both are NUL-terminated.
        check(unsafe { libc::symlinkat(target.as_ptr(), self.0.as_raw_fd(), name.as_ptr()) } as i64).map(drop)
    }

    /// A new folder that nobody but us can enter, already open.
    pub fn make_dir(&self, name: &OsStr) -> io::Result<Held> {
        let text = c(name)?;
        // SAFETY: NUL-terminated.
        check(unsafe { libc::mkdirat(self.0.as_raw_fd(), text.as_ptr(), 0o700) } as i64)?;
        let made = self.enter(name)?;
        // SAFETY: always succeeds.
        let me = unsafe { libc::geteuid() };
        // In someone's folder it can be exchanged between the two calls. One of theirs is not ours to fill.
        let st = made.stat()?;
        if st.0.st_uid != me || st.mode() & 0o777 != 0o700 || !made.names()?.is_empty() {
            return Err(other(mark!("Someone else is changing this folder at the same time.")));
        }
        Ok(made)
    }

    pub fn remove(&self, name: &OsStr, dir: bool) -> io::Result<()> {
        let name = c(name)?;
        // SAFETY: NUL-terminated.
        check(unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), if dir { libc::AT_REMOVEDIR } else { 0 }) } as i64).map(drop)
    }

    /// `flags`: RENAME_NOREPLACE, RENAME_EXCHANGE or 0.
    pub fn rename(&self, name: &OsStr, to: &Held, new: &OsStr, flags: u32) -> io::Result<()> {
        let (name, new) = (c(name)?, c(new)?);
        // SAFETY: both are NUL-terminated.
        let done = check(unsafe { libc::syscall(libc::SYS_renameat2, self.0.as_raw_fd(), name.as_ptr(), to.0.as_raw_fd(), new.as_ptr(), flags) });
        match done {
            // FAT and some network drives know no flags.
            Err(e) if flags == libc::RENAME_NOREPLACE && [libc::EINVAL, libc::ENOSYS, libc::EOPNOTSUPP].iter().any(|c| is(&e, *c)) => {
                if to.find(OsStr::from_bytes(new.as_bytes()))?.is_some() {
                    return Err(io::Error::from_raw_os_error(libc::EEXIST));
                }
                self.rename(OsStr::from_bytes(name.as_bytes()), to, OsStr::from_bytes(new.as_bytes()), 0)
            }
            done => done.map(drop),
        }
    }

    /// Owner and mode of the thing itself. The owner goes first: that change drops special bits.
    pub fn give(&self, uid: u32, gid: u32, mode: Option<u32>) -> io::Result<()> {
        // SAFETY: an empty, NUL-terminated name means the descriptor itself.
        check(unsafe { libc::fchownat(self.0.as_raw_fd(), c"".as_ptr(), uid, gid, libc::AT_EMPTY_PATH | libc::AT_SYMLINK_NOFOLLOW) } as i64)?;
        match mode {
            Some(mode) => std::fs::set_permissions(self.path(), std::os::unix::fs::PermissionsExt::from_mode(mode)),
            None => Ok(()),
        }
    }

    pub fn set_times(&self, name: &OsStr, st: &Stat) -> io::Result<()> {
        let name = c(name)?;
        let times = [libc::timespec { tv_sec: st.0.st_atime, tv_nsec: st.0.st_atime_nsec }, libc::timespec { tv_sec: st.0.st_mtime, tv_nsec: st.0.st_mtime_nsec }];
        // SAFETY: `times` holds the two entries the call reads.
        check(unsafe { libc::utimensat(self.0.as_raw_fd(), name.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) } as i64).map(drop)
    }

    pub fn mount(&self) -> Option<u64> {
        // SAFETY: a zeroed statx is valid; the empty name means the descriptor itself.
        unsafe {
            let mut out: libc::statx = std::mem::zeroed();
            let ok = libc::statx(self.0.as_raw_fd(), c"".as_ptr(), libc::AT_EMPTY_PATH | libc::AT_NO_AUTOMOUNT, libc::STATX_MNT_ID, &mut out) == 0;
            (ok && out.stx_mask & libc::STATX_MNT_ID != 0).then_some(out.stx_mnt_id)
        }
    }

    /// A window into the kernel rather than a place for files.
    pub fn is_kernels(&self) -> bool {
        const KINDS: [u64; 9] = [0x9fa0, 0x6265_6572, 0x27e0eb, 0x6367_7270, 0x6462_6720, 0x7472_6163, 0x7363_6673, 0xde5e_81e4, 0xcafe_4a11];
        // SAFETY: a zeroed statfs is valid.
        unsafe {
            let mut out: libc::statfs = std::mem::zeroed();
            libc::fstatfs(self.0.as_raw_fd(), &mut out) == 0 && KINDS.contains(&(out.f_type as u64 & 0xFFFF_FFFF))
        }
    }

    /// Makes what was renamed or created in this folder survive a power cut.
    pub fn sync(&self) {
        let _ = File::open(self.path()).and_then(|d| d.sync_all());
    }
}

/// A name in an open folder. `path` is where that is, for messages and for undo.
pub struct Place {
    pub dir: Held,
    pub name: OsString,
    pub path: PathBuf,
}

/// Walks to the folder that holds `path`. With `follow` a link at the end is followed as well, under the
/// same condition as the ones before it.
pub fn locate(path: &Path, follow: bool) -> io::Result<Place> {
    let name = path.file_name().ok_or_else(|| other(mark!("The root folder itself can not be changed.")))?.to_owned();
    let (mut dirs, mut at) = walk(path.parent().unwrap_or(path))?;
    let dir = dirs.pop().expect("the root is always there");
    if follow && dir.stat_at(&name)?.is_link() {
        may_follow(&dir, &at)?;
        let target = dir.read_link(&name)?;
        // Whatever the link says is a new path, walked with the same care.
        let next = normal(&at.join(&target))?;
        return locate(&next, false).and_then(|p| if p.dir.stat_at(&p.name)?.is_link() { Err(other(mark!("This link leads to another link. Open the file it means."))) } else { Ok(p) });
    }
    at.push(&name);
    Ok(Place { dir, name, path: at })
}

/// Opens a folder.
pub fn open_dir(path: &Path) -> io::Result<(Held, PathBuf)> {
    let (mut dirs, at) = walk(path)?;
    Ok((dirs.pop().expect("the root is always there"), at))
}

fn may_follow(dir: &Held, at: &Path) -> io::Result<()> {
    if dir.stat()?.is_roots() {
        return Ok(());
    }
    Err(other(&format!("There is a link in {}, a folder that others can change. Links there are not followed as administrator: open the real folder.", at.display())))
}

/// Without "..", which only a link in a folder of root may hold.
fn normal(path: &Path) -> io::Result<PathBuf> {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            // The parent of a linked folder is not the folder before it, so this must not be guessed.
            Component::ParentDir if walk(&out)?.1 == out => _ = out.pop(),
            Component::ParentDir => return Err(other(mark!("This link is too winding to follow as administrator. Open the real folder."))),
            _ => {}
        }
    }
    Ok(out)
}

fn walk(path: &Path) -> io::Result<(Vec<Held>, PathBuf)> {
    if !path.is_absolute() || path.components().any(|c| !matches!(c, Component::RootDir | Component::Normal(_))) {
        return Err(other(mark!("This is not a full path.")));
    }
    // SAFETY: a constant name, and the descriptor is ours alone.
    let root = unsafe { OwnedFd::from_raw_fd(check(libc::open(c"/".as_ptr(), libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC) as i64)? as i32) };
    let (mut dirs, mut at) = (vec![Held(root)], PathBuf::from("/"));
    let mut todo: Vec<OsString> = path.components().rev().filter_map(|c| if let Component::Normal(n) = c { Some(n.to_owned()) } else { None }).collect();
    let mut links = 0;
    while let Some(name) = todo.pop() {
        let here = dirs.last().expect("the root stays");
        if name == ".." {
            if dirs.len() > 1 {
                dirs.pop();
                at.pop();
            }
            continue;
        }
        if here.stat_at(&name)?.is_link() {
            may_follow(here, &at)?;
            links += 1;
            if links > 40 {
                return Err(io::Error::from_raw_os_error(libc::ELOOP));
            }
            let target = PathBuf::from(here.read_link(&name)?);
            if target.is_absolute() {
                dirs.truncate(1);
                at = "/".into();
            }
            todo.extend(target.components().rev().filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_owned()),
                Component::ParentDir => Some("..".into()),
                _ => None,
            }));
            continue;
        }
        // If it became a link just now, this fails.
        let next = here.enter(&name)?;
        dirs.push(next);
        at.push(&name);
    }
    Ok((dirs, at))
}
