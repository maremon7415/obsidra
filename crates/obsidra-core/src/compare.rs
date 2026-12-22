//! What differs between two folders, and what would make them the same.

use crate::ops::{Answer, Request, TEMP};
use crate::{Cancel, Entry, list};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// FAT keeps times in steps of two seconds.
const SLACK: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    OnlyLeft,
    OnlyRight,
    LeftNewer,
    RightNewer,
    /// Not the same, and nothing says which one is the later: a file against a folder, links, or a changed
    /// file with an unchanged date.
    Different,
}

/// One thing that is not the same on both sides. A folder that is missing on one side is one difference,
/// whatever is in it.
#[derive(Clone, Debug)]
pub struct Difference {
    /// From the compared folder down.
    pub path: PathBuf,
    pub left: Option<Entry>,
    pub right: Option<Entry>,
    pub state: State,
    /// Files and bytes in it, for a folder on one side only.
    pub files: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Comparison {
    pub found: Vec<Difference>,
    /// Files that are the same on both sides.
    pub same: usize,
    /// Folders that could not be read, and so were not compared.
    pub unread: Vec<PathBuf>,
}

/// Compares everything in the two folders by size and time, and with `contents` also byte by byte.
pub fn compare(left: &Path, right: &Path, hidden: bool, contents: bool, cancel: &Cancel) -> io::Result<Comparison> {
    let mut out = Comparison::default();
    let sides = (read(left, hidden)?, read(right, hidden)?);
    walk(sides, Path::new(""), (left, right), hidden, contents, cancel, &mut out)?;
    Ok(out)
}

type Names = BTreeMap<OsString, Entry>;

fn read(dir: &Path, hidden: bool) -> io::Result<Names> {
    Ok(list::list_dir(dir)?.into_iter().filter(|e| (hidden || !e.is_hidden()) && !e.name.as_encoded_bytes().starts_with(TEMP.as_bytes())).map(|e| (e.name.clone(), e)).collect())
}

fn stopped(cancel: &Cancel) -> io::Result<()> {
    if cancel.is_cancelled() { Err(io::ErrorKind::Interrupted.into()) } else { Ok(()) }
}

fn walk((left, mut right): (Names, Names), at: &Path, roots: (&Path, &Path), hidden: bool, contents: bool, cancel: &Cancel, out: &mut Comparison) -> io::Result<()> {
    let real = |e: &Entry| e.is_dir() && !e.is_link;
    let alone = |e: Entry, state: State| {
        let (mut files, mut bytes) = (1, e.size);
        if real(&e) {
            (files, bytes) = (0, 0);
            weigh(&e.path(), cancel, &mut files, &mut bytes);
        }
        let path = at.join(&e.name);
        let (left, right) = if state == State::OnlyLeft { (Some(e), None) } else { (None, Some(e)) };
        Difference { path, left, right, state, files, bytes }
    };
    for (name, l) in left {
        stopped(cancel)?;
        let Some(r) = right.remove(&name) else {
            out.found.push(alone(l, State::OnlyLeft));
            continue;
        };
        let path = at.join(&name);
        if real(&l) && real(&r) {
            match (read(&roots.0.join(&path), hidden), read(&roots.1.join(&path), hidden)) {
                (Ok(a), Ok(b)) => walk((a, b), &path, roots, hidden, contents, cancel, out)?,
                _ => out.unread.push(path),
            }
            continue;
        }
        match judge(&l, &r, contents, cancel)? {
            Some(state) => out.found.push(Difference { path, files: 1, bytes: 0, left: Some(l), right: Some(r), state }),
            None => out.same += 1,
        }
    }
    out.found.extend(right.into_values().map(|e| alone(e, State::OnlyRight)));
    stopped(cancel)
}

/// None when both are the same.
fn judge(l: &Entry, r: &Entry, contents: bool, cancel: &Cancel) -> io::Result<Option<State>> {
    if l.is_link || r.is_link {
        let same = l.is_link && r.is_link && std::fs::read_link(l.path()).ok() == std::fs::read_link(r.path()).ok();
        return Ok((!same).then_some(State::Different));
    }
    if l.kind != r.kind || l.kind == crate::Kind::Special {
        return Ok((l.kind != r.kind).then_some(State::Different));
    }
    let apart = l.modified - r.modified;
    let by_time = if apart.abs() <= SLACK { None } else if apart > 0 { Some(State::LeftNewer) } else { Some(State::RightNewer) };
    if l.size != r.size {
        return Ok(Some(by_time.unwrap_or(State::Different)));
    }
    if contents {
        // What can't be read can't be called the same.
        return match equal(&l.path(), &r.path(), cancel) {
            Ok(true) => Ok(None),
            Err(e) if cancel.is_cancelled() => Err(e),
            _ => Ok(Some(by_time.unwrap_or(State::Different))),
        };
    }
    Ok(by_time)
}

fn equal(a: &Path, b: &Path, cancel: &Cancel) -> io::Result<bool> {
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut x, mut y) = (vec![0; 1 << 17], vec![0; 1 << 17]);
    loop {
        stopped(cancel)?;
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        match b.read_exact(&mut y[..n]) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            done => done?,
        }
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

fn weigh(dir: &Path, cancel: &Cancel, files: &mut u64, bytes: &mut u64) {
    for e in list::list_dir(dir).unwrap_or_default() {
        if cancel.is_cancelled() {
            return;
        }
        if e.is_dir() && !e.is_link {
            weigh(&e.path(), cancel, files, bytes);
        } else {
            *files += 1;
            *bytes += if e.is_link { 0 } else { e.size };
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// The right side becomes like the left.
    ToRight,
    ToLeft,
    /// Each side gets what it lacks, and the newer of two versions wins.
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Act {
    Copy,
    Replace,
    /// To the trash.
    Remove,
    /// Nothing says which one to keep.
    Leave,
}

/// What would happen to one difference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub act: Act,
    /// The side that changes is the right one.
    pub right: bool,
    /// The version that would be replaced is the newer one.
    pub older_wins: bool,
}

impl Plan {
    /// Whether it is ticked before the user has said anything: never when something would be lost.
    pub fn is_safe(&self) -> bool {
        matches!(self.act, Act::Copy | Act::Replace) && !self.older_wins
    }
}

pub fn plan(state: State, way: Way) -> Plan {
    let make = |act, right, older_wins| Plan { act, right, older_wins };
    match (way, state) {
        (Way::ToRight, State::OnlyLeft) | (Way::Both, State::OnlyLeft) => make(Act::Copy, true, false),
        (Way::ToLeft, State::OnlyRight) | (Way::Both, State::OnlyRight) => make(Act::Copy, false, false),
        (Way::ToRight, State::OnlyRight) => make(Act::Remove, true, false),
        (Way::ToLeft, State::OnlyLeft) => make(Act::Remove, false, false),
        (Way::Both, State::LeftNewer) => make(Act::Replace, true, false),
        (Way::Both, State::RightNewer) => make(Act::Replace, false, false),
        (Way::Both, State::Different) => make(Act::Leave, true, false),
        (Way::ToRight, state) => make(Act::Replace, true, state == State::RightNewer),
        (Way::ToLeft, state) => make(Act::Replace, false, state == State::LeftNewer),
    }
}

/// The ticked plans as one job. Copies into one folder go together. A file that turns up after the preview was
/// made is asked about like any other conflict.
pub fn request(left: &Path, right: &Path, ticked: &[(&Path, Plan)]) -> Request {
    let mut copies: BTreeMap<(Act, PathBuf), Vec<PathBuf>> = BTreeMap::new();
    let mut gone = vec![];
    for (path, plan) in ticked {
        let (from, to) = if plan.right { (left, right) } else { (right, left) };
        match plan.act {
            Act::Remove => gone.push(to.join(path)),
            Act::Leave => {}
            act => copies.entry((act, to.join(path).parent().unwrap_or(to).into())).or_default().push(from.join(path)),
        }
    }
    let mut parts: Vec<_> = copies.into_iter().map(|((act, to), sources)| (Request::Copy { sources, to }, (act == Act::Replace).then_some(Answer::Replace))).collect();
    if !gone.is_empty() {
        parts.push((Request::Trash(gone), None));
    }
    Request::Batch(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn put(path: PathBuf, text: &str, ago: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(ago)).unwrap();
    }

    #[test]
    fn finds_every_kind_of_difference() {
        let t = tempfile::tempdir().unwrap();
        let (l, r) = (t.path().join("l"), t.path().join("r"));
        for side in [&l, &r] {
            put(side.join("same"), "x", 500);
            put(side.join("deep/er/same"), "x", 500);
        }
        put(l.join("only/a"), "12", 500);
        put(l.join("only/b/c"), "123", 500);
        put(r.join("deep/extra"), "x", 500);
        put(l.join("deep/new"), "long", 10);
        put(r.join("deep/new"), "x", 500);
        put(l.join("fat"), "x", 500);
        put(r.join("fat"), "x", 501);
        put(l.join("sly"), "abc", 500);
        put(r.join("sly"), "abd", 500);
        put(l.join("touched"), "abc", 900);
        put(r.join("touched"), "abc", 500);
        put(l.join("kind"), "", 500);
        std::fs::create_dir(r.join("kind")).unwrap();
        put(l.join(".secret"), "", 500);
        let run = |contents| {
            let c = compare(&l, &r, false, contents, &Cancel::default()).unwrap();
            c.found.iter().map(|d| (d.path.to_str().unwrap().to_owned(), d.state)).collect::<Vec<_>>()
        };
        let mut quick = run(false);
        quick.sort_by(|a, b| a.0.cmp(&b.0));
        use State::*;
        let s = |t: &str| t.to_owned();
        assert_eq!(quick, [(s("deep/extra"), OnlyRight), (s("deep/new"), LeftNewer), (s("kind"), Different), (s("only"), OnlyLeft), (s("touched"), RightNewer)]);
        let mut full = run(true);
        full.sort_by(|a, b| a.0.cmp(&b.0));
        // Looking inside finds the one with the old date, and forgives the one with only a new date.
        assert_eq!(full, [(s("deep/extra"), OnlyRight), (s("deep/new"), LeftNewer), (s("kind"), Different), (s("only"), OnlyLeft), (s("sly"), Different)]);
        let c = compare(&l, &r, true, false, &Cancel::default()).unwrap();
        assert!(c.found.iter().any(|d| d.path == Path::new(".secret")));
        let only = c.found.iter().find(|d| d.path == Path::new("only")).unwrap();
        assert_eq!((only.files, only.bytes, c.same), (2, 5, 4));
    }

    #[test]
    fn nothing_is_lost_without_a_tick() {
        use State::*;
        for state in [OnlyLeft, OnlyRight, LeftNewer, RightNewer, Different] {
            for way in [Way::ToRight, Way::ToLeft, Way::Both] {
                let p = plan(state, way);
                assert!(p.act != Act::Remove || (!p.is_safe() && way != Way::Both));
                assert!(!(p.older_wins && p.is_safe()));
            }
        }
        assert_eq!(plan(RightNewer, Way::ToRight), Plan { act: Act::Replace, right: true, older_wins: true });
    }

    #[test]
    fn synchronising_copies_and_replaces() {
        let t = tempfile::tempdir().unwrap();
        let (l, r) = (t.path().join("l"), t.path().join("r"));
        put(l.join("a/new"), "new", 10);
        put(r.join("a/new"), "old", 500);
        put(l.join("a/extra"), "x", 500);
        put(r.join("mine"), "x", 500);
        let c = compare(&l, &r, false, false, &Cancel::default()).unwrap();
        let plans: Vec<_> = c.found.iter().map(|d| (d.path.as_path(), plan(d.state, Way::Both))).filter(|p| p.1.act == Act::Copy).collect();
        let Request::Batch(parts) = request(&l, &r, &plans) else { panic!() };
        assert_eq!(parts.len(), 2);
        let job = request(&l, &r, &plans);
        let report = crate::ops::run(&job, &crate::ops::Control::default(), &|_| panic!("nothing to ask"));
        assert!(report.failed.is_empty());
        assert_eq!(report.undo.unwrap().label, "Synchronise folders");
        let left = compare(&l, &r, false, false, &Cancel::default()).unwrap();
        assert_eq!(left.found.iter().map(|d| d.state).collect::<Vec<_>>(), [State::LeftNewer]);
    }
}
