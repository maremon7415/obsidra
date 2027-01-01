//! Unpacking. Everything is written into a hidden folder of our own first. Links come last, after
//! every file is in place, so an archive can't make a link and then write through it.

use crate::ops::{self, Choice, Conflict, Control, Request, Step};
use crate::{lang::tr, mark, t};
use super::*;
use std::collections::HashSet;
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

#[derive(Default)]
pub struct Extracted {
    /// What appeared in the destination.
    pub items: Vec<PathBuf>,
    /// Members left out: unsafe paths, links out of the archive, devices, names used twice.
    pub skipped: Vec<String>,
    /// How many files the person chose not to take because their name was taken.
    pub declined: usize,
    /// Out of a damaged archive: files that are incomplete, not as they were packed, or missing.
    pub damaged: Vec<String>,
    /// What undoes it.
    pub steps: Vec<Step>,
}

/// How to extract. The default never asks: a name that is taken becomes "name (2)".
#[derive(Clone, Copy, Default)]
pub struct How<'a> {
    /// Into a new folder named after the archive, whatever is in it.
    pub own_folder: bool,
    /// Keeps what can be read of a damaged archive.
    pub broken: bool,
    /// What to do about names that are taken.
    pub ask: Option<&'a dyn Fn(&Conflict) -> Choice>,
}

/// Leaves this much of the disk free.
pub(super) const KEEP_FREE: u64 = 64 << 20;

enum Link {
    Symbolic(PathBuf),
    Hard(PathBuf),
}

pub(super) struct Job<'a> {
    pub(super) root: PathBuf,
    /// None: everything.
    members: Option<HashSet<&'a Path>>,
    pub(super) meter: Meter<'a>,
    written: AtomicU64,
    links: Mutex<Vec<(PathBuf, Link)>>,
    folders: Mutex<Vec<(PathBuf, SystemTime)>>,
    skipped: Mutex<Vec<String>>,
    /// Goes on after damage.
    broken: bool,
    damaged: Mutex<Vec<String>>,
}

