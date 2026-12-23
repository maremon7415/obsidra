//! What a file or folder was like before: in the snapshots of its drive, and in its git repository.
//!
//! Reads only. Snapshots of btrfs (snapper, Timeshift) and ZFS are plain folders; git hands out the
//! contents as they were saved, without running a filter.

use crate::t;
use crate::ops::{self, Control, Request, Step, copy, names, sys};
use crate::{Cancel, archive, child, git};
use anyhow::{Context, Result, bail};
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum From {
    /// The file or folder in a snapshot, and when that was taken.
    Snapshot { path: PathBuf, taken: Option<i64> },
    Git { root: PathBuf, blob: String, who: String, subject: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// Seconds since 1970: when a file was changed, when a folder was photographed.
    pub when: i64,
    pub size: Option<u64>,
    pub from: From,
}

#[derive(Debug, Default)]
pub struct Found {
    /// The newest first. What is the same as now is left out.
    pub versions: Vec<Version>,
    /// A folder with snapshots that only the administrator can read.
    pub closed: Option<PathBuf>,
}

/// More than a person looks through.
const MOST: usize = 500;
/// The biggest file that is taken out of git, which passes through memory.
const BIGGEST: u64 = 256 << 20;

pub fn find(path: &Path, cancel: &Cancel) -> Found {
    let mut timeshift: Vec<PathBuf> = ["/timeshift", "/timeshift-btrfs", "/run/timeshift/backup/timeshift", "/run/timeshift/backup/timeshift-btrfs"].map(Into::into).into();
    // Newer ones mount the drive below their process number, while their window is open.
    for dir in std::fs::read_dir("/run/timeshift").into_iter().flatten().flatten() {
        timeshift.extend(["backup/timeshift", "backup/timeshift-btrfs"].map(|p| dir.path().join(p)));
    }
    find_in(path, &timeshift, cancel)
}

fn find_in(path: &Path, timeshift: &[PathBuf], cancel: &Cancel) -> Found {
    let mut found = Found::default();
    let Some((path, now)) = path.canonicalize().ok().and_then(|p| Some((p.clone(), p.symlink_metadata().ok()?))) else { return found };
    let mut add = |at: PathBuf, root: &Path, taken: Option<i64>| {
        let Ok(then) = at.symlink_metadata() else { return };
        // A link on the way could lead out of the snapshot, back to what is there now.
        let real = || Some(at.canonicalize().ok()?.starts_with(root.canonicalize().ok()?));
        if then.file_type() != now.file_type() || real() != Some(true) {
            return;
        }
        if now.is_file() {
            let key = |m: &std::fs::Metadata| (m.mtime(), m.mtime_nsec(), m.len());
            if key(&then) == key(&now) || found.versions.iter().any(|v| v.when == then.mtime() && v.size == Some(then.len())) {
                return;
            }
            found.versions.push(Version { when: then.mtime(), size: Some(then.len()), from: From::Snapshot { path: at, taken } });
        } else if let Some(when) = taken {
            found.versions.push(Version { when, size: None, from: From::Snapshot { path: at, taken } });
        }
    };
    let mut closed = None;
    for top in path.ancestors() {
        // Snapshots end where another drive or subvolume begins.
        if cancel.is_cancelled() || !top.symlink_metadata().is_ok_and(|m| m.dev() == now.dev()) {
            break;
        }
        let Ok(inside) = path.strip_prefix(top) else { break };
        let mut list = |dir: PathBuf| match inside_of(&dir) {
            Ok(all) => all,
            Err(e) => {
                if e.kind() == ErrorKind::PermissionDenied && closed.is_none() {
                    closed = Some(dir);
                }
                vec![]
            }
        };
        for one in list(top.join(".snapshots")) {
            let root = one.join("snapshot");
            let taken = std::fs::read_to_string(one.join("info.xml")).ok().and_then(|x| time(x.split_once("<date>")?.1, true));
            add(root.join(inside), &root, taken.or_else(|| Some(one.symlink_metadata().ok()?.mtime())));
        }
        for root in list(top.join(".zfs/snapshot")) {
            let taken = named(&root).or_else(|| Some(root.metadata().ok()?.mtime()));
            add(root.join(inside), &root, taken);
        }
    }
    for one in timeshift.iter().flat_map(|t| inside_of(&t.join("snapshots")).unwrap_or_default()) {
        let taken = named(&one);
        let whole = path.strip_prefix("/").unwrap_or(&path);
        for (root, inside) in [("localhost", Some(whole)), ("@", Some(whole)), ("@home", path.strip_prefix("/home").ok())] {
            if let Some(inside) = inside {
                add(one.join(root).join(inside), &one.join(root), taken);
            }
        }
    }
    found.closed = closed;
    if now.is_file() {
        found.versions.extend(commits(&path, now.len(), cancel).unwrap_or_default());
    }
    found.versions.sort_by_key(|v| std::cmp::Reverse(v.when));
    found.versions.truncate(MOST);
    found
}

/// What is in a folder with snapshots, the newest names first.
fn inside_of(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut all: Vec<_> = std::fs::read_dir(dir)?.take(5000).flatten().map(|e| e.path()).collect();
    all.sort();
    all.reverse();
    Ok(all)
}

/// The date in the name of a snapshot: "2026-12-01_10-00-01", "autosnap_2026-12-01_10:00:01_daily".
fn named(path: &Path) -> Option<i64> {
    let name = path.file_name()?.to_str()?;
    name.char_indices().filter(|(_, c)| c.is_ascii_digit()).find_map(|(at, _)| time(&name[at..], false))
}

/// Reads "2026-12-01 10:00:01" and the like; the time may be missing or without separators.
fn time(text: &str, utc: bool) -> Option<i64> {
    let bytes = text.as_bytes();
    let number = |from: usize, len: usize| bytes.get(from..from + len).filter(|b| b.iter().all(u8::is_ascii_digit)).and_then(|b| std::str::from_utf8(b).ok()?.parse::<i32>().ok());
    let (year, month, day) = (number(0, 4)?, number(5, 2)?, number(8, 2)?);
    if bytes[4] != b'-' || bytes[7] != b'-' || !(1970..3000).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let hour = number(11, 2).filter(|h| *h < 24);
    let spaced = bytes.get(13).is_some_and(|b| !b.is_ascii_digit());
    let minute = hour.and_then(|_| number(if spaced { 14 } else { 13 }, 2)).filter(|m| *m < 60);
    let second = minute.filter(|_| spaced && bytes.get(16).is_some_and(|b| matches!(b, b':' | b'-'))).and_then(|_| number(17, 2)).filter(|s| *s < 61);
    // SAFETY: a zeroed tm with a date is all that both need, and they only read and correct it.
    unsafe {
        let mut tm = libc::tm { tm_year: year - 1900, tm_mon: month - 1, tm_mday: day, tm_hour: hour.unwrap_or(0), tm_min: minute.unwrap_or(0), tm_sec: second.unwrap_or(0), tm_isdst: -1, ..std::mem::zeroed() };
        Some(if utc { libc::timegm(&mut tm) } else { libc::mktime(&mut tm) }).filter(|&t| t > 0)
    }
}

/// The file as its repository has it, under its earlier names too.
fn commits(path: &Path, size: u64, cancel: &Cancel) -> Option<Vec<Version>> {
    let root = path.ancestors().skip(1).find(|p| p.join(".git").symlink_metadata().is_ok())?;
    let inside = path.strip_prefix(root).ok()?;
    let limit = Duration::from_secs(20);
    let mut log = git::safe(root, &[]);
    log.args(["log", "--follow", "--no-show-signature", "--no-color", "--no-ext-diff", "--no-textconv", "-z", "--max-count=200", "--format=%ct%x00%an%x00%s", "--raw", "--no-abbrev", "--"]).arg(inside);
    let said = child::run(&mut log, limit, 4 << 20, cancel, |_| {}).ok().filter(|s| s.ok)?;
    let mut now = None;
    if size <= BIGGEST {
        let mut hash = git::safe(root, &[]);
        hash.args(["hash-object", "--no-filters", "--"]).arg(inside);
        now = child::run(&mut hash, limit, 1 << 10, cancel, |_| {}).ok().filter(|s| s.ok).map(|s| String::from_utf8_lossy(&s.out).trim().to_owned());
    }
    let mut all = parse(&said.out, root);
    all.retain(|v| !matches!(&v.from, From::Git { blob, .. } if Some(blob) == now.as_ref()));
    Some(all)
}

fn parse(out: &[u8], root: &Path) -> Vec<Version> {
    let mut all: Vec<Version> = vec![];
    let mut parts = out.split(|&b| b == 0).peekable();
    while let Some(when) = parts.next() {
        let (Some(who), Some(subject)) = (parts.next(), parts.next()) else { break };
        // Merges come without a change of their own.
        let Some(raw) = parts.next_if(|p| p.starts_with(b"\n:")) else { continue };
        let raw = String::from_utf8_lossy(raw);
        // ":100644 100644 before after M", then the name, or both names of a renamed file.
        let fields: Vec<&str> = raw.trim_start_matches(['\n', ':']).split(' ').collect();
        parts.next();
        let (Ok(when), &[_, mode, _, blob, kind]) = (String::from_utf8_lossy(when).trim().parse(), &fields[..]) else { continue };
        if kind.starts_with(['R', 'C']) {
            parts.next();
        }
        // Not when it was deleted, a link or a submodule.
        if !mode.starts_with("100") || blob.len() < 40 || !blob.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let version = Version { when, size: None, from: From::Git { root: root.into(), blob: blob.into(), who: text(who), subject: text(subject) } };
        // A new name alone is no new version: the commit that brought the contents counts.
        match all.last_mut() {
            Some(Version { from: From::Git { blob: last, .. }, .. }) if last == blob => *all.last_mut().expect("just seen") = version,
            _ => all.push(version),
        }
    }
    all
}

impl Version {
    /// The path at which it can be looked at. What comes out of git is written into `private` first.
    pub fn file(&self, name: &OsStr, private: &Path, cancel: &Cancel) -> Result<PathBuf> {
        let From::Git { root, blob, .. } = &self.from else {
            let From::Snapshot { path, .. } = &self.from else { unreachable!() };
            return Ok(path.clone());
        };
        let dir = private.join(blob);
        let file = dir.join(name);
        if file.exists() {
            return Ok(file);
        }
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let part = copy::temp_in(&dir);
        let done = self.write(&part, root, blob, cancel).and_then(|()| Ok(std::fs::rename(&part, &file)?));
        if done.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        done.map(|()| file)
    }

    fn write(&self, to: &Path, root: &Path, blob: &str, cancel: &Cancel) -> Result<()> {
        // shortcut: files of git-lfs come out as their pointer and line endings as git keeps them, because filters are foreign programs; ask first and run them when somebody misses it.
        let said = child::run(git::safe(root, &[]).args(["cat-file", "blob", blob]), Duration::from_secs(60), BIGGEST, cancel, |_| {}).context(t!("Git could not hand out this version"))?;
        if !said.ok {
            bail!(t!("Git could not hand out this version: {why}", why = said.err.trim()));
        }
        if said.out.starts_with(b"version https://git-lfs.github.com/spec/") {
            bail!(t!("This version is kept outside the repository, with Git LFS. Obsidra can't fetch it."));
        }
        let mut file = std::fs::File::options().write(true).create_new(true).mode(0o600).open(to)?;
        Ok(std::io::Write::write_all(&mut file, &said.out)?)
    }

    /// Copies it into a hidden folder next to `file`, and lets `then` put it where it belongs.
    fn staged<T>(&self, file: &Path, ctl: &Control, then: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
        let name = sys::name(file);
        let stage = copy::temp_in(file.parent().context(t!("The top folder can't be replaced."))?);
        std::fs::DirBuilder::new().mode(0o700).create(&stage).map_err(|e| anyhow::anyhow!(ops::explain(&e)))?;
        let work = || {
            let ready = stage.join(name);
            match &self.from {
                From::Git { root, blob, .. } => {
                    self.write(&ready, root, blob, ctl.canceller())?;
                    std::fs::set_permissions(&ready, std::fs::metadata(file)?.permissions())?;
                }
                From::Snapshot { path, .. } => {
                    let report = ops::run(&Request::Copy { sources: vec![path.clone()], to: stage.clone() }, ctl, &|_| unreachable!("the folder is new"));
                    if let Some(bad) = report.failed.first() {
                        bail!("{}: {}", bad.path.display(), bad.why);
                    }
                    if report.cancelled {
                        bail!(t!("Cancelled"));
                    }
                    let came = stage.join(sys::name(path));
                    if came != ready {
                        std::fs::rename(came, &ready)?;
                    }
                }
            }
            then(&ready)
        };
        let done = work();
        // Read-only folders of the copy do not keep it from going.
        let _ = std::fs::remove_dir_all(&stage);
        done
    }

    /// Puts it next to `file` under a name of its own: "plan (2026-12-01 08.15).txt".
    pub fn beside(&self, file: &Path, mark: &str, ctl: &Control) -> Result<PathBuf> {
        let dir = file.is_dir();
        self.staged(file, ctl, |ready| put_beside(ready, file, dir, mark))
    }

    /// Puts it in the place of `file`, which goes to the trash. The steps undo that. On a drive without a trash
    /// there are none, and what was there stays beside it, at the second value.
    pub fn back(&self, file: &Path, mark: &str, ctl: &Control) -> Result<(Vec<Step>, Option<PathBuf>)> {
        let before = std::fs::symlink_metadata(file)?;
        self.staged(file, ctl, |ready| {
            if !before.is_file() {
                return Ok((ops::replace(ready, file, ctl).map_err(|e| anyhow::anyhow!(ops::explain(&e)))?, None));
            }
            let now = copy::temp_in(ready.parent().expect("it is in the stage"));
            std::fs::hard_link(file, &now).or_else(|_| std::fs::copy(file, &now).map(drop))?;
            let steps = archive::put_in_place(ready, file, &before)?;
            let kept = steps.is_empty().then(|| put_beside(&now, file, false, mark)).transpose()?;
            Ok((steps, kept))
        })
    }
}

fn put_beside(ready: &Path, file: &Path, dir: bool, mark: &str) -> Result<PathBuf> {
    let (stem, ext) = names::split(sys::name(file), dir);
    let mut to = file.with_file_name(names::join(stem, &format!(" ({mark})"), ext, names::MAX));
    loop {
        match sys::rename_new(ready, &to) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => to = names::free(&to, dir, false, |_| false),
            done => return done.map(|()| to).map_err(|e| anyhow::anyhow!(ops::explain(&e))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn put(path: PathBuf, text: &str, when: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::File::options().write(true).open(path).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(when)).unwrap();
    }

    fn text(v: &Version, private: &Path) -> String {
        fs::read_to_string(v.file(OsStr::new("a.txt"), private, &Cancel::default()).unwrap()).unwrap()
    }

    #[test]
    fn snapshots() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        let p = p.as_path();
        put(p.join("docs/a.txt"), "now", 9000);
        // The same twice, what is there now, another one, and a link that leads out.
        for (n, text, when) in [("1", "one", 1000), ("2", "one", 1000), ("3", "now", 9000), ("4", "two!", 2000)] {
            put(p.join(".snapshots").join(n).join("snapshot/docs/a.txt"), text, when);
            fs::write(p.join(".snapshots").join(n).join("info.xml"), format!("<?xml version=\"1.0\"?>\n<snapshot>\n<date>2026-01-0{n} 10:00:00</date>")).unwrap();
        }
        fs::create_dir_all(p.join(".snapshots/5/snapshot")).unwrap();
        std::os::unix::fs::symlink(p.join(".snapshots/1/snapshot/docs"), p.join(".snapshots/5/snapshot/docs")).unwrap();
        put(p.join(".zfs/snapshot/autosnap_2026-02-01_00:00:01_daily/docs/a.txt"), "zfs", 3000);
        put(p.join("shift/snapshots/2026-03-01_10-00-01/localhost").join(p.strip_prefix("/").unwrap()).join("docs/a.txt"), "shift", 4000);
        let found = find_in(&p.join("docs/a.txt"), &[p.join("shift")], &Cancel::default());
        assert_eq!(found.versions.iter().map(|v| (v.when, text(v, p))).collect::<Vec<_>>(), [(4000, "shift".into()), (3000, "zfs".into()), (2000, "two!".into()), (1000, "one".into())]);
        assert!(matches!(found.versions[2].from, From::Snapshot { taken: Some(1_767_520_800), .. }), "{:?}", found.versions[2]);
        assert_eq!(found.closed, None);
        // A folder has one for every snapshot.
        assert_eq!(find_in(&p.join("docs"), &[p.join("shift")], &Cancel::default()).versions.len(), 6);
        assert!(find_in(&p.join("nowhere"), &[], &Cancel::default()).versions.is_empty());

        let file = p.join("docs/a.txt");
        let one = &found.versions[3];
        assert_eq!(one.beside(&file, "then", &Control::default()).unwrap(), p.join("docs/a (then).txt"));
        assert_eq!(one.beside(&file, "then", &Control::default()).unwrap(), p.join("docs/a (then) (2).txt"));
        assert_eq!(fs::read_to_string(p.join("docs/a (then).txt")).unwrap(), "one");
        assert_eq!(fs::read_to_string(&file).unwrap(), "now");
        assert_eq!(fs::read_dir(p.join("docs")).unwrap().count(), 3, "nothing is left behind");
    }

    #[test]
    fn back_in_place_and_undone() {
        let t = crate::ops::tests::dir();
        let p = t.path().canonicalize().unwrap();
        put(p.join("docs/a.txt"), "now", 9000);
        put(p.join(".snapshots/1/snapshot/docs/a.txt"), "one", 1000);
        put(p.join(".snapshots/1/snapshot/docs/gone.txt"), "gone", 1000);
        for (path, before) in [("docs/a.txt", true), ("docs", false)] {
            let found = find_in(&p.join(path), &[], &Cancel::default()).versions;
            let (steps, kept) = found[0].back(&p.join(path), "now", &Control::default()).unwrap();
            assert_eq!(kept, None);
            assert_eq!(fs::read_to_string(p.join("docs/a.txt")).unwrap(), "one");
            assert_eq!(p.join("docs/gone.txt").exists(), !before);
            let report = ops::undo(&ops::Undo { label: "Back".into(), steps }, &Control::default());
            assert!(report.failed.is_empty(), "{:?}", report.failed);
            assert_eq!(fs::read_to_string(p.join("docs/a.txt")).unwrap(), "now");
            assert!(!p.join("docs/gone.txt").exists());
            assert_eq!(fs::read_dir(&p).unwrap().count(), 2, "nothing is left behind");
        }
    }

    #[test]
    fn closed_ones_are_told() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        put(p.join("a.txt"), "now", 9000);
        fs::create_dir(p.join(".snapshots")).unwrap();
        fs::set_permissions(p.join(".snapshots"), PermissionsExt::from_mode(0o000)).unwrap();
        let found = find_in(&p.join("a.txt"), &[], &Cancel::default());
        fs::set_permissions(p.join(".snapshots"), PermissionsExt::from_mode(0o700)).unwrap();
        if sys::uid() != 0 {
            assert_eq!(found.closed, Some(p.join(".snapshots")));
        }
    }

    #[test]
    fn times() {
        assert_eq!(time("2026-01-04 10:00:00</date>", true), Some(1_767_520_800));
        assert_eq!(time("2026-01-04-1000", true), Some(1_767_520_800));
        assert_eq!(time("2026-01-04", true), Some(1_767_484_800));
        assert!(["", "2026", "20260104", "2026-13-04", "hourly.0"].iter().all(|t| time(t, true).is_none()));
        assert!(named(Path::new("/x/zfs-auto-snap_daily-2026-01-04-1000")).is_some() && named(Path::new("/x/manual")).is_none());
    }

    #[test]
    fn commits_without_foreign_code() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        let git = |when: &str, args: &[&str]| {
            let done = Command::new("git").arg("-C").arg(&p).args(["-c", "user.name=Ada", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).env("GIT_COMMITTER_DATE", format!("{when} +0000")).output();
            done.is_ok_and(|o| o.status.success())
        };
        if !git("1000", &["init", "-q"]) {
            return;
        }
        for (when, name, text) in [("1000000000", "a.txt", "one"), ("1000001000", "a.txt", "two"), ("1000002000", "b.txt", "two"), ("1000003000", "b.txt", "three")] {
            if name == "b.txt" && p.join("a.txt").exists() {
                assert!(git(when, &["mv", "a.txt", "b.txt"]));
            }
            fs::write(p.join(name), text).unwrap();
            assert!(git(when, &["add", "."]) && git(when, &["commit", "-qm", &format!("Say {text}")]));
        }
        // Programs the repository names must not start.
        let trap = format!("touch {}", p.join("ran").display());
        for key in ["filter.x.smudge", "filter.x.clean", "diff.x.textconv", "diff.x.command", "diff.external", "core.pager", "core.fsmonitor", "gpg.program"] {
            assert!(git("1", &["config", key, &trap]));
        }
        assert!(git("1", &["config", "log.showSignature", "true"]));
        fs::write(p.join(".gitattributes"), "* filter=x diff=x\n").unwrap();
        let found = find_in(&p.join("b.txt"), &[], &Cancel::default()).versions;
        let private = p.join("private");
        assert_eq!(found.iter().map(|v| (v.when, text(v, &private))).collect::<Vec<_>>(), [(1_000_001_000, "two".into()), (1_000_000_000, "one".into())]);
        assert!(matches!(&found[0].from, From::Git { who, subject, .. } if who == "Ada" && subject == "Say two"));
        assert!(!p.join("ran").exists());
    }
}
