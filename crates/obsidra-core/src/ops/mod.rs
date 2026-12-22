//! Changing files. `run` does a `Request` and blocks; a `Control` watches, pauses and cancels it from
//! another thread. Questions about conflicts all come first, so the work itself runs unattended.

mod copy;
pub mod info;
pub mod names;
pub(crate) mod sys;
#[cfg(test)]
mod tests;

use crate::{Cancel, Entry, trash};
use copy::{Cx, Tree};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use copy::TEMP;

/// A change to the disk the user asked for. Every one of them goes through the engine,
/// so every one has progress, conflicts and undo.
#[derive(Clone, Debug)]
pub enum Request {
    Copy { sources: Vec<PathBuf>, to: PathBuf },
    Move { sources: Vec<PathBuf>, to: PathBuf },
    Link { sources: Vec<PathBuf>, to: PathBuf },
    /// Copies next to the originals.
    Duplicate(Vec<PathBuf>),
    /// Old and new full paths.
    Rename(Vec<(PathBuf, PathBuf)>),
    NewFolder(PathBuf),
    NewFile { path: PathBuf, contents: Vec<u8> },
    Trash(Vec<PathBuf>),
    /// Paths inside a trash can, back to where they came from.
    Restore(Vec<PathBuf>),
    /// For good. The interface asks first.
    Delete(Vec<PathBuf>),
    EmptyTrash,
    /// Several requests as one job with one undo. With an answer, conflicts in that part are settled by it
    /// instead of asked about: the user has already seen and ticked them.
    Batch(Vec<(Request, Option<Answer>)>),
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
    current: Mutex<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub files: u64,
    pub files_total: u64,
    pub bytes: u64,
    pub bytes_total: u64,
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