impl Job<'_> {
    /// Where a member goes below `root`: None when it is not wanted, or not safe.
    pub(super) fn target(&self, name: &[u8]) -> Option<PathBuf> {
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

    pub(super) fn folder(&self, path: &Path, mode: Option<u32>, modified: Option<SystemTime>) -> io::Result<()> {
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
    pub(super) fn file(&self, path: &Path, mode: Option<u32>) -> io::Result<Option<File>> {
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
            return Err(io::Error::other(tr(NO_ROOM)));
        }
        Ok(())
    }

    pub(super) fn is_damaged(&self, path: &Path) {
        self.damaged.lock().unwrap().push(path.to_string_lossy().into_owned());
    }

    /// Damage is the end of a tar, but what came before it is good.
    fn or_broken(&self, done: Result<()>) -> Result<()> {
        match done {
            Err(e) if self.broken && e.is::<Damaged>() && !self.meter.cancel.is_cancelled() => {
                let mut damaged = self.damaged.lock().unwrap();
                if damaged.is_empty() {
                    damaged.push(t!("Everything behind the damage").into());
                }
                Ok(())
            }
            done => done,
        }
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
            let folder = full.parent().expect("below root").join(&to);
            let leaves = |p: Option<&Path>| p.and_then(|p| p.canonicalize().ok()).is_some_and(|real| !real.starts_with(&root));
            if leaves(Some(&full)) || leaves(folder.parent()) || climbs_out(&root, &full, &to) {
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

const NO_ROOM: &str = mark!("There is not enough free space here for what is in this archive");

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

/// Whether the way from the link `full` to its target `to` leaves `root` at any step. A target that is missing here can
/// exist where the files go in the end, and behind a link ".." is not the folder that the text names.
fn climbs_out(root: &Path, full: &Path, to: &Path) -> bool {
    let mut at = full.parent().expect("below root").to_path_buf();
    for part in to.components() {
        if part != Component::ParentDir {
            at.push(part);
        } else if let Ok(real) = at.canonicalize() {
            let Some(up) = real.parent().filter(|up| up.starts_with(root)) else { return true };
            at = up.to_path_buf();
        } else if at.ancestors().take_while(|a| *a != root).any(Path::is_symlink) {
            return true;
        } else {
            at.pop();
        }
    }
    false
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
    names: &'j names::Names,
    /// Members begun, and whether they came to their end, by address. Only when looking for what is still good.
    seen: Option<&'j Mutex<HashMap<usize, bool>>>,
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
        if self.seen.is_some_and(|s| s.lock().unwrap().contains_key(&std::ptr::from_ref(e).addr())) {
            return Ok(false);
        }
        if let Some(seen) = self.seen {
            seen.lock().unwrap().insert(std::ptr::from_ref(e).addr(), true);
        }
        let Some(path) = self.job.target(self.names.of(e).as_bytes()) else { return Ok(false) };
        let mode = unix_mode(e, self.rar);
        if e.is_dir {
            self.job.folder(&path, mode, modified(e))?;
        } else if e.is_link && self.rar && e.size == 0 {
            // shortcut: rar 5 keeps link targets in a record rarchive does not pass on.
            self.job.skip(self.names.of(e).as_bytes());
        } else if e.is_link {
            self.out = Out::Link(vec![], path);
        } else if let Some(file) = self.job.file(&path, mode)? {
            self.out = Out::File(file, path);
        }
        let wanted = !matches!(self.out, Out::Nothing);
        if wanted && let Some(seen) = self.seen {
            seen.lock().unwrap().insert(std::ptr::from_ref(e).addr(), false);
        }
        Ok(wanted)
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
        if let Some(seen) = self.seen {
            seen.lock().unwrap().insert(std::ptr::from_ref(e).addr(), true);
        }
        Ok(())
    }
}

fn shown(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub(super) fn copy(job: &Job, from: &mut dyn Read, to: &mut File, path: &Path, size: Option<u64>) -> Result<()> {
    let (mut buf, mut done) = (vec![0; 256 << 10], 0);
    loop {
        let n = from.read(&mut buf).map_err(damaged)?;
        if n == 0 {
            return whole(done, size);
        }
        done += n as u64;
        job.room(n as u64)?;
        to.write_all(&buf[..n])?;
        job.meter.add(0, || shown(path))?;
    }
}

/// A tar that was cut off just ends early.
pub(super) fn whole(done: u64, size: Option<u64>) -> Result<()> {
    if size.is_some_and(|size| size != done) { Err(damaged(io::ErrorKind::UnexpectedEof.into())) } else { Ok(()) }
}

fn unpack_into(file: &Path, job: &mut Job) -> Result<()> {
    let family = family(file)?;
    if family != Family::Packed {
        // How much comes out is unknown until it does, so progress follows the packed file.
        job.meter.total = if matches!(family, Family::Tar(Packing::Bsdtar) | Family::Outside) { 0 } else { std::fs::metadata(file)?.len() };
    }
    let at = job.meter.done.clone();
    match family {
        Family::Packed => {
            let archive = match open_packed(file) {
                // A download that stopped early has no list, which comes last in a zip.
                Err(e) if job.broken && !e.is::<Locked>() && salvage::is_zip(file) => {
                    job.meter.total = std::fs::metadata(file)?.len();
                    return salvage::zip(file, job).and_then(|()| job.finish());
                }
                archive => archive?,
            };
            let wanted = |e: &&rarchive::Entry| clean(archive.names.of(e).as_bytes()).is_some_and(|p| job.members.as_ref().is_none_or(|m| p.ancestors().any(|a| m.contains(a))));
            let mut locked = false;
            let total = archive.entries().iter().filter(wanted).fold(0u64, |sum, e| {
                locked |= e.encrypted;
                sum.saturating_add(e.size)
            });
            if total.saturating_add(KEEP_FREE) > free_space(&job.root)? {
                bail!(tr(NO_ROOM));
            }
            if locked {
                archive.verify_password().map_err(explain)?;
            }
            job.meter.total = total;
            let (job, rar) = (&*job, is_rar(file));
            let seen = Mutex::default();
            let unpack = |seen| archive.extract_parallel(rarchive::threads(), || Writer { job, names: &archive.names, seen, rar, out: Out::Nothing }).map_err(explain_open);
            if job.broken {
                salvage::rounds(file, &archive, job, &seen, &|| unpack(Some(&seen)))?;
            } else {
                unpack(None)?;
            }
        }
        Family::Tar(packing) => job.or_broken(each_tar_member(file, packing, &at, job.meter.cancel, true, |e| {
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
                    let size = e.size();
                    copy(job, e, &mut out, &path, Some(size)).inspect_err(|_| job.is_damaged(&path))?;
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
        }))?,
        Family::Outside => {
            let wanted: Option<Vec<&Path>> = job.members.as_ref().map(|m| m.iter().copied().collect());
            let mut total = 0u64;
            outside::list(file, &mut |m| {
                if wanted.as_ref().is_none_or(|w| w.iter().any(|w| m.path.starts_with(w))) {
                    total = total.saturating_add(m.size);
                }
                Ok(())
            })?;
            if total.saturating_add(KEEP_FREE) > free_space(&job.root)? {
                bail!(tr(NO_ROOM));
            }
            job.meter.total = total;
            // Members land under their own names, so they are moved up out of their folders.
            let into = if wanted.is_some() { job.root.with_extension("all") } else { job.root.clone() };
            let _ = std::fs::create_dir(&into);
            let (links, left_out) = outside::unpack_to(file, wanted.as_deref(), &into, &job.meter, total)?;
            let up = |path: &Path| match &wanted {
                None => Some(path.to_path_buf()),
                Some(w) => w.iter().find_map(|w| path.starts_with(w).then(|| path.strip_prefix(w.parent()?).ok()).flatten()).map(Path::to_path_buf),
            };
            for one in wanted.iter().flatten() {
                let from = into.join(one);
                if from.symlink_metadata().is_ok() {
                    std::fs::rename(from, job.root.join(one.file_name().context(t!("Pick a file"))?))?;
                }
            }
            job.links.lock().unwrap().extend(links.into_iter().filter_map(|(path, to)| Some((up(&path)?, Link::Symbolic(to)))));
            job.skipped.lock().unwrap().extend(left_out);
        }
        Family::Single(packing) => {
            let name = stem(file);
            if let Some(path) = job.target(name.as_bytes())
                && let Some(mut out) = job.file(&path, None)?
            {
                let done = copy(job, &mut *unpack(file, packing, &at)?, &mut out, &path, None);
                job.or_broken(done.inspect_err(|_| job.is_damaged(&path)))?;
                if let Ok(t) = std::fs::metadata(file)?.modified() {
                    let _ = out.set_modified(t);
                }
            }
        }
    }
    job.finish()
}

/// Unpacks below `scratch`. What it returns has no items yet.
fn run(file: &Path, members: Option<&[PathBuf]>, scratch: &Scratch, broken: bool, cancel: &Cancel, tell: OnProgress) -> Result<(PathBuf, Extracted)> {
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
        broken,
        damaged: Mutex::default(),
    };
    cores::aside(|| unpack_into(file, &mut job))?;
    if cancel.is_cancelled() {
        bail!(Stopped);
    }
    Ok((job.root, Extracted { skipped: job.skipped.into_inner().unwrap(), damaged: job.damaged.into_inner().unwrap(), ..Default::default() }))
}

/// Unpacks into `dest`. With `members` (paths inside the archive) each of them lands in `dest` under its
/// own name. Without, a single top-level item goes straight in and several get a folder named after the
/// archive. Names already taken become "name (2)". A failure or a cancel leaves nothing behind.
pub fn extract(file: &Path, members: Option<&[PathBuf]>, dest: &Path, cancel: &Cancel, tell: OnProgress) -> Result<Extracted> {
    extract_how(file, members, dest, How::default(), cancel, tell)
}

pub fn extract_how(file: &Path, members: Option<&[PathBuf]>, dest: &Path, how: How, cancel: &Cancel, tell: OnProgress) -> Result<Extracted> {
    let scratch = Scratch::new(dest)?;
    let (root, mut out) = run(file, members, &scratch, how.broken, cancel, tell)?;
    let top = names(&root)?;
    if top.is_empty() && !out.damaged.is_empty() {
        bail!(t!("Nothing in this archive can still be read"));
    }
    if top.is_empty() && !out.skipped.is_empty() {
        bail!(t!("Nothing in this archive is safe to extract"));
    }
    let new: Vec<(PathBuf, OsString)> = if how.own_folder || (members.is_none() && top.len() != 1) { vec![(root, stem(file))] } else { top.into_iter().map(|name| (root.join(&name), name)).collect() };
    let taken = |(_, name): &(PathBuf, OsString)| dest.join(name).symlink_metadata().is_ok();
    match how.ask {
        Some(ask) if new.iter().any(taken) => {
            // The same work, the same questions and the same undo as for files that are moved here.
            let ready = scratch.0.join("ready");
            std::fs::create_dir(&ready)?;
            let sources = new.iter().map(|(from, name)| { let to = ready.join(name); std::fs::rename(from, &to).map(|()| to) }).collect::<io::Result<Vec<_>>>()?;
            let report = ops::run(&Request::Move { sources, to: dest.into() }, &Control::default(), &|c| ask(&Conflict { packed: true, ..c.clone() }));
            if report.cancelled {
                cancel.cancel();
                bail!(Stopped);
            }
            if let (Some(first), true) = (report.failed.first(), report.made.is_empty()) {
                bail!("{}", first.why);
            }
            out.skipped.extend(report.failed.iter().map(|f| f.path.file_name().unwrap_or_default().to_string_lossy().into_owned()));
            out.declined = report.skipped;
            out.items = report.made;
            out.steps = report.undo.map_or_else(Vec::new, |u| u.steps).into_iter().filter_map(|step| match step {
                Step::Moved { to, .. } => Some(Step::Made(to)),
                step if step.path().starts_with(&scratch.0) => None,
                step => Some(step),
            }).collect();
        }
        _ => {
            out.items = new.iter().map(|(from, name)| place(from, dest, name)).collect::<Result<_>>()?;
            out.steps = out.items.iter().cloned().map(Step::Made).collect();
        }
    }
    Ok(out)
}

fn names(dir: &Path) -> io::Result<Vec<OsString>> {
    std::fs::read_dir(dir)?.map(|e| e.map(|e| e.file_name())).collect()
}

/// Makes an archive of another kind out of this one, beside whatever is there. The password goes
/// along when the new kind can have one. `skipped` is as in `extract`.
pub fn convert(file: &Path, to: &Path, how: &Options, cancel: &Cancel, tell: OnProgress) -> Result<Extracted> {
    if let Some(made) = edit::repack_tar(file, to, how, cancel, tell)? {
        return Ok(Extracted { items: vec![made], ..Default::default() });
    }
    let scratch = Scratch::new(to.parent().context(t!("Pick a folder for the archive"))?)?;
    let (root, out) = run(file, None, &scratch, false, cancel, tell)?;
    let sources: Vec<PathBuf> = names(&root)?.iter().map(|n| root.join(n)).collect();
    let password = how.password.clone().or_else(|| password(file)).filter(|_| how.format.can_encrypt());
    Ok(Extracted { items: vec![create(to, &sources, &Options { password, ..how.clone() }, cancel, tell)?], ..out })
}

/// What was unpacked to be opened: each copy with the archive and the member it came from.
static OPENED: Mutex<Vec<(PathBuf, (PathBuf, PathBuf))>> = Mutex::new(vec![]);

/// The archive and the path inside it that a copy made by `open_member` came from.
pub fn origin(copy: &Path) -> Option<(PathBuf, PathBuf)> {
    OPENED.lock().unwrap().iter().find(|(c, _)| c == copy).map(|(_, from)| from.clone())
}

/// Unpacks members to a new private folder in the cache.
fn to_cache(file: &Path, members: &[PathBuf], cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let dir = cache()?;
    let scratch = Scratch::new(&dir)?;
    let (root, _) = run(file, Some(members), &scratch, false, cancel, tell)?;
    place(&root, &dir, OsStr::new("file"))
}

/// A new private file, for contents on their way into an archive.
pub fn cache_file(name: &str, contents: &[u8]) -> Result<PathBuf> {
    let dir = cache()?;
    let scratch = Scratch::new(&dir)?;
    std::fs::write(scratch.0.join(name), contents)?;
    Ok(place(&scratch.0, &dir, OsStr::new("file"))?.join(name))
}

/// The private folder for all of these. Copies older than a day are cleared on the way, except those
/// this process still knows.
fn cache() -> Result<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = cache.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache"))).unwrap_or_else(std::env::temp_dir);
    let dir = cache.join("obsidra/opened");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o700))?;
    let day = std::time::Duration::from_secs(86400);
    for old in std::fs::read_dir(&dir)?.flatten() {
        let known = OPENED.lock().unwrap().iter().any(|(copy, _)| copy.starts_with(old.path()));
        if !known && old.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > day)) {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    Ok(dir)
}

