//! Unpacking. Everything is written into a hidden folder of our own first. Links come last, after
//! every file is in place, so an archive can't make a link and then write through it.

use super::*;
use std::collections::HashSet;
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

pub struct Extracted {
    /// What appeared in the destination.
    pub items: Vec<PathBuf>,
    /// Members left out: unsafe paths, links out of the archive, devices, names used twice.
    pub skipped: Vec<String>,
}

/// Leaves this much of the disk free.
const KEEP_FREE: u64 = 64 << 20;

enum Link {
    Symbolic(PathBuf),
    Hard(PathBuf),
}

struct Job<'a> {
    root: PathBuf,
    /// None: everything.
    members: Option<HashSet<&'a Path>>,
    meter: Meter<'a>,
    written: AtomicU64,
    links: Mutex<Vec<(PathBuf, Link)>>,
    folders: Mutex<Vec<(PathBuf, SystemTime)>>,
    skipped: Mutex<Vec<String>>,
}

impl Job<'_> {
    /// Where a member goes below `root`: None when it is not wanted, or not safe.
    fn target(&self, name: &[u8]) -> Option<PathBuf> {
        let Some(path) = clean(name) else {
            // "./" is the folder the archive was made from, not a member.
            if !Path::new(OsStr::from_bytes(name)).components().all(|c| c == Component::CurDir) {
                self.skip(name);
            }
            return None;
        };
        let Some(members) = &self.members else { return Some(path) };
        let picked = path.ancestors().find(|p| members.contains(p))?;
        path.strip_prefix(picked.parent()?).ok().map(Path::to_owned)
    }

    fn skip(&self, name: &[u8]) {
        self.skipped.lock().unwrap().push(String::from_utf8_lossy(name).into_owned());
    }

    fn folder(&self, path: &Path, mode: Option<u32>, modified: Option<SystemTime>) -> io::Result<()> {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().expect("below root"))?;
        match DirBuilder::new().mode(mode.unwrap_or(0o777) | 0o700).create(&path) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        if let Some(t) = modified {
            self.folders.lock().unwrap().push((path, t));
        }
        Ok(())
    }

    /// A new file, or None when something already has that name.
    fn file(&self, path: &Path, mode: Option<u32>) -> io::Result<Option<File>> {
        let full = self.root.join(path);
        let make = || OpenOptions::new().write(true).create_new(true).mode(mode.unwrap_or(0o666) & 0o777 | 0o600).open(&full);
        let made = match make() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir_all(full.parent().expect("below root"))?;
                make()
            }
            other => other,
        };
        match made {
            Err(e) if matches!(e.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory) => {
                self.skip(path.as_os_str().as_bytes());
                Ok(None)
            }
            made => made.map(Some),
        }
    }

    /// Before each write: stops a bomb while there is still room on the disk.
    fn room(&self, bytes: u64) -> io::Result<()> {
        const STEP: u64 = 16 << 20;
        let before = self.written.fetch_add(bytes, Relaxed);
        if before / STEP != (before + bytes) / STEP && free_space(&self.root)? < KEEP_FREE + bytes {
            return Err(io::Error::other(NO_ROOM));
        }
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        // Hard links first: at this point nothing below root is a symbolic link.
        let (hard, soft): (Vec<_>, Vec<_>) = std::mem::take(&mut *self.links.lock().unwrap()).into_iter().partition(|(_, l)| matches!(l, Link::Hard(_)));
        let mut made = vec![];
        for (path, link) in hard.into_iter().chain(soft) {
            let full = self.root.join(&path);
            let _ = std::fs::create_dir_all(full.parent().expect("below root"));
            let done = match &link {
                Link::Hard(to) => std::fs::hard_link(self.root.join(to), &full).is_ok(),
                Link::Symbolic(to) => stays_inside(&path, to) && std::os::unix::fs::symlink(to, &full).is_ok(),
            };
            if !done {
                self.skip(path.as_os_str().as_bytes());
            } else if let Link::Symbolic(to) = link {
                made.push((path, full, to));
            }
        }
        // A chain of links can still leave together what each alone does not.
        let root = self.root.canonicalize()?;
        for (path, full, to) in made {
            // A target that does not exist yet still has a folder it would be in.
            let folder = full.parent().expect("below root").join(to);
            let leaves = |p: Option<&Path>| p.and_then(|p| p.canonicalize().ok()).is_some_and(|real| !real.starts_with(&root));
            if leaves(Some(&full)) || leaves(folder.parent()) {
                std::fs::remove_file(&full)?;
                self.skip(path.as_os_str().as_bytes());
            }
        }
        // Deepest first, so setting one time does not touch another.
        let mut folders = std::mem::take(&mut *self.folders.lock().unwrap());
        folders.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        for (path, time) in folders {
            let _ = File::open(path).and_then(|f| f.set_modified(time));
        }
        Ok(())
    }
}

