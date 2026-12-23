//! The jobs themselves, all relative to folders that `walk` holds open.

use obsidra_core::mark;
use crate::User;
use crate::walk::{Held, Place, Stat, is, locate, open_dir, other};
use obsidra_core::admin::{Event, Job, Stamp};
use obsidra_core::ops::info::Change;
use obsidra_core::ops::{self, Answer, Choice, Conflict, Control, Failure, Report, Request, Step, Undo, names};
use obsidra_core::{Entry, list};
use std::collections::HashMap;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Every level of a tree holds a folder open.
const DEEPEST: usize = 1000;

/// Folders the system can not live without. What is in them may be changed; they themselves may not.
const PILLARS: [&str; 28] = [
    "/", "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/lib32", "/lib64", "/opt", "/proc", "/root", "/run", "/sbin", "/srv", "/sys", "/tmp", "/usr", "/var",
    // Where /bin and /lib lead to on most systems now.
    "/usr/bin", "/usr/lib", "/usr/lib32", "/usr/lib64", "/usr/libexec", "/usr/local", "/usr/sbin", "/usr/share", "/var/lib",
];

type Ask<'a> = dyn Fn(&Conflict) -> Choice + 'a;

pub fn run(job: Job, user: &User, ctl: &Control, ask: &Ask, tell: &dyn Fn(Event)) -> Event {
    let refused = |e: io::Error| Event::Refused(words(&e));
    match job {
        Job::List(dir) => match rows(&dir) {
            Ok(all) => {
                all.chunks(500).for_each(|some| tell(Event::Rows(some.to_vec())));
                Event::Done(Report::default())
            }
            Err(e) => refused(e),
        },
        Job::Read { file, copy } => match lend(&file, &copy, user, ctl) {
            Ok(stamp) => {
                tell(Event::Stamp(stamp));
                Event::Done(Report::default())
            }
            Err(e) => refused(e),
        },
        Job::Write { copy, file, seen } => match take_back(&copy, &file, seen, user, ctl) {
            Ok(stamp) => {
                tell(Event::Stamp(stamp));
                Event::Done(Report { made: vec![file], ..Report::default() })
            }
            Err(e) => refused(e),
        },
        Job::Do(request) => {
            let mut work = Work { ctl, ask, answers: HashMap::new(), report: Report::default(), steps: vec![] };
            if let Err(e) = work.request(&request) {
                return refused(e);
            }
            work.finish(ops::label(&request))
        }
        Job::Change { paths, what } => {
            let mut work = Work { ctl, ask, answers: HashMap::new(), report: Report::default(), steps: vec![] };
            for path in &paths {
                work.one(path, |work| work.change(path, &what));
            }
            work.finish(format!("Change permissions of {}", ops::info::what_of(&paths)))
        }
        Job::Undo(undo) => {
            let mut work = Work { ctl, ask, answers: HashMap::new(), report: Report::default(), steps: vec![] };
            ctl.add_total(undo.steps.len() as u64, 0);
            for (at, step) in undo.steps.iter().enumerate().rev() {
                if ctl.check().is_err() {
                    work.report.cancelled = true;
                    work.report.left = Some(Undo { label: undo.label.clone(), steps: undo.steps[..=at].to_vec() });
                    break;
                }
                work.one(step.path(), |work| work.turn_around(step));
                ctl.advance(1, 0);
            }
            work.finish(undo.label)
        }
    }
}

fn words(e: &io::Error) -> String {
    if is(e, libc::EPERM) || is(e, libc::EACCES) {
        return mark!("Not even an administrator may do this here. The file may be locked against changes, or the drive may not accept this computer's administrator.").into();
    }
    ops::explain(e)
}

fn rows(dir: &Path) -> io::Result<Vec<Entry>> {
    let (held, real) = open_dir(dir)?;
    let mut all = list::list_dir(&held.path())?;
    let real: std::sync::Arc<Path> = real.into();
    all.iter_mut().for_each(|e| e.dir = real.clone());
    Ok(all)
}