/// Copies of members, to be copied or dragged on to somewhere else.
pub fn take_out(file: &Path, members: &[PathBuf], cancel: &Cancel, tell: OnProgress) -> Result<Vec<PathBuf>> {
    let dir = to_cache(file, members, cancel, tell)?;
    Ok(names(&dir)?.iter().map(|n| dir.join(n)).collect())
}

/// Unpacks one file to a private temporary folder, so it can be opened. It can be written only where
/// `change` can put it back, and never run. An archive in an archive opens in place this way.
pub fn open_member(file: &Path, inner: &Path, cancel: &Cancel, tell: OnProgress) -> Result<PathBuf> {
    let from = (file.to_path_buf(), inner.to_path_buf());
    let nested = is_archive(&shown(inner));
    if nested
        && let Some((copy, _)) = OPENED.lock().unwrap().iter().find(|(copy, f)| *f == from && copy.exists())
        && copy.metadata()?.modified()? >= std::fs::metadata(file)?.modified()?
    {
        return Ok(copy.clone());
    }
    let dir = to_cache(file, &[inner.into()], cancel, tell)?;
    let name = inner.file_name().context(t!("Pick a file"))?;
    let out = dir.join(name);
    if !out.symlink_metadata().is_ok_and(|m| m.is_file()) {
        let _ = std::fs::remove_dir_all(dir);
        bail!(t!("{name} can't be opened from inside the archive. Extract it first.", name = name.to_string_lossy()));
    }
    std::fs::set_permissions(&out, PermissionsExt::from_mode(if edit::may_change(file) { 0o600 } else { 0o400 }))?;
    OPENED.lock().unwrap().push((out.clone(), from));
    Ok(out)
}