const NO_ROOM: &str = "There is not enough free space here for what is in this archive";

/// Whether a link at `path` pointing to `to` stays in the archive, going by the text alone.
fn stays_inside(path: &Path, to: &Path) -> bool {
    let mut depth = path.components().count() as i64 - 1;
    to.components().all(|c| {
        depth += match c {
            Component::Normal(_) => 1,
            Component::CurDir => 0,
            Component::ParentDir => -1,
            _ => return false,
        };
        depth >= 0
    })
}

pub(super) fn free_space(dir: &Path) -> io::Result<u64> {
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    let mut out = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` ends in NUL and `out` is a writable statvfs.
    if unsafe { libc::statvfs(path.as_ptr(), out.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: filled in by the successful call.
    let s = unsafe { out.assume_init() };
    #[allow(clippy::unnecessary_cast)] // Narrower on 32-bit systems.
    Ok(s.f_bavail as u64 * s.f_frsize as u64)
}

/// One worker's current member of a zip, 7z or rar.
struct Writer<'j, 'a> {
    job: &'j Job<'a>,
    rar: bool,
    out: Out,
}

enum Out {
    Nothing,
    File(File, PathBuf),
    /// Links in zip and 7z keep their target as content.
    Link(Vec<u8>, PathBuf),
}

impl rarchive::Sink for Writer<'_, '_> {
    fn begin(&mut self, e: &rarchive::Entry) -> io::Result<bool> {
        self.out = Out::Nothing;
        let Some(path) = self.job.target(e.name.as_bytes()) else { return Ok(false) };
        let mode = unix_mode(e, self.rar);
        if e.is_dir {
            self.job.folder(&path, mode, modified(e))?;
        } else if e.is_link && self.rar && e.size == 0 {
            // shortcut: rar 5 keeps link targets in a record rarchive does not pass on.
            self.job.skip(e.name.as_bytes());
        } else if e.is_link {
            self.out = Out::Link(vec![], path);
        } else if let Some(file) = self.job.file(&path, mode)? {
            self.out = Out::File(file, path);
        }
        Ok(!matches!(self.out, Out::Nothing))
    }

    fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.out {
            Out::File(file, path) => {
                self.job.room(bytes.len() as u64)?;
                file.write_all(bytes)?;
                self.job.meter.add(bytes.len() as u64, || shown(path))
            }
            Out::Link(to, _) if to.len() + bytes.len() <= 4096 => {
                to.extend_from_slice(bytes);
                Ok(())
            }
            _ => self.job.meter.add(0, String::new),
        }
    }

    fn end(&mut self, e: &rarchive::Entry) -> io::Result<()> {
        match std::mem::replace(&mut self.out, Out::Nothing) {
            Out::File(file, _) => {
                if let Some(t) = modified(e) {
                    let _ = file.set_modified(t);
                }
            }
            Out::Link(to, path) => self.job.links.lock().unwrap().push((path, Link::Symbolic(OsString::from_vec(to).into()))),
            Out::Nothing => {}
        }
        Ok(())
    }
}

fn shown(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn copy(job: &Job, from: &mut dyn Read, to: &mut File, path: &Path, count: bool) -> Result<()> {
    let mut buf = vec![0; 256 << 10];
    loop {
        let n = from.read(&mut buf).map_err(damaged)?;
        if n == 0 {
            return Ok(());
        }
        job.room(n as u64)?;
        to.write_all(&buf[..n])?;
        job.meter.add(if count { n as u64 } else { 0 }, || shown(path))?;
    }
}

fn unpack_into(file: &Path, job: &mut Job) -> Result<()> {
    let family = family(file)?;
    if family != Family::Packed {
        // How much comes out is unknown until it does, so progress follows the packed file.
        job.meter.total = if matches!(family, Family::Tar(Packing::Bsdtar)) { 0 } else { std::fs::metadata(file)?.len() };
    }
    let at = job.meter.done.clone();
    match family {
        Family::Packed => {
            let archive = open_packed(file)?;
            let wanted = |e: &&rarchive::Entry| clean(e.name.as_bytes()).is_some_and(|p| job.members.as_ref().is_none_or(|m| p.ancestors().any(|a| m.contains(a))));
            let mut locked = false;
            let total = archive.entries().iter().filter(wanted).fold(0u64, |sum, e| {
                locked |= e.encrypted;
                sum.saturating_add(e.size)
            });
            if total.saturating_add(KEEP_FREE) > free_space(&job.root)? {
                bail!(NO_ROOM);
            }
            if locked {
                archive.verify_password().map_err(explain)?;
            }
            job.meter.total = total;
            let (job, rar) = (&*job, is_rar(file));
            archive.extract_parallel(rarchive::threads(), || Writer { job, rar, out: Out::Nothing }).map_err(explain)?;
        }
        Family::Tar(packing) => each_tar_member(file, packing, &at, job.meter.cancel, |e| {
            let name = e.path_bytes().into_owned();
            let Some(path) = job.target(&name) else { return Ok(()) };
            let kind = e.header().entry_type();
            let mode = e.header().mode().ok();
            let modified = e.header().mtime().ok().map(|s| UNIX_EPOCH + std::time::Duration::from_secs(s.min(i32::MAX as u64 * 4)));
            if kind.is_dir() {
                job.folder(&path, mode.map(|m| m & 0o777), modified)?;
            } else if kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse() {
                // Added to a tar twice: the later one counts.
                let full = job.root.join(&path);
                if full.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    std::fs::remove_file(&full)?;
                }
                if let Some(mut out) = job.file(&path, mode)? {
                    copy(job, e, &mut out, &path, false)?;
                    if let Some(t) = modified {
                        let _ = out.set_modified(t);
                    }
                }
            } else if let Some(to) = e.link_name_bytes().filter(|_| kind.is_symlink() || kind.is_hard_link()) {
                let link = if kind.is_symlink() {
                    Some(Link::Symbolic(OsString::from_vec(to.into_owned()).into()))
                } else {
                    // shortcut: a hard link picked without the file it names is skipped; needs a second pass.
                    job.target(&to).map(Link::Hard)
                };
                match link {
                    Some(link) => job.links.lock().unwrap().push((path, link)),
                    None => job.skip(&name),
                }
            } else {
                job.skip(&name);
            }
            Ok(())
        })?,
        Family::Single(packing) => {
            let name = stem(file);
            if let Some(path) = job.target(name.as_bytes())
                && let Some(mut out) = job.file(&path, None)?
            {
                copy(job, &mut *unpack(file, packing, &at)?, &mut out, &path, false)?;
                if let Ok(t) = std::fs::metadata(file)?.modified() {
                    let _ = out.set_modified(t);
                }
            }
        }
    }
    job.finish()
}

fn run(file: &Path, members: Option<&[PathBuf]>, scratch: &Scratch, cancel: &Cancel, tell: OnProgress) -> Result<(PathBuf, Vec<String>)> {
    let root = scratch.0.join("out");
    std::fs::create_dir(&root)?;
    let mut job = Job {
        root,
        members: members.map(|m| m.iter().map(PathBuf::as_path).collect()),
        meter: Meter::new(0, cancel, tell),
        written: AtomicU64::new(0),
        links: Mutex::default(),
        folders: Mutex::default(),
        skipped: Mutex::default(),
    };
    unpack_into(file, &mut job)?;
    if cancel.is_cancelled() {
        bail!(Stopped);
    }
    Ok((job.root, job.skipped.into_inner().unwrap()))
}

/// Unpacks into `dest`. With `members` (paths inside the archive) each of them lands in `dest` under its
/// own name. Without, a single top-level item goes straight in and several get a folder named after the
/// archive. Names already taken become "name (2)". A failure or a cancel leaves nothing behind.
pub fn extract(file: &Path, members: Option<&[PathBuf]>, dest: &Path, cancel: &Cancel, tell: OnProgress) -> Result<Extracted> {
    let scratch = Scratch::new(dest)?;
    let (root, skipped) = run(file, members, &scratch, cancel, tell)?;
    let top = std::fs::read_dir(&root)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
    if top.is_empty() && !skipped.is_empty() {
        bail!("Nothing in this archive is safe to extract");
    }
    let items = if members.is_none() && top.len() != 1 {
        vec![place(&root, dest, &stem(file))?]
    } else {
        top.iter().map(|name| place(&root.join(name), dest, name)).collect::<Result<_>>()?
    };
    Ok(Extracted { items, skipped })
}

/// Unpacks one file to a private temporary folder, read-only, so it can be opened. Copies older
/// than a day are cleared on the way.
pub fn open_member(file: &Path, inner: &Path, cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = cache.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache"))).unwrap_or_else(std::env::temp_dir);
    let dir = cache.join("obsidra/opened");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o700))?;
    let day = std::time::Duration::from_secs(86400);
    for old in std::fs::read_dir(&dir)?.flatten() {
        if old.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > day)) {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    let scratch = Scratch::new(&dir)?;
    let (root, _) = run(file, Some(&[inner.into()]), &scratch, cancel, tell)?;
    let name = inner.file_name().context("Pick a file")?;
    if !root.join(name).symlink_metadata().is_ok_and(|m| m.is_file()) {
        bail!("{} can't be opened from inside the archive. Extract it first.", name.to_string_lossy());
    }
    let out = place(&root, &dir, OsStr::new("file"))?.join(name);
    std::fs::set_permissions(&out, PermissionsExt::from_mode(0o400))?;
    Ok(out)
}