/// Runs `f` with the rights of the user, so the kernel stops us where it would stop them.
fn as_user<T>(user: &User, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    // SAFETY: always succeeds.
    if unsafe { libc::geteuid() } != 0 {
        return f();
    }
    // The system calls themselves and not libc's functions: those would change every thread.
    let set = |call, id: u32| {
        // SAFETY: plain values; -1 leaves an id as it is.
        if unsafe { libc::syscall(call, -1i64, id as i64, -1i64) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    };
    // SAFETY: an empty list needs no memory. Root's further groups are not needed again in this process.
    if unsafe { libc::syscall(libc::SYS_setgroups, 0, std::ptr::null::<u32>()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    set(libc::SYS_setresgid, user.gid)?;
    if let Err(e) = set(libc::SYS_setresuid, user.uid) {
        set(libc::SYS_setresgid, 0)?;
        return Err(e);
    }
    let done = f();
    // Going on with half of the rights would be worse than stopping.
    if set(libc::SYS_setresuid, 0).and_then(|()| set(libc::SYS_setresgid, 0)).is_err() {
        std::process::exit(3);
    }
    done
}

/// A copy of `file` that belongs to the user, at a path that must be free.
fn lend(file: &Path, copy: &Path, user: &User, ctl: &Control) -> io::Result<Stamp> {
    let place = locate(file, true)?;
    if place.dir.is_kernels() {
        return Err(other(mark!("This is a setting of the kernel, not a file that can be edited.")));
    }
    let source = place.dir.read(&place.name)?;
    let stamp = Stamp::from(&source.metadata()?);
    ctl.add_total(1, stamp.size);
    let (target, at) = as_user(user, || {
        let at = locate(copy, false)?;
        Ok((at.dir.create(&at.name)?, at))
    })?;
    let done = ops::contents(&source, &target, ctl).and_then(|_| if Stamp::from(&source.metadata()?) == stamp { Ok(stamp) } else { Err(other(mark!("The file changed while it was being read. Try again."))) });
    if done.is_err() {
        let _ = as_user(user, || at.dir.remove(&at.name, false));
    }
    done
}

/// Puts an edited copy where `file` is, with everything but the contents as it was.
fn take_back(copy: &Path, file: &Path, seen: Stamp, user: &User, ctl: &Control) -> io::Result<Stamp> {
    let source = as_user(user, || {
        let at = locate(copy, false)?;
        at.dir.read(&at.name)
    })?;
    let place = locate(file, true)?;
    not_the_kernels(&place)?;
    let old = place.dir.read(&place.name)?;
    let st = old.metadata()?;
    let unchanged = |st: &std::fs::Metadata| if Stamp::from(st) == seen { Ok(()) } else { Err(other(mark!("The file was changed by someone else since you opened it, so your version was not saved over theirs."))) };
    unchanged(&st)?;
    if st.mode() & 0o6000 != 0 {
        return Err(other(mark!("This program runs with the rights of its owner. Changing it here would let anyone become that owner, so it was left alone.")));
    }
    if st.nlink() > 1 {
        return Err(other(mark!("This file has other names (hard links), and they would keep the old contents. Change it with a tool made for it.")));
    }
    ctl.add_total(1, source.metadata()?.len());
    let temp = temp_name();
    let new = place.dir.create(&temp)?;
    let done = (|| {
        ops::contents(&source, &new, ctl)?;
        std::os::unix::fs::fchown(&new, Some(st.uid()), Some(st.gid()))?;
        // Capabilities are the one thing that must not pass to new contents.
        copy_attributes(&old, &new, |name| name != c"security.capability")?;
        new.set_permissions(PermissionsExt::from_mode(st.mode() & 0o1777))?;
        ctl.finishing();
        new.sync_all()?;
        let now = place.dir.read(&place.name)?.metadata()?;
        unchanged(&now)?;
        place.dir.rename(&temp, &place.dir, &place.name, 0)
    })();
    if let Err(e) = done {
        let _ = place.dir.remove(&temp, false);
        return Err(e);
    }
    place.dir.sync();
    Ok(Stamp::from(&new.metadata()?))
}

/// Fails when something that matters (who may read it) can not be kept.
fn copy_attributes(from: &File, to: &File, keep: impl Fn(&CStr) -> bool) -> io::Result<()> {
    let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
    let read = |call: &dyn Fn(*mut libc::c_void, usize) -> isize| {
        let size = call(std::ptr::null_mut(), 0);
        let mut out = vec![0u8; size.max(0) as usize];
        let size = call(out.as_mut_ptr().cast(), out.len());
        out.truncate(size.max(0) as usize);
        out
    };
    // SAFETY: open descriptors, NUL-terminated names, and buffers as long as stated.
    let names = read(&|at, len| unsafe { libc::flistxattr(from, at.cast(), len) });
    for name in names.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let name = CString::new(name).expect("split at NUL");
        if !keep(&name) {
            continue;
        }
        // SAFETY: as above.
        let value = read(&|at, len| unsafe { libc::fgetxattr(from, name.as_ptr(), at, len) });
        // SAFETY: as above.
        let done = unsafe { libc::fsetxattr(to, name.as_ptr(), value.as_ptr().cast(), value.len(), 0) };
        if done < 0 && name.as_bytes().starts_with(b"system.posix_acl") {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn temp_name() -> OsString {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{}{:x}-{:x}.part", ops::TEMP, std::process::id(), NEXT.fetch_add(1, Relaxed)).into()
}

fn not_the_kernels(place: &Place) -> io::Result<()> {
    if place.dir.is_kernels() || ["/proc", "/sys", "/dev"].iter().any(|p| place.path.starts_with(p)) {
        return Err(other(mark!("This belongs to the running system and is not a place for files.")));
    }
    Ok(())
}

/// Whether the thing itself may be deleted, moved, replaced or given away.
fn may_go(place: &Place) -> io::Result<()> {
    not_the_kernels(place)?;
    if PILLARS.iter().any(|p| place.path == Path::new(p)) {
        return Err(other(mark!("The system can not run without this folder, so it stays as it is.")));
    }
    Ok(())
}

/// Who gets what is put into a folder.
#[derive(Clone, Copy)]
enum Owner {
    /// The folder's owner. In a folder of root nobody else may write to it either.
    Folder { uid: u32, gid: u32, mask: u32 },
    /// Whoever had it before: only for undo, which knows better.
    Same,
}

impl Owner {
    fn of(dir: &Stat) -> Self {
        let (uid, gid) = (dir.0.st_uid, dir.0.st_gid);
        match uid {
            0 => Owner::Folder { uid, gid: if dir.mode() & 0o2000 != 0 { gid } else { 0 }, mask: 0o755 },
            _ => Owner::Folder { uid, gid, mask: 0o777 },
        }
    }

    /// Owner, group and mode for something that is `st` now. Never set-user-id.
    fn wants(&self, st: &Stat) -> (u32, u32, u32) {
        let special = if st.is_dir() { 0o1000 } else { 0 };
        match *self {
            Owner::Folder { uid, gid, mask } => (uid, gid, st.mode() & (mask | special)),
            Owner::Same => (st.0.st_uid, st.0.st_gid, st.mode() & (0o777 | special)),
        }
    }
}

/// A name in a folder of someone else may be a second name for a file that is not theirs.
fn is_theirs(dir: &Stat, st: &Stat) -> io::Result<()> {
    if dir.is_roots() || st.is_dir() || st.0.st_nlink < 2 || st.0.st_uid == dir.0.st_uid {
        return Ok(());
    }
    Err(other(mark!("This is a second name (a hard link) for a file of someone else, so it was left alone.")))
}

struct Work<'a> {
    ctl: &'a Control,
    ask: &'a Ask<'a>,
    /// By "both are folders".
    answers: HashMap<bool, Answer>,
    report: Report,
    steps: Vec<Step>,
}

fn cancelled() -> io::Error {
    io::Error::from_raw_os_error(libc::ECANCELED)
}

/// From one open folder to another, with the paths people know them by.
struct Way<'a> {
    from: &'a Held,
    name: &'a OsStr,
    to: &'a Held,
    new: &'a OsStr,
    /// Where it will be in the end.
    at: PathBuf,
    owner: Owner,
}

impl Work<'_> {
    fn finish(mut self, label: String) -> Event {
        self.report.undo = (!self.steps.is_empty()).then_some(Undo { label, steps: self.steps });
        Event::Done(self.report)
    }

    fn fail(&mut self, path: &Path, e: &io::Error) {
        if is(e, libc::ECANCELED) {
            self.report.cancelled = true;
        } else {
            let mut failure = Failure::new(path.into(), e);
            failure.why = words(e);
            failure.denied = false;
            self.report.failed.push(failure);
        }
    }

    fn one(&mut self, path: &Path, go: impl FnOnce(&mut Self) -> io::Result<()>) {
        self.ctl.set_current(path);
        if self.report.cancelled {
            return;
        }
        if let Err(e) = self.ctl.check().and_then(|()| go(self)) {
            self.fail(path, &e);
        }
    }

    fn request(&mut self, request: &Request) -> io::Result<()> {
        match request {
            Request::Copy { sources, to } => self.transfer(sources, to, false),
            Request::Move { sources, to } => self.transfer(sources, to, true),
            Request::Duplicate(sources) => {
                for source in sources {
                    self.one(source, |w| w.transfer(std::slice::from_ref(source), source.parent().unwrap_or(source), false));
                }
                Ok(())
            }
            Request::Rename(pairs) => {
                self.ctl.add_total(pairs.len() as u64, 0);
                for (old, new) in pairs {
                    self.one(old, |w| w.rename(old, new));
                    self.ctl.advance(1, 0);
                }
                Ok(())
            }
            Request::NewFolder(path) => {
                self.one(path, |w| {
                    let place = w.fresh(path)?;
                    let made = place.dir.make_dir(&place.name)?;
                    let Owner::Folder { uid, gid, .. } = Owner::of(&place.dir.stat()?) else { unreachable!() };
                    made.give(uid, gid, Some(0o755))?;
                    w.report.made.push(place.path.clone());
                    w.steps.push(Step::MadeDir(place.path));
                    Ok(())
                });
                Ok(())
            }
            Request::NewFile { path, contents } => {
                self.one(path, |w| {
                    let place = w.fresh(path)?;
                    let mut file = place.dir.create(&place.name)?;
                    let Owner::Folder { uid, gid, .. } = Owner::of(&place.dir.stat()?) else { unreachable!() };
                    let done = file.write_all(contents).and_then(|()| std::os::unix::fs::fchown(&file, Some(uid), Some(gid))).and_then(|()| file.set_permissions(PermissionsExt::from_mode(0o644)));
                    if let Err(e) = done {
                        let _ = place.dir.remove(&place.name, false);
                        return Err(e);
                    }
                    w.report.made.push(place.path.clone());
                    w.steps.push(Step::Made(place.path));
                    Ok(())
                });
                Ok(())
            }
            Request::Delete(paths) => {
                for path in paths {
                    self.one(path, |w| {
                        let place = locate(path, false)?;
                        may_go(&place)?;
                        w.delete(&place.dir, &place.name, &place.path)
                    });
                }
                Ok(())
            }
            _ => Err(other(mark!("This can not be done as administrator."))),
        }
    }

    /// A name for something new.
    fn fresh(&self, path: &Path) -> io::Result<Place> {
        let place = locate(path, false)?;
        not_the_kernels(&place)?;
        match names::problem(&place.name) {
            Some(problem) => Err(other(problem)),
            None => Ok(place),
        }
    }

    fn rename(&mut self, old: &Path, new: &Path) -> io::Result<()> {
        if old.parent() != new.parent() {
            return Err(other(mark!("A name can not contain \"/\"")));
        }
        let place = locate(old, false)?;
        may_go(&place)?;
        let name = new.file_name().unwrap_or_default();
        if let Some(problem) = names::problem(name) {
            return Err(other(problem));
        }
        place.dir.rename(&place.name, &place.dir, name, libc::RENAME_NOREPLACE)?;
        let to = place.path.with_file_name(name);
        self.report.made.push(to.clone());
        self.steps.push(Step::Moved { from: place.path, to });
        Ok(())
    }

    fn transfer(&mut self, sources: &[PathBuf], to: &Path, moving: bool) -> io::Result<()> {
        let (dir, at) = open_dir(to)?;
        for source in sources {
            self.one(source, |w| {
                let place = locate(source, false)?;
                let target = Place { dir: dir.enter(OsStr::new("."))?, name: place.name.clone(), path: at.join(&place.name) };
                not_the_kernels(&target)?;
                w.put(place, target, moving)
            });
        }
        Ok(())
    }

    /// Decides about one item, asks when something is in its place, and does it.
    fn put(&mut self, from: Place, mut to: Place, moving: bool) -> io::Result<()> {
        if moving {
            may_go(&from)?;
        }
        let st = from.dir.stat_at(&from.name)?;
        if st.is_dir() && to.path.starts_with(&from.path) && to.path != from.path {
            return Err(other(mark!("A folder can not be put inside itself.")));
        }
        let mut replace = false;
        if let Some(there) = to.dir.find(&to.name)? {
            let folders = st.is_dir() && there.is_dir();
            if there.id() == st.id() && (st.is_dir() || st.0.st_nlink == 1 || to.path == from.path) {
                if moving {
                    return Ok(());
                }
                to = free(to, st.is_dir(), true);
            } else {
                match self.question(&from, &to, folders, moving)? {
                    Answer::Cancel => return Err(cancelled()),
                    Answer::Skip => {
                        self.report.skipped += 1;
                        return Ok(());
                    }
                    Answer::KeepBoth => to = free(to, st.is_dir(), false),
                    Answer::Replace if from.path.starts_with(&to.path) => return Err(other(mark!("The folder to replace contains this item."))),
                    Answer::Replace => {
                        may_go(&to)?;
                        replace = true;
                    }
                    Answer::Merge if !folders => return Err(other(mark!("Only two folders can be merged."))),
                    Answer::Merge => return self.merge(from, to, moving),
                }
            }
        }
        let owner = Owner::of(&to.dir.stat()?);
        self.size_up(&from.dir, &from.name, 0);
        let before = self.steps.len();
        if moving {
            let done = self.shift(&from, &mut to, &st, replace, owner);
            if let Err(e) = done {
                self.steps.truncate(before);
                return Err(e);
            }
        } else {
            let temp = temp_name();
            let failed = self.report.failed.len();
            let way = Way { from: &from.dir, name: &from.name, to: &to.dir, new: &temp, at: to.path.clone(), owner };
            let done = self.copy(&way, false, 0).and_then(|()| self.place(&to.dir, &temp, &mut to.name, &mut to.path, replace, st.is_dir()));
            if let Err(e) = done {
                let _ = self.remove(&to.dir, &temp, &to.path, 0, &Control::default());
                self.report.failed.truncate(failed);
                return Err(e);
            }
            self.steps.truncate(before);
            self.steps.push(Step::Made(to.path.clone()));
        }
        if replace {
            // What was there is gone, so going back half way would only lose the new one too.
            self.steps.truncate(before);
        }
        to.dir.sync();
        self.report.made.push(to.path);
        Ok(())
    }

    fn question(&mut self, from: &Place, to: &Place, folders: bool, moving: bool) -> io::Result<Answer> {
        if let Some(&answer) = self.answers.get(&folders) {
            return Ok(answer);
        }
        let entry = |p: &Place| {
            // Looked up in the open folder, shown under the path people know.
            let mut entry = list::entry_for(&p.dir.path().join(&p.name)).ok_or(ErrorKind::NotFound)?;
            entry.dir = p.path.parent().unwrap_or(&p.path).into();
            io::Result::Ok(entry)
        };
        let choice = (self.ask)(&Conflict { new: entry(from)?, old: entry(to)?, moving, packed: false });
        if choice.for_all {
            self.answers.insert(folders, choice.answer);
        }
        Ok(choice.answer)
    }

    fn merge(&mut self, from: Place, to: Place, moving: bool) -> io::Result<()> {
        let (source, target) = (from.dir.enter(&from.name)?, to.dir.enter(&to.name)?);
        let mode = source.stat()?.mode();
        let mut all = source.names()?;
        all.sort();
        for name in all {
            let path = from.path.join(&name);
            self.one(&path.clone(), |w| {
                let from = Place { dir: source.enter(OsStr::new("."))?, name: name.clone(), path };
                let to = Place { dir: target.enter(OsStr::new("."))?, path: to.path.join(&name), name };
                w.put(from, to, moving)
            });
        }
        // Still in use when something in it was skipped or failed.
        if moving && !self.report.cancelled && from.dir.remove(&from.name, true).is_ok() {
            self.steps.push(Step::RemovedDir { path: from.path, mode });
        }
        Ok(())
    }

    /// Only for the progress bar, so errors do not matter.
    fn size_up(&self, dir: &Held, name: &OsStr, depth: usize) {
        let Ok(st) = dir.stat_at(name) else { return };
        self.ctl.add_total(1, if st.is_file() { st.0.st_size as u64 } else { 0 });
        if st.is_dir() && depth < DEEPEST && self.ctl.check().is_ok()
            && let Ok(inside) = dir.enter(name)
        {
            inside.names().unwrap_or_default().iter().for_each(|n| self.size_up(&inside, n, depth + 1));
        }
    }

    /// Gives a finished copy its name.
    fn place(&mut self, dir: &Held, temp: &OsStr, name: &mut OsString, path: &mut PathBuf, replace: bool, is_dir: bool) -> io::Result<()> {
        if replace {
            return self.exchange(dir, temp, dir, name, path);
        }
        loop {
            match dir.rename(temp, dir, name, libc::RENAME_NOREPLACE) {
                // It appeared after the question. Keeping both is always safe.
                Err(e) if is(&e, libc::EEXIST) => {
                    *path = names::free(path, is_dir, false, |p| dir.find(p.file_name().unwrap_or_default()).is_ok_and(|f| f.is_some()));
                    *name = path.file_name().expect("a free name").to_owned();
                }
                done => return done,
            }
        }
    }

    /// Puts `new` in the place of `name`, and deletes what was there once that worked.
    fn exchange(&mut self, from: &Held, new: &OsStr, dir: &Held, name: &OsStr, path: &Path) -> io::Result<()> {
        let quiet = Control::default();
        match from.rename(new, dir, name, libc::RENAME_EXCHANGE) {
            Ok(()) => self.remove(from, new, path, 0, &quiet),
            Err(e) if is(&e, libc::EXDEV) => Err(e),
            Err(_) => {
                let aside = temp_name();
                dir.rename(name, dir, &aside, libc::RENAME_NOREPLACE)?;
                if let Err(e) = from.rename(new, dir, name, libc::RENAME_NOREPLACE) {
                    dir.rename(&aside, dir, name, libc::RENAME_NOREPLACE)?;
                    return Err(e);
                }
                self.remove(dir, &aside, path, 0, &quiet)
            }
        }
    }

    /// A move: a new name on the same drive, or a copy after which the original goes.
    fn shift(&mut self, from: &Place, to: &mut Place, st: &Stat, replace: bool, owner: Owner) -> io::Result<()> {
        let (was, now) = (from.dir.stat()?, to.dir.stat()?);
        let done = if replace {
            self.exchange(&from.dir, &from.name, &to.dir, &to.name, &to.path)
        } else {
            loop {
                match from.dir.rename(&from.name, &to.dir, &to.name, libc::RENAME_NOREPLACE) {
                    Err(e) if is(&e, libc::EEXIST) => {
                        let next = free(Place { dir: to.dir.enter(OsStr::new("."))?, name: to.name.clone(), path: to.path.clone() }, st.is_dir(), false);
                        *to = next;
                    }
                    done => break done,
                }
            }
        };
        match done {
            Ok(()) => {
                self.steps.push(Step::Moved { from: from.path.clone(), to: to.path.clone() });
                self.ctl.advance(1, 0);
                // Between two folders of the same owner nothing changes hands.
                if (was.0.st_uid, was.is_roots()) != (now.0.st_uid, now.is_roots()) && matches!(owner, Owner::Folder { .. }) {
                    self.hand_over(&was, &to.dir, &to.name, &to.path, owner, Some(st), 0);
                }
                Ok(())
            }
            Err(e) if is(&e, libc::EXDEV) => {
                let temp = temp_name();
                self.steps.push(Step::Moved { from: from.path.clone(), to: to.path.clone() });
                let way = Way { from: &from.dir, name: &from.name, to: &to.dir, new: &temp, at: to.path.clone(), owner };
                let seen = self.copy(&way, true, 0).and_then(|()| {
                    self.ctl.finishing();
                    to.dir.sync();
                    self.place(&to.dir, &temp, &mut to.name, &mut to.path, replace, st.is_dir())
                });
                if let Err(e) = seen {
                    let _ = self.remove(&to.dir, &temp, &to.path, 0, &Control::default());
                    return Err(e);
                }
                self.remove(&from.dir, &from.name, &from.path, 0, &Control::default())
            }
            Err(e) => Err(e),
        }
    }

    /// Everything moved into a folder belongs to its owner from now on. That owner can exchange what lies
    /// there, so it is `moved` or nothing.
    #[allow(clippy::too_many_arguments)]
    fn hand_over(&mut self, was: &Stat, dir: &Held, name: &OsStr, path: &Path, owner: Owner, moved: Option<&Stat>, depth: usize) {
        let done = (|| {
            let held = dir.hold(name)?;
            let st = held.stat()?;
            if moved.is_some_and(|m| m.id() != st.id()) {
                return Err(other(mark!("Someone else is changing this folder at the same time.")));
            }
            if depth > DEEPEST {
                return Err(other(mark!("The folders are nested too deeply.")));
            }
            if st.is_dir() {
                let inside = dir.enter(name)?;
                let here = inside.stat()?;
                if here.id() != st.id() {
                    return Err(other(mark!("Someone else is changing this folder at the same time.")));
                }
                if inside.mount() != dir.mount() {
                    return Err(other(mark!("Another drive is mounted here, so it was left alone.")));
                }
                for name in inside.names()? {
                    self.hand_over(&here, &inside, &name, &path.join(&name), owner, None, depth + 1);
                }
            }
            is_theirs(was, &st)?;
            let (uid, gid, mode) = owner.wants(&st);
            if (uid, gid, mode) != (st.0.st_uid, st.0.st_gid, st.mode()) {
                held.give(uid, gid, (!st.is_link()).then_some(mode))?;
                self.steps.push(Step::Access { path: path.into(), mode: st.mode(), uid: st.0.st_uid, gid: st.0.st_gid });
            }
            Ok(())
        })();
        if let Err(e) = done {
            self.fail(path, &e);
        }
    }

    /// `whole`: the original goes away afterwards, so the first problem ends it.
    fn copy(&mut self, way: &Way, whole: bool, depth: usize) -> io::Result<()> {
        self.ctl.check()?;
        self.ctl.set_current(&way.at);
        if depth > DEEPEST {
            return Err(other(mark!("The folders are nested too deeply.")));
        }
        let st = way.from.stat_at(way.name)?;
        let (uid, gid, mode) = way.owner.wants(&st);
        if whole && (uid, gid, mode) != (st.0.st_uid, st.0.st_gid, st.mode()) {
            self.steps.push(Step::Access { path: way.at.clone(), mode: st.mode(), uid: st.0.st_uid, gid: st.0.st_gid });
        }
        if st.is_link() {
            way.to.make_link(way.new, &way.from.read_link(way.name)?)?;
            let made = way.to.hold(way.new)?;
            // Only a link can not be worth anything to who may have put something else here just now.
            if !made.stat()?.is_link() {
                return Err(other(mark!("Someone else is changing this folder at the same time.")));
            }
            made.give(uid, gid, None)?;
        } else if st.is_file() {
            let source = way.from.read(way.name)?;
            let seen = Stamp::from(&source.metadata()?);
            let target = way.to.create(way.new)?;
            ops::contents(&source, &target, self.ctl)?;
            if Stamp::from(&source.metadata()?) != seen {
                return Err(other(mark!("This file changed while it was being copied.")));
            }
            copy_attributes(&source, &target, |name| name.to_bytes().starts_with(b"user."))?;
            std::os::unix::fs::fchown(&target, Some(uid), Some(gid))?;
            // With an access list the group's bits only say what the list allows at most.
            target.set_permissions(PermissionsExt::from_mode(if has_list(&source) { mode & !0o070 } else { mode }))?;
        } else if st.is_dir() {
            let source = way.from.enter(way.name)?;
            if source.mount() != way.from.mount() {
                return Err(other(mark!("Another drive is mounted here. Copy it on its own.")));
            }
            let target = way.to.make_dir(way.new)?;
            for name in source.names()? {
                let inner = Way { from: &source, name: &name, to: &target, new: &name, at: way.at.join(&name), owner: way.owner };
                match self.copy(&inner, whole, depth + 1) {
                    Err(e) if !whole && !is(&e, libc::ECANCELED) && !is(&e, libc::ENOSPC) && !is(&e, libc::EDQUOT) => {
                        let _ = target.remove(&name, false);
                        self.fail(&way.at.join(&name), &e);
                    }
                    done => done?,
                }
            }
            target.give(uid, gid, Some(mode))?;
        } else {
            return Err(other(mark!("This is a socket, a pipe or a device, which can not be copied.")));
        }
        let _ = way.to.set_times(way.new, &st);
        self.ctl.advance(1, 0);
        Ok(())
    }

    fn delete(&mut self, dir: &Held, name: &OsStr, path: &Path) -> io::Result<()> {
        self.size_up(dir, name, 0);
        self.remove(dir, name, path, 0, self.ctl)
    }

    /// Links are removed, never followed; other drives are left alone.
    fn remove(&mut self, dir: &Held, name: &OsStr, path: &Path, depth: usize, ctl: &Control) -> io::Result<()> {
        ctl.check()?;
        ctl.set_current(path);
        let st = dir.stat_at(name)?;
        if st.is_dir() {
            if depth > DEEPEST {
                return Err(other(mark!("The folders are nested too deeply.")));
            }
            let inside = dir.enter(name)?;
            if inside.mount() != dir.mount() {
                return Err(other(mark!("A drive is mounted here. Unmount it first.")));
            }
            let mut last = None;
            for name in inside.names()? {
                match self.remove(&inside, &name, &path.join(&name), depth + 1, ctl) {
                    Err(e) if is(&e, libc::ECANCELED) => return Err(e),
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => last = Some(e),
                    Ok(()) => {}
                }
            }
            if let Some(e) = last {
                return Err(e);
            }
        }
        dir.remove(name, st.is_dir())?;
        ctl.advance(1, 0);
        Ok(())
    }

    fn change(&mut self, path: &Path, what: &Change) -> io::Result<()> {
        // What was picked means the target of a link.
        let place = locate(path, true)?;
        if PILLARS.iter().any(|p| place.path == Path::new(p)) {
            return Err(other(mark!("The system relies on the permissions of this folder, so they stay as they are.")));
        }
        not_the_kernels(&place)?;
        let whole = [what.rule].into_iter().chain(what.inside.into_iter().flat_map(|(a, b)| [a, b]));
        if whole.into_iter().any(|r| r.set & 0o4000 != 0) {
            return Err(other(mark!("Obsidra does not make programs that run with the rights of their owner.")));
        }
        self.change_at(&place.dir, &place.name, &place.path, what, 0);
        Ok(())
    }

    fn change_at(&mut self, dir: &Held, name: &OsStr, path: &Path, what: &Change, depth: usize) {
        self.ctl.add_total(1, 0);
        self.ctl.set_current(path);
        let done = (|| {
            self.ctl.check()?;
            let held = dir.hold(name)?;
            let st = held.stat()?;
            if let (true, Some(_)) = (st.is_dir(), what.inside) {
                let inside = dir.enter(name)?;
                if depth > DEEPEST {
                    return Err(other(mark!("The folders are nested too deeply.")));
                }
                if depth > 0 && inside.mount() != dir.mount() {
                    return Err(other(mark!("Another drive is mounted here, so it was left alone.")));
                }
                // Children first: a folder may lose the right to be entered.
                for name in inside.names()? {
                    self.change_at(&inside, &name, &path.join(&name), what, depth + 1);
                }
            }
            is_theirs(&dir.stat()?, &st)?;
            let rule = match what.inside {
                Some((dirs, files)) if depth > 0 => if st.is_dir() { dirs } else { files },
                _ => what.rule,
            };
            // Neither a new owner nor new bits on a file that runs as someone.
            let mode = rule.on(st.mode()) & if st.is_dir() { 0o7777 } else { 0o1777 };
            let (uid, gid) = (what.uid.unwrap_or(st.0.st_uid), what.gid.unwrap_or(st.0.st_gid));
            if (uid, gid) != (st.0.st_uid, st.0.st_gid) || !st.is_link() && mode != st.mode() {
                held.give(uid, gid, (!st.is_link()).then_some(mode))?;
                self.steps.push(Step::Access { path: path.into(), mode: st.mode(), uid: st.0.st_uid, gid: st.0.st_gid });
            }
            Ok(())
        })();
        if let Err(e) = done {
            self.fail(path, &e);
        }
        self.ctl.advance(1, 0);
    }

    fn turn_around(&mut self, step: &Step) -> io::Result<()> {
        match step {
            Step::Moved { from, to } => {
                let (now, mut back) = (locate(to, false)?, locate(from, false)?);
                may_go(&now)?;
                not_the_kernels(&back)?;
                if back.dir.find(&back.name)?.is_some() {
                    return Err(io::Error::from_raw_os_error(libc::EEXIST));
                }
                let st = now.dir.stat_at(&now.name)?;
                self.shift(&now, &mut back, &st, false, Owner::Same)?;
                self.report.made.push(back.path);
            }
            // The original of a copy is still there. The app asks before it gets here.
            Step::Made(path) => {
                let place = locate(path, false)?;
                may_go(&place)?;
                self.delete(&place.dir, &place.name, &place.path)?;
            }
            Step::MadeDir(path) => {
                let place = locate(path, false)?;
                may_go(&place)?;
                let mode = place.dir.stat_at(&place.name)?.mode();
                place.dir.remove(&place.name, true)?;
                self.steps.push(Step::RemovedDir { path: place.path, mode });
            }
            Step::RemovedDir { path, mode } => {
                let place = self.fresh(path)?;
                let made = place.dir.make_dir(&place.name)?;
                let Owner::Folder { uid, gid, .. } = Owner::of(&place.dir.stat()?) else { unreachable!() };
                made.give(uid, gid, Some(mode & 0o1777))?;
                self.steps.push(Step::MadeDir(place.path));
            }
            Step::Access { path, mode, uid, gid } => {
                let place = locate(path, false)?;
                not_the_kernels(&place)?;
                let held = place.dir.hold(&place.name)?;
                let st = held.stat()?;
                is_theirs(&place.dir.stat()?, &st)?;
                let mode = mode & if st.is_dir() { 0o7777 } else { 0o1777 };
                held.give(*uid, *gid, (!st.is_link()).then_some(mode))?;
                self.steps.push(Step::Access { path: place.path, mode: st.mode(), uid: st.0.st_uid, gid: st.0.st_gid });
            }
            Step::Trashed { .. } | Step::Acl { .. } | Step::Dates { .. } | Step::Led { .. } => return Err(other(mark!("This can not be undone as administrator."))),
        }
        Ok(())
    }
}

fn has_list(file: &File) -> bool {
    // SAFETY: an open descriptor and a NUL-terminated name; no buffer, only the size is asked for.
    unsafe { libc::fgetxattr(file.as_raw_fd(), c"system.posix_acl_access".as_ptr(), std::ptr::null_mut(), 0) > 0 }
}

fn free(mut place: Place, is_dir: bool, copy: bool) -> Place {
    place.path = names::free(&place.path, is_dir, copy, |p| place.dir.find(p.file_name().unwrap_or_default()).is_ok_and(|f| f.is_some()));
    place.name = place.path.file_name().expect("a free name").to_owned();
    place
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only asks the guard. No job is run on these paths: a mistake in the guard must fail the test and
    /// not take the computer along.
    #[test]
    fn the_guard_knows_what_stays() {
        let guard = |path: &str| locate(Path::new(path), false).and_then(|place| may_go(&place));
        for path in ["/", "/usr", "/usr/bin", "/usr/lib", "/etc", "/home", "/proc", "/sys", "/dev", "/proc/self", "/sys/kernel", "/dev/null"] {
            assert!(guard(path).is_err(), "{path}");
        }
        for path in ["f", "./f", "/tmp/../etc/hostname", ""] {
            assert!(guard(path).is_err(), "{path}");
        }
        assert!(guard("/etc/hostname").is_ok());
    }

    #[test]
    fn only_what_was_moved_changes_hands() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["moved", "swapped"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let (held, at) = open_dir(&dir.path().canonicalize().unwrap()).unwrap();
        let (was, moved) = (held.stat().unwrap(), held.stat_at("moved".as_ref()).unwrap());
        let ctl = Control::default();
        let ask = |_: &Conflict| -> Choice { unreachable!() };
        let mut work = Work { ctl: &ctl, ask: &ask, answers: HashMap::new(), report: Report::default(), steps: vec![] };
        let owner = Owner::Folder { uid: was.0.st_uid, gid: was.0.st_gid, mask: 0o700 };
        work.hand_over(&was, &held, "swapped".as_ref(), &at.join("swapped"), owner, Some(&moved), 0);
        assert!(work.report.failed.len() == 1 && work.steps.is_empty());
        work.hand_over(&was, &held, "moved".as_ref(), &at.join("moved"), owner, Some(&moved), 0);
        assert!(work.report.failed.len() == 1 && work.steps.len() == 1);
    }
}