/// Hands over the files `wanted` picks, whole and in memory, in the order they lie in the archive, until `each` returns false.
/// A file of more than `most` bytes comes empty.
pub fn read_members(file: &Path, wanted: &dyn Fn(&Path) -> bool, most: usize, each: &mut dyn FnMut(&Path, Vec<u8>) -> bool) -> Result<()> {
    struct Collect<'a> {
        names: &'a names::Names,
        wanted: &'a dyn Fn(&Path) -> bool,
        most: usize,
        each: &'a mut dyn FnMut(&Path, Vec<u8>) -> bool,
        now: Option<(PathBuf, Vec<u8>, bool)>,
        done: bool,
    }
    impl rarchive::Sink for Collect<'_> {
        fn begin(&mut self, e: &rarchive::Entry) -> io::Result<bool> {
            if self.done {
                return Err(cancelled());
            }
            let path = clean(self.names.of(e).as_bytes()).filter(|p| !e.is_dir && !e.is_link && (self.wanted)(p));
            self.now = path.map(|p| (p, vec![], false));
            Ok(self.now.is_some())
        }
        fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
            if let Some((_, all, over)) = &mut self.now {
                *over |= all.len() + bytes.len() > self.most;
                if *over { *all = vec![] } else { all.extend_from_slice(bytes) }
            }
            Ok(())
        }
        fn end(&mut self, _: &rarchive::Entry) -> io::Result<()> {
            if let Some((path, all, _)) = self.now.take() {
                self.done = !(self.each)(&path, all);
            }
            Ok(())
        }
    }
    match family(file)? {
        Family::Packed => {
            let archive = open_packed(file)?;
            let mut sink = Collect { names: &archive.names, wanted, most, each, now: None, done: false };
            match archive.extract(&mut sink) {
                Err(_) if sink.done => Ok(()),
                end => end.map_err(explain),
            }
        }
        Family::Tar(packing) => {
            let mut done = false;
            let end = each_tar_member(file, packing, &Arc::default(), &Cancel::default(), false, |e| {
                let Some(path) = clean(&e.path_bytes()).filter(|p| e.header().entry_type().is_file() && wanted(p)) else { return Ok(()) };
                let mut all = vec![];
                e.take(most as u64 + 1).read_to_end(&mut all).map_err(damaged)?;
                if all.len() > most {
                    all = vec![];
                }
                done = !each(&path, all);
                if done { Err(cancelled().into()) } else { Ok(()) }
            });
            if done { Ok(()) } else { end }
        }
        Family::Outside => {
            let members: Vec<PathBuf> = files(file)?.into_iter().filter(|(p, size)| *size <= most as u64 && wanted(p)).map(|(p, _)| p).collect();
            for member in members {
                let dir = to_cache(file, std::slice::from_ref(&member), &Cancel::default(), &|_| {})?;
                let bytes = std::fs::read(dir.join(member.file_name().unwrap_or_default()));
                let _ = std::fs::remove_dir_all(dir);
                if !each(&member, bytes?) {
                    break;
                }
            }
            Ok(())
        }
        Family::Single(_) => bail!(t!("This is one packed file, not an archive")),
    }
}

/// Every file in the archive with its size, in no order.
pub fn files(file: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let index = index(file, &Cancel::default())?;
    Ok(index.rows.keys().filter_map(|p| Some((p.clone(), index.row(p).filter(|e| !e.is_dir() && !e.is_link)?.size))).collect())
}