    pub fn is_paused(&self) -> bool {
        self.0.paused.load(Relaxed)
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
#[derive(Clone, Debug)]
pub struct Conflict {
    pub new: Entry,
    pub old: Entry,
    pub moving: bool,
}

impl Conflict {
    pub fn can_merge(&self) -> bool {
        let real = |e: &Entry| e.is_dir() && !e.is_link;
        real(&self.new) && real(&self.old)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The old one goes to the trash when its drive has one.
    Replace,
    Skip,
    KeepBoth,
    /// Two folders become one; files with the same name are asked about again.
    Merge,
    Cancel,
}

#[derive(Clone, Copy, Debug)]
pub struct Choice {
    pub answer: Answer,
    /// Folders and files are remembered apart, so "merge all" never decides about a file.
    pub for_all: bool,
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub path: PathBuf,
    pub why: String,
    /// It could not be trashed because its drive has no trash; deleting it would work.
    pub no_trash: bool,
}

impl Failure {
    fn new(path: PathBuf, e: &io::Error) -> Self {
        Failure { path, why: explain(e), no_trash: trash::is_no_trash(e) }
    }
}

/// One finished step, precise enough to be turned around.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Moved { from: PathBuf, to: PathBuf },
    Made(PathBuf),
    Trashed { original: PathBuf, file: PathBuf },
    /// Folders emptied by a merge.
    RemovedDir { path: PathBuf, mode: u32 },
    MadeDir(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Undo {
    /// "Copy 3 items"
    pub label: String,
    /// In the order they happened.
    pub steps: Vec<Step>,
}

#[derive(Debug, Default)]
pub struct Report {
    /// The new paths, to be selected and scrolled to.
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
        Some(libc::EACCES | libc::EPERM) => "You do not have permission to do this here.",
        Some(libc::ENOSPC) => "The drive is full. Free some space and try again.",
        Some(libc::EDQUOT) => "Your disk quota is used up.",
        Some(libc::EROFS) => "This drive is read-only.",
        Some(libc::EFBIG) => "The file is too big for this drive. FAT32 drives take files up to 4 GB.",
        Some(libc::ENAMETOOLONG) => "The name is too long for this drive.",
        Some(libc::EINVAL | libc::EILSEQ) => "The drive does not accept this name.",
        Some(libc::ENOENT) => "It is no longer there.",
        Some(libc::EEXIST | libc::ENOTEMPTY) => "Something else with this name is already there.",
        Some(libc::EIO) => "The drive reported an error. It may be damaged or unplugged.",
        Some(libc::EBUSY | libc::ETXTBSY) => "It is being used by another program.",
        Some(libc::ENODEV | libc::ENOTCONN | libc::ESTALE | libc::EHOSTDOWN | libc::ETIMEDOUT) => "The connection to the drive was lost.",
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
        Request::Link { sources, to } => {
            job.each(sources, |job, source| {
                let source = trash::real(source)?;
                if !sys::exists(&source) {
                    return Err(ErrorKind::NotFound.into());
                }
                let mut target = to.canonicalize()?.join(sys::name(&source));
                if target == source {
                    let mut name = std::ffi::OsString::from("Link to ");
                    name.push(sys::name(&source));
                    target.set_file_name(name);
                }
                if sys::exists(&target) {
                    target = names::free(&target, source.is_dir(), false, |_| false);
                }
                std::os::unix::fs::symlink(&source, &target)?;
                job.made(target);
                Ok(())
            }, |left| Request::Link { sources: left, to: to.clone() });
        }
        Request::Rename(pairs) => job.rename(pairs),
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
        let path = match step {
            Step::Moved { to: p, .. } | Step::Made(p) | Step::MadeDir(p) | Step::Trashed { original: p, .. } | Step::RemovedDir { path: p, .. } => p,
        };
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
                    return Err(other("It is no longer in the trash."));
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
            Err(e) => report.failed.push(Failure::new(path.clone(), &e)),
        }
        ctl.advance(1, 0);
    }
    report.undo = (!steps.is_empty()).then(|| Undo { label: undo.label.clone(), steps });
    report
}

pub fn label(request: &Request) -> String {
    let what = |paths: &[PathBuf]| match paths {
        [one] => format!("\u{201c}{}\u{201d}", sys::name(one).to_string_lossy()),
        many => crate::format::count(many.len(), "item", "items"),
    };
    let one = |p: &PathBuf| what(std::slice::from_ref(p));
    match request {
        Request::Copy { sources, .. } => format!("Copy {}", what(sources)),
        Request::Move { sources, .. } => format!("Move {}", what(sources)),
        Request::Link { sources, .. } => format!("Link {}", what(sources)),
        Request::Duplicate(sources) => format!("Duplicate {}", what(sources)),
        Request::Rename(pairs) => format!("Rename {}", what(&pairs.iter().map(|p| p.0.clone()).collect::<Vec<_>>())),
        Request::NewFolder(path) | Request::NewFile { path, .. } => format!("Create {}", one(path)),
        Request::Trash(paths) => format!("Move {} to trash", what(paths)),
        Request::Restore(paths) => format!("Restore {}", what(paths)),
        Request::Delete(paths) => format!("Delete {}", what(paths)),
        Request::EmptyTrash => "Empty trash".into(),
        Request::Batch(_) => "Synchronise folders".into(),
    }
}

/// The home folder and everything above it never leave by accident.
fn guard(path: &Path) -> io::Result<()> {
    let path = trash::real(path)?;
    let home = std::env::var_os("HOME").and_then(|h| Path::new(&h).canonicalize().ok());
    if path.parent().is_none() || home.is_some_and(|h| h.starts_with(&path)) {
        return Err(other("This folder holds your home folder, so it stays where it is."));
    }
    Ok(())
}

/// Moves to a path that must be free, across drives when needed.
fn relocate(from: &Path, to: &Path, cx: &Cx) -> io::Result<()> {
    match sys::rename_new(from, to) {
        Err(e) if sys::is(&e, &[libc::EXDEV]) => {}
        done => return done,
    }
    let dir = to.parent().ok_or(ErrorKind::InvalidInput)?;
    let tree = copy::scan(from, cx, false)?;
    let temp = copy::temp_in(dir);
    copy_whole(from, &tree, &temp, cx)?;
    if let Err(e) = sys::rename_new(&temp, to) {
        copy::discard(&temp);
        return Err(e);
    }
    sys::sync_fs(dir)?;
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
        return Err(io::Error::other(format!("{}: {} The original was not touched.", rel.display(), explain(&e))));
    }
    Ok(())
}

/// One thing to copy or move, with all questions answered.
struct Item {
    from: PathBuf,
    to: PathBuf,
    replace: bool,
    tree: Option<Tree>,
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

