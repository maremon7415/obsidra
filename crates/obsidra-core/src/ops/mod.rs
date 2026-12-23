//! Changing files. `run` does a `Request` and blocks; a `Control` watches, pauses and cancels it from
//! another thread. Questions about conflicts all come first, so the work itself runs unattended.

pub(crate) mod copy;
pub mod info;
pub mod names;
pub mod sums;
pub mod sys;
#[cfg(test)]
pub(crate) mod tests;

use crate::t;
use crate::{Cancel, Entry, songs, trash, wire};
use copy::{Cx, Tree};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use copy::{TEMP, contents, leftovers, nameless, temp_in};

/// A change to the disk the user asked for. Every one of them goes through the engine,
/// so every one has progress, conflicts and undo.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Copy { #[serde(with = "wire::list")] sources: Vec<PathBuf>, #[serde(with = "wire")] to: PathBuf },
    Move { #[serde(with = "wire::list")] sources: Vec<PathBuf>, #[serde(with = "wire")] to: PathBuf },
    /// Symbolic links that name the full path.
    Link { #[serde(with = "wire::list")] sources: Vec<PathBuf>, #[serde(with = "wire")] to: PathBuf },
    /// Symbolic links that keep working when both sides move together.
    RelativeLink { #[serde(with = "wire::list")] sources: Vec<PathBuf>, #[serde(with = "wire")] to: PathBuf },
    /// Second names for the same files.
    HardLink { #[serde(with = "wire::list")] sources: Vec<PathBuf>, #[serde(with = "wire")] to: PathBuf },
    /// Copies next to the originals.
    Duplicate(#[serde(with = "wire::list")] Vec<PathBuf>),
    /// Old and new full paths.
    Rename(#[serde(with = "wire::pairs")] Vec<(PathBuf, PathBuf)>),
    /// Old and new full paths. Folders on the way that are missing are made.
    Sort(#[serde(with = "wire::pairs")] Vec<(PathBuf, PathBuf)>),
    NewFolder(#[serde(with = "wire")] PathBuf),
    NewFile { #[serde(with = "wire")] path: PathBuf, contents: Vec<u8> },
    Trash(#[serde(with = "wire::list")] Vec<PathBuf>),
    /// Paths inside a trash can, back to where they came from.
    Restore(#[serde(with = "wire::list")] Vec<PathBuf>),
    /// For good. The interface asks first.
    Delete(#[serde(with = "wire::list")] Vec<PathBuf>),
    EmptyTrash,
    /// When they were modified and last opened. None: as it is.
    Dates { #[serde(with = "wire::list")] paths: Vec<PathBuf>, modified: Option<info::When>, opened: Option<info::When> },
    /// Lets a link lead somewhere else.
    Relink { #[serde(with = "wire")] path: PathBuf, #[serde(with = "wire")] to: PathBuf },
    /// What music files say about themselves.
    Songs { #[serde(with = "wire::list")] files: Vec<PathBuf>, change: songs::Change },
    /// Several requests as one job with one undo. With an answer, conflicts in that part are settled by it
    /// instead of asked about: the user has already seen and ticked them.
    Batch(Vec<(Request, Option<Answer>)>),
}

/// What a copy is about to do, for whoever decides when it may begin.
pub struct Start<'a> {
    pub bytes: u64,
    pub from: &'a Path,
    pub to: &'a Path,
}

/// Blocks until the copy may begin; true when it had to wait.
type Gate = dyn Fn(&Start) -> bool + Send + Sync;

/// Bytes a second that all copies share; 0 is as fast as it goes.
static LIMIT: AtomicU64 = AtomicU64::new(0);
/// When what was copied so far is paid for.
static PAID: Mutex<Option<Instant>> = Mutex::new(None);

/// Holds for copies that run already, too.
pub fn limit_speed(bytes: u64) {
    if LIMIT.swap(bytes, Relaxed) != bytes {
        *PAID.lock().unwrap() = None;
    }
}

/// Shared between a job and whoever watches it. Clones are the same control.
#[derive(Clone, Default)]
pub struct Control(Arc<State>);

#[derive(Default)]
struct State {
    cancel: Cancel,
    paused: AtomicBool,
    files: AtomicU64,
    files_total: AtomicU64,
    bytes: AtomicU64,
    bytes_total: AtomicU64,
    finishing: AtomicBool,
    verify: AtomicBool,
    /// Not every kind of job can read back what it wrote.
    can_verify: AtomicBool,
    current: Mutex<PathBuf>,
    gate: Mutex<Option<Arc<Gate>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub files: u64,
    pub files_total: u64,
    pub bytes: u64,
    pub bytes_total: u64,
    #[serde(with = "wire")]
    pub current: PathBuf,
    /// Everything is copied, and the drive is still writing.
    pub finishing: bool,
}

impl Progress {
    pub fn fraction(&self) -> f64 {
        let part = |done: u64, all: u64| if all == 0 { 0.0 } else { (done as f64 / all as f64).min(1.0) };
        if self.bytes_total > 0 { part(self.bytes, self.bytes_total) } else { part(self.files, self.files_total) }
    }
}

impl Control {
    pub fn progress(&self) -> Progress {
        let s = &self.0;
        Progress {
            files: s.files.load(Relaxed),
            files_total: s.files_total.load(Relaxed),
            bytes: s.bytes.load(Relaxed),
            bytes_total: s.bytes_total.load(Relaxed),
            current: s.current.lock().unwrap().clone(),
            finishing: s.finishing.load(Relaxed),
        }
    }

    pub fn cancel(&self) {
        self.0.cancel.cancel();
    }

    pub fn canceller(&self) -> &Cancel {
        &self.0.cancel
    }

    pub fn pause(&self, on: bool) {
        self.0.paused.store(on, Relaxed);
    }

    /// Everything is copied; what is left is up to the drive.
    pub fn finishing(&self) {
        self.0.finishing.store(true, Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.0.paused.load(Relaxed)
    }

    /// Reads every copied file back and compares it with the original.
    pub fn verify(&self, on: bool) {
        self.0.can_verify.store(true, Relaxed);
        self.0.verify.store(on, Relaxed);
    }

    /// The same for a job that runs already: it counts for the files that are not finished.
    pub fn verify_the_rest(&self, on: bool) {
        let s = &self.0;
        if !s.can_verify.load(Relaxed) || s.verify.swap(on, Relaxed) == on {
            return;
        }
        // Checked bytes count twice.
        let rest = s.bytes_total.load(Relaxed).saturating_sub(s.bytes.load(Relaxed));
        if on { s.bytes_total.fetch_add(rest, Relaxed) } else { s.bytes_total.fetch_sub(rest / 2, Relaxed) };
    }

    /// The most to copy in one go: with a speed limit, a tenth of a second's worth.
    fn portion(most: u64) -> u64 {
        match LIMIT.load(Relaxed) {
            0 => most,
            limit => (limit / 10).clamp(64 << 10, most),
        }
    }

    /// Called after copying `bytes`: waits until the speed limit allows more. All jobs wait in one line.
    fn pace(&self, bytes: u64) -> io::Result<()> {
        let limit = LIMIT.load(Relaxed);
        if limit == 0 {
            return Ok(());
        }
        let due = {
            let mut paid = PAID.lock().unwrap();
            let now = Instant::now();
            let due = paid.map_or(now, |t| t.max(now)) + Duration::from_secs_f64(bytes as f64 / limit as f64);
            *paid.insert(due)
        };
        while LIMIT.load(Relaxed) == limit {
            self.check()?;
            let rest = due.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                break;
            }
            std::thread::sleep(rest.min(Duration::from_millis(50)));
        }
        Ok(())
    }

    pub fn is_verifying(&self) -> bool {
        self.0.verify.load(Relaxed)
    }

    /// `gate` is called once a copy has asked all its questions and knows its size.
    pub fn hold_at(&self, gate: impl Fn(&Start) -> bool + Send + Sync + 'static) {
        *self.0.gate.lock().unwrap() = Some(Arc::new(gate));
    }

    /// Takes over what another process says about its progress.
    pub fn mirror(&self, p: &Progress) {
        let s = &self.0;
        s.files.store(p.files, Relaxed);
        s.files_total.store(p.files_total, Relaxed);
        s.bytes.store(p.bytes, Relaxed);
        s.bytes_total.store(p.bytes_total, Relaxed);
        s.finishing.store(p.finishing, Relaxed);
        self.set_current(&p.current);
    }

    /// Call this between small pieces of work: it waits while paused and fails once cancelled.
    pub fn check(&self) -> io::Result<()> {
        loop {
            if self.0.cancel.is_cancelled() {
                return Err(copy::cancelled());
            }
            if !self.is_paused() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub fn add_total(&self, files: u64, bytes: u64) {
        self.0.files_total.fetch_add(files, Relaxed);
        self.0.bytes_total.fetch_add(bytes, Relaxed);
    }

    pub fn advance(&self, files: u64, bytes: u64) {
        self.0.files.fetch_add(files, Relaxed);
        self.0.bytes.fetch_add(bytes, Relaxed);
    }

    pub fn set_current(&self, path: &Path) {
        // Only for show: a busy worker does not wait for its turn to say what it is doing.
        if let Ok(mut current) = self.0.current.try_lock() {
            current.clear();
            current.push(path);
        }
    }
}

/// Something is already where `new` should go.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conflict {
    pub new: Entry,
    pub old: Entry,
    pub moving: bool,
    /// It comes out of an archive.
    #[serde(default)]
    pub packed: bool,
}

impl Conflict {
    pub fn can_merge(&self) -> bool {
        let real = |e: &Entry| e.is_dir() && !e.is_link;
        real(&self.new) && real(&self.old)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    /// The old one goes to the trash when its drive has one.
    Replace,
    Skip,
    KeepBoth,
    /// Two folders become one; files with the same name are asked about again.
    Merge,
    Cancel,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub answer: Answer,
    /// Folders and files are remembered apart, so "merge all" never decides about a file.
    pub for_all: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Failure {
    #[serde(with = "wire")]
    pub path: PathBuf,
    pub why: String,
    /// An administrator could do it.
    pub denied: bool,
    /// It could not be trashed because its drive has no trash; deleting it would work.
    pub no_trash: bool,
}

impl Failure {
    pub fn new(path: PathBuf, e: &io::Error) -> Self {
        Failure { path, why: explain(e), denied: is_denied(e), no_trash: trash::is_no_trash(e) }
    }
}

fn is_denied(e: &io::Error) -> bool {
    // Errors with words of their own carry the kind along.
    sys::is(e, &[libc::EACCES, libc::EPERM]) || e.kind() == ErrorKind::PermissionDenied
}

/// One finished step, precise enough to be turned around.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Moved { #[serde(with = "wire")] from: PathBuf, #[serde(with = "wire")] to: PathBuf },
    Made(#[serde(with = "wire")] PathBuf),
    Trashed { #[serde(with = "wire")] original: PathBuf, #[serde(with = "wire")] file: PathBuf },
    /// Folders emptied by a merge.
    RemovedDir { #[serde(with = "wire")] path: PathBuf, mode: u32 },
    MadeDir(#[serde(with = "wire")] PathBuf),
    /// The mode, owner and group something had before.
    Access { #[serde(with = "wire")] path: PathBuf, mode: u32, uid: u32, gid: u32 },
    /// The access list something had before, as `getfacl` writes it.
    Acl { #[serde(with = "wire")] path: PathBuf, list: String },
    /// When something was modified and last opened before, with the nanoseconds.
    Dates { #[serde(with = "wire")] path: PathBuf, modified: (i64, i64), opened: (i64, i64) },
    /// Where a link led before.
    Led { #[serde(with = "wire")] path: PathBuf, #[serde(with = "wire")] to: PathBuf },
}

impl Step {
    pub fn path(&self) -> &Path {
        match self {
            Step::Moved { to: p, .. } | Step::Made(p) | Step::MadeDir(p) | Step::Trashed { original: p, .. } | Step::RemovedDir { path: p, .. } | Step::Access { path: p, .. } | Step::Acl { path: p, .. } | Step::Dates { path: p, .. } | Step::Led { path: p, .. } => p,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Undo {
    /// "Copy 3 items"
    pub label: String,
    /// In the order they happened.
    pub steps: Vec<Step>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    /// The new paths, to be selected and scrolled to.
    #[serde(with = "wire::list")]
    pub made: Vec<PathBuf>,
    pub skipped: usize,
    pub failed: Vec<Failure>,
    pub cancelled: bool,
    pub undo: Option<Undo>,
    /// Set when an undo was cancelled: the steps it did not get to.
    pub left: Option<Undo>,
    /// What "Try again" should run: only the parts that did not work.
    pub retry: Vec<Request>,
}

impl Report {
    /// Adds the report of work that ran after this one.
    pub fn absorb(&mut self, other: Report) {
        self.made.extend(other.made);
        self.skipped += other.skipped;
        self.failed.extend(other.failed);
        self.cancelled |= other.cancelled;
        self.retry.extend(other.retry);
        match (&mut self.undo, other.undo) {
            (Some(mine), Some(theirs)) => mine.steps.extend(theirs.steps),
            (mine @ None, theirs) => *mine = theirs,
            _ => {}
        }
    }
}

/// An error in words for the person who has to deal with it.
pub fn explain(e: &io::Error) -> String {
    let text = match e.raw_os_error() {
        Some(libc::EACCES | libc::EPERM) => t!("You do not have permission to do this here."),
        Some(libc::ENOSPC) => t!("The drive is full. Free some space and try again."),
        Some(libc::EDQUOT) => t!("Your disk quota is used up."),
        Some(libc::EROFS) => t!("This drive is read-only."),
        Some(libc::EFBIG) => t!("The file is too big for this drive. FAT32 drives take files up to 4 GB."),
        Some(libc::ENAMETOOLONG) => t!("The name is too long for this drive."),
        Some(libc::EINVAL | libc::EILSEQ) => t!("The drive does not accept this name."),
        Some(libc::ENOENT) => t!("It is no longer there."),
        Some(libc::EEXIST | libc::ENOTEMPTY) => t!("Something else with this name is already there."),
        Some(libc::EXDEV) => t!("A hard link only works on the drive the file is on. Use a symbolic link instead."),
        Some(libc::EIO) => t!("The drive reported an error. It may be damaged or unplugged."),
        Some(libc::EBUSY | libc::ETXTBSY) => t!("It is being used by another program."),
        Some(libc::ENODEV | libc::ENOTCONN | libc::ESTALE | libc::EHOSTDOWN | libc::ETIMEDOUT) => t!("The connection to the drive was lost."),
        Some(_) => {
            let text = e.to_string();
            return format!("{}.", text.split(" (os error").next().unwrap_or(&text));
        }
        None => return e.to_string(),
    };
    text.into()
}

fn other(text: &str) -> io::Error {
    io::Error::other(text.to_owned())
}

/// Does the work and blocks until it is done. `ask` runs on this thread.
pub fn run(request: &Request, ctl: &Control, ask: &dyn Fn(&Conflict) -> Choice) -> Report {
    if let Request::Batch(parts) = request {
        let mut all = Report::default();
        for (part, answer) in parts {
            if all.cancelled {
                break;
            }
            all.absorb(match answer {
                Some(answer) => run(part, ctl, &|_| Choice { answer: *answer, for_all: false }),
                None => run(part, ctl, ask),
            });
        }
        if let Some(undo) = &mut all.undo {
            undo.label = label(request);
        }
        return all;
    }
    let mut job = Job { cx: Cx::new(ctl), ask, answers: HashMap::new(), claimed: HashSet::new(), report: Report::default(), steps: vec![] };
    match request {
        Request::Copy { sources, to } => job.transfer(sources, to, false),
        Request::Move { sources, to } => job.transfer(sources, to, true),
        Request::Duplicate(sources) => job.transfer_pairs(sources.iter().map(|s| (s.clone(), trash::real(s).unwrap_or_else(|_| s.clone()))).collect(), false),
        Request::Restore(files) => job.restore(files),
        Request::Link { sources, to } => job.link(sources, to, |from, at| std::os::unix::fs::symlink(from, at), |sources, to| Request::Link { sources, to }),
        Request::RelativeLink { sources, to } => job.link(sources, to, |from, at| std::os::unix::fs::symlink(relative(from, at), at), |sources, to| Request::RelativeLink { sources, to }),
        Request::HardLink { sources, to } => job.link(sources, to, |from, at| {
            if std::fs::symlink_metadata(from)?.is_dir() {
                return Err(other(t!("A folder can not have a second name. Use a symbolic link instead.")));
            }
            std::fs::hard_link(from, at)
        }, |sources, to| Request::HardLink { sources, to }),
        Request::Rename(pairs) => job.rename(pairs),
        Request::Sort(pairs) => job.sort(pairs),
        Request::NewFolder(path) => job.single(path, |job| {
            std::fs::create_dir(path)?;
            job.made(path.clone());
            Ok(())
        }),
        Request::NewFile { path, contents } => job.single(path, |job| {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
            if let Err(e) = file.write_all(contents) {
                let _ = std::fs::remove_file(path);
                return Err(e);
            }
            job.made(path.clone());
            Ok(())
        }),
        Request::Trash(paths) => job.each(paths, |job, path| {
            guard(path)?;
            let original = trash::real(path)?;
            let file = trash::put(path, path, &|a, b| relocate(a, b, &job.cx))?;
            job.steps.push(Step::Trashed { original, file });
            Ok(())
        }, Request::Trash),
        Request::Delete(paths) => job.delete(paths),
        Request::Dates { paths, modified, opened } => {
            // A file and a link to it would be shifted twice.
            let mut seen = HashSet::new();
            job.each(paths, |job, path| {
                let path = path.canonicalize()?;
                if seen.insert(path.clone()) {
                    job.steps.push(info::set_dates(&path, *modified, *opened)?);
                }
                Ok(())
            }, |paths| Request::Dates { paths, modified: *modified, opened: *opened });
        }
        Request::Relink { path, to } => job.single(path, |job| {
            job.steps.push(info::relink(path, to)?);
            Ok(())
        }),
        Request::Songs { files, change } => job.each(files, |job, path| {
            job.steps.extend(songs::write(path, change, job.cx.ctl)?);
            Ok(())
        }, |files| Request::Songs { files, change: change.clone() }),
        Request::EmptyTrash => {
            let all: Vec<_> = trash::entries().unwrap_or_default().iter().map(Entry::path).collect();
            job.delete(&all);
            if !ctl.canceller().is_cancelled() {
                trash::sweep();
            }
        }
        Request::Batch(_) => unreachable!("handled above"),
    }
    let mut report = job.report;
    report.undo = (!job.steps.is_empty()).then(|| Undo { label: label(request), steps: job.steps });
    report
}

/// Turns a finished job around. The undo record in the report is the redo.
pub fn undo(undo: &Undo, ctl: &Control) -> Report {
    let cx = Cx::new(ctl);
    let mut report = Report::default();
    let mut steps = vec![];
    ctl.add_total(undo.steps.len() as u64, 0);
    for (at, step) in undo.steps.iter().enumerate().rev() {
        let path = step.path();
        ctl.set_current(path);
        let done = cx.check().and_then(|()| match step {
            Step::Moved { from, to } => {
                relocate(to, from, &cx)?;
                Ok(Some(Step::Moved { from: to.clone(), to: from.clone() }))
            }
            Step::Made(path) => {
                let file = trash::put(path, path, &|a, b| relocate(a, b, &cx))?;
                Ok(Some(Step::Trashed { original: path.clone(), file }))
            }
            Step::Trashed { original, file } => {
                if !sys::exists(file) {
                    return Err(other(t!("It is no longer in the trash.")));
                }
                relocate(file, original, &cx)?;
                trash::forget(file);
                Ok(Some(Step::Made(original.clone())))
            }
            Step::RemovedDir { path, mode } => {
                std::fs::DirBuilder::new().mode(*mode).create(path)?;
                Ok(Some(Step::MadeDir(path.clone())))
            }
            Step::MadeDir(path) => {
                let mode = std::fs::metadata(path)?.mode() & 0o7777;
                Ok(std::fs::remove_dir(path).is_ok().then(|| Step::RemovedDir { path: path.clone(), mode }))
            }
            Step::Access { path, mode, uid, gid } => info::restore(path, *mode, *uid, *gid).map(Some),
            Step::Dates { path, modified, opened } => info::redate(path, *modified, *opened).map(Some),
            Step::Led { path, to } => info::relink(path, to).map(Some),
            Step::Acl { path, list } => Ok(Some(Step::Acl { path: path.clone(), list: info::set_acl(path, list)? })),
        });
        match done {
            Ok(step) => {
                if let Some(Step::Moved { to: p, .. } | Step::Made(p)) = &step {
                    report.made.push(p.clone());
                }
                steps.extend(step);
            }
            Err(e) if copy::is_cancelled(&e) => {
                report.cancelled = true;
                report.left = Some(Undo { label: undo.label.clone(), steps: undo.steps[..=at].to_vec() });
                break;
            }
            Err(e) => report.failed.push(Failure::new(path.into(), &e)),
        }
        ctl.advance(1, 0);
    }
    report.undo = (!steps.is_empty()).then(|| Undo { label: undo.label.clone(), steps });
    report
}

/// Puts `ready` in the place of `old`, which goes to the trash, and returns the steps that undo it.
/// There are none when the drive has no trash. `ready` must be on the same drive.
pub fn replace(ready: &Path, old: &Path, ctl: &Control) -> io::Result<Vec<Step>> {
    let mut steps: Vec<Step> = Cx::new(ctl).swap_in(ready, old)?.into_iter().collect();
    if !steps.is_empty() {
        steps.push(Step::Made(old.into()));
    }
    Ok(steps)
}

pub fn label(request: &Request) -> String {
    let what = |paths: &[PathBuf]| match paths {
        [one] => format!("\u{201c}{}\u{201d}", sys::name(one).to_string_lossy()),
        many => crate::tn!("{n} item", "{n} items", n = many.len()),
    };
    let one = |p: &PathBuf| what(std::slice::from_ref(p));
    match request {
        Request::Copy { sources, .. } => t!("Copy {what}", what = what(sources)),
        Request::Move { sources, .. } => t!("Move {what}", what = what(sources)),
        Request::Link { sources, .. } | Request::RelativeLink { sources, .. } | Request::HardLink { sources, .. } => t!("Link {what}", what = what(sources)),
        Request::Duplicate(sources) => t!("Duplicate {what}", what = what(sources)),
        Request::Rename(pairs) => t!("Rename {what}", what = what(&pairs.iter().map(|p| p.0.clone()).collect::<Vec<_>>())),
        Request::Sort(pairs) => t!("Sort {what} into folders", what = what(&pairs.iter().map(|p| p.0.clone()).collect::<Vec<_>>())),
        Request::NewFolder(path) | Request::NewFile { path, .. } => t!("Create {what}", what = one(path)),
        Request::Trash(paths) => t!("Move {what} to trash", what = what(paths)),
        Request::Restore(paths) => t!("Restore {what}", what = what(paths)),
        Request::Delete(paths) => t!("Delete {what}", what = what(paths)),
        Request::Dates { paths, .. } => t!("Change dates of {what}", what = what(paths)),
        Request::Relink { path, .. } => t!("Change where {what} leads", what = one(path)),
        Request::Songs { files, .. } => t!("Change music details of {what}", what = what(files)),
        Request::EmptyTrash => t!("Empty trash").into(),
        Request::Batch(_) => t!("Synchronise folders").into(),
    }
}

/// The home folder and everything above it never leave by accident.
fn guard(path: &Path) -> io::Result<()> {
    let path = trash::real(path)?;
    let home = std::env::var_os("HOME").and_then(|h| Path::new(&h).canonicalize().ok());
    if path.parent().is_none() || home.is_some_and(|h| h.starts_with(&path)) {
        return Err(other(t!("This folder holds your home folder, so it stays where it is.")));
    }
    Ok(())
}

/// The way from the folder of `at` to `to`; both are full, real paths.
fn relative(to: &Path, at: &Path) -> PathBuf {
    let dir = at.parent().unwrap_or(at);
    let shared = dir.components().zip(to.components()).take_while(|(a, b)| a == b).count();
    dir.components().skip(shared).map(|_| std::path::Component::ParentDir).chain(to.components().skip(shared)).collect()
}

/// Threads for one job between these folders. Its own: a long copy must not hold up the listing of folders.
fn pool(dirs: &[&Path]) -> io::Result<rayon::ThreadPool> {
    // One reader on a spinning disk; more than eight gains nothing even on fast ones.
    let threads = if dirs.iter().any(|d| sys::is_rotational(d)) { 1 } else { std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) };
    rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(io::Error::other)
}

/// Waits until these copies, each with its place, are on the disk of `dir`.
fn on_disk(dir: &Path, copies: &[(&Tree, &Path)]) -> io::Result<()> {
    const FEW: u64 = 32;
    if copies.iter().map(|(tree, _)| tree.count()).sum::<u64>() > FEW {
        return sys::sync_fs(dir);
    }
    let inside = |(tree, top): &(&Tree, &Path)| tree.all_files().chain(&tree.dirs).map(|n| copy::at(top, &n.rel)).chain(top.parent().map(Path::to_owned)).collect::<Vec<_>>();
    sys::sync_few(dir, &copies.iter().flat_map(inside).collect::<Vec<_>>())
}

/// Moves to a path that must be free, across drives when needed.
fn relocate(from: &Path, to: &Path, cx: &Cx) -> io::Result<()> {
    match sys::rename_new(from, to) {
        Err(e) if sys::is(&e, &[libc::EXDEV]) => {}
        done => return done,
    }
    let dir = to.parent().ok_or(ErrorKind::InvalidInput)?;
    pool(&[dir, from.parent().unwrap_or(from)])?.install(|| carry(from, to, dir, cx))
}

fn carry(from: &Path, to: &Path, dir: &Path, cx: &Cx) -> io::Result<()> {
    let tree = copy::scan(from, cx, false)?;
    let temp = copy::temp_in(dir);
    copy_whole(from, &tree, &temp, cx)?;
    if let Err(e) = sys::rename_new(&temp, to) {
        copy::discard(&temp);
        return Err(e);
    }
    on_disk(dir, &[(&tree, to)])?;
    match copy::remove_moved(from, tree).1.into_iter().next() {
        Some((_, e)) => Err(e),
        None => Ok(()),
    }
}

/// Copies for a move: all of it or nothing, because the original goes away afterwards.
fn copy_whole(from: &Path, tree: &Tree, temp: &Path, cx: &Cx) -> io::Result<()> {
    if let Some((rel, e)) = tree.failed.first() {
        return Err(io::Error::other(format!("{}: {}", rel.display(), explain(e))));
    }
    if let Some((rel, e)) = copy::copy_tree(from, tree, temp, cx, true)?.into_iter().next() {
        copy::discard(temp);
        return Err(io::Error::other(t!("{path}: {why} The original was not touched.", path = rel.display(), why = explain(&e))));
    }
    Ok(())
}

/// One thing to copy or move, with all questions answered.
struct Item {
    from: PathBuf,
    to: PathBuf,
    replace: bool,
    tree: Option<Tree>,
    /// What an earlier, broken copy of the same file already put on the drive.
    had: u64,
}

#[derive(Default)]
struct Outcome {
    steps: Vec<Step>,
    made: Option<PathBuf>,
    failed: Vec<(PathBuf, io::Error)>,
    /// The original is still there and has to go once the copy is on the disk.
    copied: bool,
}

struct Job<'a> {
    cx: Cx<'a>,
    ask: &'a dyn Fn(&Conflict) -> Choice,
    /// By "both are folders".
    answers: HashMap<bool, Answer>,
    /// Targets already promised to an earlier item of this job.
    claimed: HashSet<PathBuf>,
    report: Report,
    steps: Vec<Step>,
}

impl Job<'_> {
    fn made(&mut self, path: PathBuf) {
        self.report.made.push(path.clone());
        self.steps.push(Step::Made(path));
    }

    fn fail(&mut self, path: &Path, e: &io::Error) {
        if copy::is_cancelled(e) {
            self.report.cancelled |= self.cx.ctl.canceller().is_cancelled();
        } else {
            self.report.failed.push(Failure::new(path.into(), e));
        }
    }

    fn single(&mut self, path: &Path, make: impl FnOnce(&mut Self) -> io::Result<()>) {
        let done = match names::problem(sys::name(path)) {
            Some(problem) => Err(other(problem)),
            None => make(self),
        };
        if let Err(e) = done {
            self.fail(path, &e);
        }
    }

    fn each(&mut self, paths: &[PathBuf], mut go: impl FnMut(&mut Self, &Path) -> io::Result<()>, again: impl FnOnce(Vec<PathBuf>) -> Request) {
        self.cx.ctl.add_total(paths.len() as u64, 0);
        let mut left = vec![];
        for path in paths {
            self.cx.ctl.set_current(path);
            if let Err(e) = self.cx.check().and_then(|()| go(self, path)) {
                self.fail(path, &e);
                left.push(path.clone());
            }
            self.cx.ctl.advance(1, 0);
        }
        if !left.is_empty() {
            self.report.retry.push(again(left));
        }
    }

    fn link(&mut self, sources: &[PathBuf], to: &Path, make: impl Fn(&Path, &Path) -> io::Result<()>, again: impl FnOnce(Vec<PathBuf>, PathBuf) -> Request) {
        self.each(sources, |job, source| {
            let source = trash::real(source)?;
            let is_dir = std::fs::symlink_metadata(&source)?.is_dir();
            let mut target = to.canonicalize()?.join(sys::name(&source));
            if target == source {
                let mut name = std::ffi::OsString::from(t!("Link to "));
                name.push(sys::name(&source));
                target.set_file_name(name);
            }
            if sys::exists(&target) {
                target = names::free(&target, is_dir, false, |_| false);
            }
            make(&source, &target)?;
            job.made(target);
            Ok(())
        }, |left| again(left, to.into()));
    }

    fn delete(&mut self, paths: &[PathBuf]) {
        let pool = paths.iter().find(|p| p.symlink_metadata().is_ok_and(|st| st.is_dir())).and_then(|p| pool(&[p]).ok());
        self.each(paths, |job, path| {
            guard(path)?;
            if sys::is_mount_point(path) {
                return Err(other(t!("This is a drive. Unmount it instead.")));
            }
            let cx = &job.cx;
            let mut failed = match &pool {
                Some(pool) if path.symlink_metadata().is_ok_and(|st| st.is_dir()) => pool.install(|| copy::delete(path, cx)),
                _ => copy::delete(path, cx),
            };
            if failed.is_empty() {
                trash::forget(path);
                return Ok(());
            }
            let (_, last) = failed.pop().expect("not empty");
            for (rel, e) in failed {
                job.fail(&copy::at(path, &rel), &e);
            }
            Err(last)
        }, Request::Delete);
    }

    fn restore(&mut self, files: &[PathBuf]) {
        let mut pairs = vec![];
        for file in files {
            match trash::info(file) {
                Some(info) => {
                    // The folder it was in may be gone too.
                    let ready = info.original.parent().map_or(Ok(()), std::fs::create_dir_all);
                    match ready {
                        Ok(()) => pairs.push((file.clone(), info.original)),
                        Err(e) => self.fail(file, &e),
                    }
                }
                None => self.fail(file, &other(t!("The trash does not know where this came from. Move it out by hand."))),
            }
        }
        let before = self.steps.len();
        self.transfer_pairs(pairs, true);
        // To undo a restore is to trash it again, not to move a file into the can without its record.
        let files: HashSet<_> = files.iter().collect();
        for step in &mut self.steps[before..] {
            if let Step::Moved { from, to } = step
                && files.contains(from)
            {
                *step = Step::Made(std::mem::take(to));
            }
        }
        files.iter().filter(|f| !sys::exists(f)).for_each(|f| trash::forget(f));
        for request in &mut self.report.retry {
            if let Request::Move { sources, .. } = request
                && sources.iter().all(|s| files.contains(s))
            {
                *request = Request::Restore(std::mem::take(sources));
            }
        }
    }

    fn rename(&mut self, pairs: &[(PathBuf, PathBuf)]) {
        let mut pairs: Vec<_> = pairs.iter().filter(|(a, b)| a != b).cloned().collect();
        self.cx.ctl.add_total(pairs.len() as u64, 0);
        let mut targets = HashSet::new();
        pairs.retain(|(old, new)| {
            let problem = match names::problem(sys::name(new)) {
                Some(problem) => problem,
                None if old.parent() != new.parent() => t!("A name can not contain \"/\""),
                None if !targets.insert(new.clone()) => t!("Another item in this rename gets the same name."),
                None => return true,
            };
            self.report.failed.push(Failure::new(old.clone(), &other(problem)));
            false
        });
        // Deepest first, so renaming a folder does not change paths that are still to come.
        let depth = |p: &Path| p.components().count();
        pairs.sort_by_key(|(old, _)| std::cmp::Reverse(depth(old)));
        for group in pairs.chunk_by(|a, b| depth(&a.0) == depth(&b.0)) {
            self.rename_group(group);
        }
    }

    /// Names that are both given up and taken (a to b, b to a) go through a temporary one.
    fn rename_group(&mut self, pairs: &[(PathBuf, PathBuf)]) {
        let olds: HashSet<&Path> = pairs.iter().map(|p| p.0.as_path()).collect();
        let news: HashSet<&Path> = pairs.iter().map(|p| p.1.as_path()).collect();
        let (tied, free): (Vec<_>, Vec<_>) = pairs.iter().partition(|(old, new)| olds.contains(new.as_path()) || news.contains(old.as_path()));
        for (old, new) in free {
            let done = self.cx.check().and_then(|()| match sys::rename_new(old, new) {
                // "a" to "A" on a drive that does not tell them apart.
                Err(e) if e.kind() == ErrorKind::AlreadyExists && same_file(old, new) => {
                    let temp = copy::aside(old);
                    sys::rename_new(old, &temp)?;
                    sys::rename_new(&temp, new).inspect_err(|_| _ = sys::rename_new(&temp, old))
                }
                done => done,
            });
            match done {
                Ok(()) => {
                    self.report.made.push(new.clone());
                    self.steps.push(Step::Moved { from: old.clone(), to: new.clone() });
                }
                Err(e) => self.fail(old, &e),
            }
            self.cx.ctl.advance(1, 0);
        }
        let mut done: Vec<(PathBuf, PathBuf)> = vec![];
        let temps: Vec<_> = tied.iter().map(|(old, _)| copy::aside(old)).collect();
        let away = tied.iter().zip(&temps).map(|((old, _), temp)| (old, old, temp));
        let back = tied.iter().zip(&temps).map(|((old, new), temp)| (old, temp, new));
        for (old, from, to) in away.chain(back) {
            if let Err(e) = sys::rename_new(from, to) {
                // They depend on each other: all of them or none.
                for (from, to) in done.iter().rev() {
                    if let Err(e) = sys::rename_new(to, from) {
                        self.fail(to, &e);
                    }
                }
                return self.fail(old, &e);
            }
            done.push((from.clone(), to.clone()));
        }
        self.report.made.extend(tied.iter().map(|p| p.1.clone()));
        self.steps.extend(done.into_iter().map(|(from, to)| Step::Moved { from, to }));
        self.cx.ctl.advance(tied.len() as u64, 0);
    }

    fn transfer(&mut self, sources: &[PathBuf], to: &Path, moving: bool) {
        match to.canonicalize() {
            Ok(real) if real.is_dir() => self.transfer_pairs(sources.iter().map(|s| (s.clone(), real.join(sys::name(s)))).collect(), moving),
            Ok(_) => self.fail(to, &other(t!("This is not a folder."))),
            Err(e) => self.fail(to, &e),
        }
    }

    fn sort(&mut self, pairs: &[(PathBuf, PathBuf)]) {
        let folders: std::collections::BTreeSet<&Path> = pairs.iter().filter_map(|p| p.1.parent()).collect();
        let mut made = vec![];
        for dir in folders {
            match std::fs::create_dir(dir) {
                Ok(()) => made.push(dir.to_owned()),
                // A link to a folder may lead anywhere, and is not what was shown.
                Err(e) if e.kind() == ErrorKind::AlreadyExists && std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) => {}
                Err(e) => self.fail(dir, &e),
            }
        }
        // The first steps are the last to be undone, and by then the folders are empty.
        self.steps.extend(made.iter().map(|dir| Step::MadeDir(dir.clone())));
        let there = |to: &Path| to.parent().is_some_and(|dir| std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()));
        self.transfer_pairs(pairs.iter().filter(|p| there(&p.1)).cloned().collect(), true);
        if self.report.retry.is_empty() {
            // Nothing came after all: skipped, cancelled, or gone.
            made.retain(|dir| std::fs::remove_dir(dir).is_ok());
            self.steps.retain(|s| !matches!(s, Step::MadeDir(dir) if made.contains(dir)));
        }
    }

    fn transfer_pairs(&mut self, pairs: Vec<(PathBuf, PathBuf)>, moving: bool) {
        let mut items = vec![];
        let mut emptied = vec![];
        let mut unfinished: Vec<(PathBuf, PathBuf)> = vec![];
        for (from, to) in &pairs {
            match self.cx.check().and_then(|()| self.plan(from, to.clone(), moving, &mut items, &mut emptied)) {
                Ok(()) => {}
                // Cancelled while still asking: nothing has happened yet, and nothing will.
                Err(e) if copy::is_cancelled(&e) => {
                    self.report.cancelled = true;
                    return;
                }
                Err(e) => {
                    self.fail(from, &e);
                    unfinished.push((from.clone(), to.clone()));
                }
            }
        }
        let Some(first) = items.first() else { return };
        let dir = first.to.parent().unwrap_or(&first.to).to_path_buf();
        let pool = match pool(&[&dir, first.from.parent().unwrap_or(&dir)]) {
            Ok(pool) => pool,
            Err(e) => return self.fail(&dir, &e),
        };
        let pluggable = sys::is_pluggable(&dir);
        self.cx.behind.store(pluggable || sys::is_rotational(&dir), Relaxed);
        let cx = &self.cx;
        let done: io::Result<Vec<Outcome>> = (|| {
            pool.install(|| items.par_iter_mut().try_for_each(|item| cx.measure(item, moving)))?;
            has_room(&items, &dir)?;
            let gate = cx.ctl.0.gate.lock().unwrap().clone();
            let bytes = items.iter().filter_map(|i| i.tree.as_ref()).map(Tree::bytes).sum();
            if gate.is_some_and(|gate| gate(&Start { bytes, from: &items[0].from, to: &dir })) {
                cx.check()?;
                // Whoever went first may have filled the drive.
                has_room(&items, &dir)?;
            }
            Ok(pool.install(|| items.par_iter_mut().map(|item| cx.do_item(item, moving)).collect()))
        })();
        let mut done = match done {
            Ok(done) => done,
            Err(e) => {
                items.iter().for_each(|item| self.fail(&item.from, &e));
                if !copy::is_cancelled(&e) {
                    self.report.retry.extend(regroup(&pairs, moving));
                }
                return;
            }
        };
        if done.iter().any(|o| o.copied) {
            self.cx.ctl.finishing();
            let copies: Vec<_> = items.iter().zip(&done).filter(|(_, o)| o.copied).filter_map(|(item, out)| Some((item.tree.as_ref()?, out.made.as_deref()?))).collect();
            // What was replaced went elsewhere, so then all of it counts.
            let synced = if items.iter().any(|i| i.replace) { sys::sync_fs(&dir) } else { on_disk(&dir, &copies) };
            for (item, out) in items.iter_mut().zip(&mut done).filter(|(_, o)| o.copied) {
                let made = out.made.clone().expect("a copied item has a place");
                let (gone, failed) = match &synced {
                    Ok(()) => {
                        let tree = item.tree.take().expect("it was copied");
                        pool.install(|| copy::remove_moved(&item.from, tree))
                    }
                    Err(e) => (false, vec![(PathBuf::new(), io::Error::other(t!("{why} The original was kept.", why = explain(e))))]),
                };
                out.steps.push(if gone { Step::Moved { from: item.from.clone(), to: made } } else { Step::Made(made) });
                // Not worth a retry: the copy is there, and what is left is for a person to look at.
                failed.iter().for_each(|(rel, e)| self.fail(&copy::at(&item.from, rel), e));
            }
        }
        if pluggable && !moving && !self.cx.ctl.canceller().is_cancelled() && done.iter().any(|o| o.made.is_some()) {
            self.cx.ctl.finishing();
            if let Err(e) = sys::sync_fs(&dir) {
                self.fail(&dir, &e);
            }
        }
        for (item, out) in items.iter().zip(done) {
            for (rel, e) in &out.failed {
                self.fail(&copy::at(&item.from, rel), e);
                let place = out.made.as_deref().unwrap_or(&item.to);
                unfinished.push((copy::at(&item.from, rel), copy::at(place, rel)));
            }
            self.report.made.extend(out.made);
            self.steps.extend(out.steps);
        }
        for dir in emptied {
            // Still in use when something in it was skipped or failed.
            let mode = std::fs::metadata(&dir).map_or(0o755, |m| m.mode() & 0o7777);
            if std::fs::remove_dir(&dir).is_ok() {
                self.steps.push(Step::RemovedDir { path: dir, mode });
            }
        }
        self.report.retry.extend(regroup(&unfinished, moving));
    }

    /// Decides where `from` goes, asking when something is there already.
    fn plan(&mut self, from: &Path, mut to: PathBuf, moving: bool, items: &mut Vec<Item>, emptied: &mut Vec<PathBuf>) -> io::Result<()> {
        let st = std::fs::symlink_metadata(from)?;
        let source = trash::real(from)?;
        if moving {
            guard(from)?;
        }
        if source == to || same_file(from, &to) {
            if moving {
                return Ok(());
            }
            to = names::free(&to, st.is_dir(), true, |p| self.claimed.contains(p));
        } else if st.is_dir() && to.starts_with(&source) {
            return Err(other(t!("A folder can not be put inside itself.")));
        }
        let mut replace = false;
        if self.claimed.contains(&to) {
            to = names::free(&to, st.is_dir(), false, |p| self.claimed.contains(p));
        } else if sys::exists(&to) {
            let gone = || io::Error::from(ErrorKind::NotFound);
            let conflict = Conflict { new: crate::list::entry_for(from).ok_or_else(gone)?, old: crate::list::entry_for(&to).ok_or_else(gone)?, moving, packed: false };
            let folders = conflict.can_merge();
            let answer = match self.answers.get(&folders) {
                Some(&answer) => answer,
                None => {
                    let choice = (self.ask)(&conflict);
                    if choice.for_all {
                        self.answers.insert(folders, choice.answer);
                    }
                    choice.answer
                }
            };
            match answer {
                Answer::Skip => {
                    self.report.skipped += 1;
                    return Ok(());
                }
                Answer::Cancel => return Err(copy::cancelled()),
                Answer::KeepBoth => to = names::free(&to, st.is_dir(), false, |p| self.claimed.contains(p)),
                Answer::Replace if source.starts_with(&to) => return Err(other(t!("The folder to replace contains this item."))),
                Answer::Replace => replace = true,
                Answer::Merge if !folders => return Err(other(t!("Only two folders can be merged."))),
                Answer::Merge => {
                    let mut children = std::fs::read_dir(from)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
                    children.sort();
                    for name in children {
                        let child = from.join(&name);
                        match self.plan(&child, to.join(&name), moving, items, emptied) {
                            Err(e) if !copy::is_cancelled(&e) => self.fail(&child, &e),
                            done => done?,
                        }
                    }
                    if moving {
                        emptied.push(from.into());
                    }
                    return Ok(());
                }
            }
        }
        self.claimed.insert(to.clone());
        items.push(Item { from: from.into(), to, replace, tree: None, had: 0 });
        Ok(())
    }
}

/// The parts that run on many threads.
impl Cx<'_> {
    /// Finds out how much there is to copy. A move on one drive is a rename, whatever the size.
    fn measure(&self, item: &mut Item, moving: bool) -> io::Result<()> {
        let dev = |p: &Path| std::fs::symlink_metadata(p).map(|m| m.dev()).ok();
        if moving && dev(&item.from) == item.to.parent().and_then(dev) {
            self.ctl.add_total(1, 0);
            return Ok(());
        }
        match copy::scan(&item.from, self, false) {
            Ok(mut tree) => {
                self.count(&tree);
                if let Some((_, had)) = item.to.parent().and_then(|dir| copy::partial(dir, &item.from, &tree)) {
                    tree.resumable = true;
                    item.had = had;
                }
                item.tree = Some(tree);
                Ok(())
            }
            Err(e) if copy::is_cancelled(&e) => Err(e),
            // It comes up again, and is reported, when its turn comes.
            Err(_) => Ok(()),
        }
    }

    fn count(&self, tree: &Tree) {
        // Reading the copy back takes about as long as writing it.
        let rounds = if self.ctl.0.verify.load(Relaxed) { 2 } else { 1 };
        self.ctl.add_total(tree.count(), tree.bytes() * rounds);
    }

    fn do_item(&self, item: &mut Item, moving: bool) -> Outcome {
        let mut out = Outcome::default();
        if let Err(e) = self.try_item(item, moving, &mut out) {
            out.failed.push((PathBuf::new(), self.note(e)));
        }
        out
    }

    fn try_item(&self, item: &mut Item, moving: bool, out: &mut Outcome) -> io::Result<()> {
        self.check()?;
        self.ctl.set_current(&item.from);
        if moving && item.tree.is_none() {
            match self.place(&item.from, item, out) {
                Err(e) if sys::is(&e, &[libc::EXDEV]) => {}
                Err(e) => return Err(e),
                Ok(made) => {
                    out.steps.push(Step::Moved { from: item.from.clone(), to: made.clone() });
                    out.made = Some(made);
                    self.ctl.advance(1, 0);
                    return Ok(());
                }
            }
        }
        if item.tree.is_none() {
            let tree = copy::scan(&item.from, self, false)?;
            self.count(&tree);
            item.tree = Some(tree);
        }
        let tree = item.tree.as_mut().expect("scanned above");
        let dir = item.to.parent().ok_or(ErrorKind::InvalidInput)?;
        let partial = if tree.resumable { copy::partial(dir, &item.from, tree) } else { None };
        tree.resumable = partial.is_some();
        let temp = partial.map_or_else(|| copy::temp_in(dir), |p| p.0);
        if moving {
            copy_whole(&item.from, tree, &temp, self)?;
        } else {
            out.failed = std::mem::take(&mut tree.failed);
            out.failed.extend(copy::copy_tree(&item.from, tree, &temp, self, false)?);
        }
        let made = self.place(&temp, item, out).inspect_err(|_| copy::discard(&temp))?;
        if moving {
            out.copied = true;
        } else {
            out.steps.push(Step::Made(made.clone()));
        }
        out.made = Some(made);
        Ok(())
    }

    /// Puts a finished file or folder under its final name.
    fn place(&self, ready: &Path, item: &Item, out: &mut Outcome) -> io::Result<PathBuf> {
        if item.replace && sys::exists(&item.to) {
            out.steps.extend(self.swap_in(ready, &item.to)?);
            return Ok(item.to.clone());
        }
        let mut to = item.to.clone();
        loop {
            match sys::rename_new(ready, &to) {
                // It appeared after the questions were asked. Keeping both is always safe.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => to = names::free(&to, ready.is_dir(), false, |_| false),
                done => return done.map(|()| to),
            }
        }
    }

    /// Replaces `old` in one step and puts what was there in the trash.
    fn swap_in(&self, ready: &Path, old: &Path) -> io::Result<Option<Step>> {
        let aside = copy::aside(old);
        let held = if sys::exchange(ready, old)? {
            // Under the name of an unfinished copy it could be cleaned away after a crash.
            if sys::rename_new(ready, &aside).is_ok() { aside } else { ready.to_path_buf() }
        } else {
            sys::rename_new(old, &aside)?;
            if let Err(e) = sys::rename_new(ready, old) {
                sys::rename_new(&aside, old)?;
                return Err(e);
            }
            aside
        };
        match trash::put(&held, old, &|a, b| relocate(a, b, self)) {
            Ok(file) => Ok(Some(Step::Trashed { original: old.into(), file })),
            Err(e) if trash::is_no_trash(&e) && !std::fs::symlink_metadata(&held)?.is_dir() => {
                std::fs::remove_file(&held)?;
                Ok(None)
            }
            Err(e) => {
                if held == ready {
                    sys::exchange(&held, old)?;
                } else if sys::exchange(&held, old)? {
                    sys::rename_new(&held, ready)?;
                } else {
                    sys::rename_new(old, ready)?;
                    sys::rename_new(&held, old)?;
                }
                if trash::is_no_trash(&e) {
                    return Err(other(t!("This drive has no trash, so the folder that was there was kept. Merge them, or delete it first.")));
                }
                Err(e)
            }
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| std::fs::symlink_metadata(p).ok().filter(|m| m.is_dir() || m.nlink() == 1).map(|m| (m.dev(), m.ino()));
    // Some network drives number nothing, so inode 0 says nothing.
    key(a).is_some_and(|k| k.1 != 0 && key(b) == Some(k))
}

fn has_room(items: &[Item], dir: &Path) -> io::Result<()> {
    let needed: u64 = items.iter().filter_map(|i| Some(i.tree.as_ref()?.disk_bytes().saturating_sub(i.had))).sum();
    let Some(fs) = sys::statfs(dir) else { return Ok(()) };
    let free = fs.f_bavail * fs.f_bsize as u64;
    // btrfs, xfs and bcachefs share the blocks of a copy on the same drive. Network drives may not know their size.
    let shares = [0x9123_683E, 0x5846_5342, 0xCA45_1A4E].contains(&(fs.f_type as u64 & 0xFFFF_FFFF));
    let dev = |p: &Path| std::fs::symlink_metadata(p).map(|m| m.dev()).ok();
    if needed <= free || fs.f_blocks == 0 || shares && items.iter().all(|i| dev(&i.from) == dev(dir)) {
        return Ok(());
    }
    let size = crate::format::size;
    Err(io::Error::other(t!("There is not enough space: this needs {needed}, and {free} is free.", needed = size(needed), free = size(free))))
}

/// Failed parts as requests, one for each folder they go into.
fn regroup(pairs: &[(PathBuf, PathBuf)], moving: bool) -> Vec<Request> {
    let mut by_dir: Vec<(&Path, Vec<PathBuf>)> = vec![];
    for (from, to) in pairs {
        let dir = to.parent().unwrap_or(to);
        match by_dir.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, sources)) => sources.push(from.clone()),
            None => by_dir.push((dir, vec![from.clone()])),
        }
    }
    let request = |(to, sources): (&Path, Vec<PathBuf>)| {
        let to = to.to_path_buf();
        if moving { Request::Move { sources, to } } else { Request::Copy { sources, to } }
    };
    by_dir.into_iter().map(request).collect()
}

/// For names shown to people.
pub fn name_of(path: &Path) -> &OsStr {
    sys::name(path)
}