    fn delete(&mut self, paths: &[PathBuf]) {
        self.each(paths, |job, path| {
            guard(path)?;
            if sys::is_mount_point(path) {
                return Err(other("This is a drive. Unmount it instead."));
            }
            let mut failed = copy::delete(path, &job.cx);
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
                None => self.fail(file, &other("The trash does not know where this came from. Move it out by hand.")),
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
                None if old.parent() != new.parent() => "A name can not contain \"/\"",
                None if !targets.insert(new.clone()) => "Another item in this rename gets the same name.",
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
                    let temp = copy::temp_in(old.parent().unwrap_or(old));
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
        let temps: Vec<_> = tied.iter().map(|(old, _)| copy::temp_in(old.parent().unwrap_or(old))).collect();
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
            Ok(_) => self.fail(to, &other("This is not a folder.")),
            Err(e) => self.fail(to, &e),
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
        // One reader on a spinning disk; more than eight gains nothing even on fast ones.
        let threads = if sys::is_rotational(&dir) || sys::is_rotational(first.from.parent().unwrap_or(&dir)) { 1 } else { std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) };
        // A pool of its own: a long copy must not hold up the listing of folders.
        let pool = match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
            Ok(pool) => pool,
            Err(e) => return self.fail(&dir, &io::Error::other(e)),
        };
        let cx = &self.cx;
        let done: io::Result<Vec<Outcome>> = pool.install(|| {
            items.par_iter_mut().try_for_each(|item| cx.measure(item, moving))?;
            has_room(&items, &dir)?;
            Ok(items.par_iter_mut().map(|item| cx.do_item(item, moving)).collect())
        });
        let mut done = match done {
            Ok(done) => done,
            Err(e) => {
                self.fail(&dir, &e);
                if !copy::is_cancelled(&e) {
                    self.report.retry.extend(regroup(&pairs, moving));
                }
                return;
            }
        };
        if done.iter().any(|o| o.copied) {
            self.cx.ctl.0.finishing.store(true, Relaxed);
            let synced = sys::sync_fs(&dir);
            for (item, out) in items.iter_mut().zip(&mut done).filter(|(_, o)| o.copied) {
                let made = out.made.clone().expect("a copied item has a place");
                let (gone, failed) = match &synced {
                    Ok(()) => copy::remove_moved(&item.from, item.tree.take().expect("it was copied")),
                    Err(e) => (false, vec![(PathBuf::new(), io::Error::other(format!("{} The original was kept.", explain(e))))]),
                };
                out.steps.push(if gone { Step::Moved { from: item.from.clone(), to: made } } else { Step::Made(made) });
                // Not worth a retry: the copy is there, and what is left is for a person to look at.
                failed.iter().for_each(|(rel, e)| self.fail(&copy::at(&item.from, rel), e));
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
            return Err(other("A folder can not be put inside itself."));
        }
        let mut replace = false;
        if self.claimed.contains(&to) {
            to = names::free(&to, st.is_dir(), false, |p| self.claimed.contains(p));
        } else if sys::exists(&to) {
            let gone = || io::Error::from(ErrorKind::NotFound);
            let conflict = Conflict { new: crate::list::entry_for(from).ok_or_else(gone)?, old: crate::list::entry_for(&to).ok_or_else(gone)?, moving };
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
                Answer::Replace if source.starts_with(&to) => return Err(other("The folder to replace contains this item.")),
                Answer::Replace => replace = true,
                Answer::Merge if !folders => return Err(other("Only two folders can be merged.")),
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
        items.push(Item { from: from.into(), to, replace, tree: None });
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
            Ok(tree) => {
                self.ctl.add_total(tree.count(), tree.bytes());
                item.tree = Some(tree);
                Ok(())
            }
            Err(e) if copy::is_cancelled(&e) => Err(e),
            // It comes up again, and is reported, when its turn comes.
            Err(_) => Ok(()),
        }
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
            self.ctl.add_total(tree.count(), tree.bytes());
            item.tree = Some(tree);
        }
        let tree = item.tree.as_mut().expect("scanned above");
        let temp = copy::temp_in(item.to.parent().ok_or(ErrorKind::InvalidInput)?);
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
        let held = if sys::exchange(ready, old)? {
            ready.to_path_buf()
        } else {
            let aside = copy::temp_in(old.parent().ok_or(ErrorKind::InvalidInput)?);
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
                } else {
                    sys::rename_new(old, ready)?;
                    sys::rename_new(&held, old)?;
                }
                if trash::is_no_trash(&e) {
                    return Err(other("This drive has no trash, so the folder that was there was kept. Merge them, or delete it first."));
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
    let needed: u64 = items.iter().filter_map(|i| i.tree.as_ref()).map(Tree::disk_bytes).sum();
    let Some(fs) = sys::statfs(dir) else { return Ok(()) };
    let free = fs.f_bavail * fs.f_bsize as u64;
    // btrfs, xfs and bcachefs share the blocks of a copy on the same drive. Network drives may not know their size.
    let shares = [0x9123_683E, 0x5846_5342, 0xCA45_1A4E].contains(&(fs.f_type as u64 & 0xFFFF_FFFF));
    let dev = |p: &Path| std::fs::symlink_metadata(p).map(|m| m.dev()).ok();
    if needed <= free || fs.f_blocks == 0 || shares && items.iter().all(|i| dev(&i.from) == dev(dir)) {
        return Ok(());
    }
    let size = crate::format::size;
    Err(io::Error::other(format!("There is not enough space: this needs {}, and {} is free.", size(needed), size(free))))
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
