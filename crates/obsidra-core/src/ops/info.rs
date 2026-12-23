//! What the properties window needs: sizes, permissions, checksums.

use crate::t;
use super::{Control, Failure, Report, Step, Undo, copy, sys};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Counted while the walk runs; read it from another thread at any time.
#[derive(Default)]
pub struct Usage {
    pub files: AtomicU64,
    pub folders: AtomicU64,
    pub bytes: AtomicU64,
    pub on_disk: AtomicU64,
    /// Folders that could not be opened.
    pub locked: AtomicU64,
}

pub fn measure(paths: &[PathBuf], usage: &Usage, ctl: &Control) {
    fn walk(path: &Path, usage: &Usage, ctl: &Control) {
        let Ok(st) = std::fs::symlink_metadata(path) else { return };
        if ctl.canceller().is_cancelled() {
            return;
        }
        usage.on_disk.fetch_add(st.blocks() * 512, Relaxed);
        if !st.is_dir() {
            usage.files.fetch_add(1, Relaxed);
            usage.bytes.fetch_add(st.len(), Relaxed);
            return;
        }
        usage.folders.fetch_add(1, Relaxed);
        match std::fs::read_dir(path) {
            Ok(dir) => dir.flatten().map(|e| e.path()).collect::<Vec<_>>().par_iter().with_min_len(16).for_each(|p| walk(p, usage, ctl)),
            Err(_) => _ = usage.locked.fetch_add(1, Relaxed),
        }
    }
    let go = || paths.par_iter().for_each(|p| walk(p, usage, ctl));
    // Not the shared pool: a huge folder must not hold up listings.
    match rayon::ThreadPoolBuilder::new().num_threads(4).build() {
        Ok(pool) => pool.install(go),
        Err(_) => go(),
    }
}

/// Bits to give and to take; the others stay as they are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub set: u32,
    pub clear: u32,
    /// "Execute" is only given to what already had it, so opening up a folder does not turn every
    /// document in it into a program.
    pub spare: bool,
}

impl Rule {
    pub fn on(&self, old: u32) -> u32 {
        let set = if self.spare && old & 0o111 == 0 { self.set & !0o111 } else { self.set };
        old & !self.clear | set
    }
}

/// A change of permissions, owner and group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub rule: Rule,
    /// For everything inside the folders too: one rule for folders, one for files.
    pub inside: Option<(Rule, Rule)>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
}

fn access(path: &Path, st: &std::fs::Metadata) -> Step {
    Step::Access { path: path.into(), mode: st.mode() & 0o7777, uid: st.uid(), gid: st.gid() }
}

/// Owner first: the kernel drops set-user-id when that changes.
fn apply(path: &Path, st: &std::fs::Metadata, mode: u32, uid: u32, gid: u32) -> io::Result<Option<Step>> {
    let owned = (st.uid(), st.gid()) != (uid, gid);
    if !owned && st.mode() & 0o7777 == mode {
        return Ok(None);
    }
    if owned {
        std::os::unix::fs::lchown(path, Some(uid), Some(gid))?;
    }
    if !st.is_symlink() {
        std::fs::set_permissions(path, PermissionsExt::from_mode(mode))?;
    }
    Ok(Some(access(path, st)))
}

/// Puts back what a `Step::Access` holds and answers the step that turns this around again.
pub(super) fn restore(path: &Path, mode: u32, uid: u32, gid: u32) -> io::Result<Step> {
    let st = std::fs::symlink_metadata(path)?;
    apply(path, &st, mode, uid, gid)?;
    Ok(access(path, &st))
}

pub fn change(paths: &[PathBuf], what: &Change, ctl: &Control) -> Report {
    let cx = copy::Cx::new(ctl);
    let mut report = Report::default();
    let mut steps = vec![];
    let one = |path: &Path, st: &std::fs::Metadata, top: bool| {
        let rule = match what.inside {
            Some((dirs, files)) if !top => if st.is_dir() { dirs } else { files },
            _ => what.rule,
        };
        apply(path, st, rule.on(st.mode() & 0o7777), what.uid.unwrap_or(st.uid()), what.gid.unwrap_or(st.gid()))
    };
    'all: for path in paths {
        // A link has no permissions of its own: what was picked means its target.
        let path = &if path.is_symlink() { path.canonicalize().unwrap_or_else(|_| path.clone()) } else { path.clone() };
        let tree = if what.inside.is_some() { copy::scan(path, &cx, true) } else { std::fs::symlink_metadata(path).map(|st| copy::Tree { files: vec![copy::Node { rel: PathBuf::new(), st }], ..Default::default() }) };
        match tree {
            Ok(tree) => {
                ctl.add_total(tree.count(), 0);
                // Children first: a folder may lose the right to be entered.
                for node in tree.files.iter().chain(tree.dirs.iter().rev()) {
                    if ctl.check().is_err() {
                        report.cancelled = true;
                        break 'all;
                    }
                    match one(&copy::at(path, &node.rel), &node.st, node.rel.as_os_str().is_empty()) {
                        Ok(step) => steps.extend(step),
                        Err(e) => report.failed.push(Failure::new(copy::at(path, &node.rel), &e)),
                    }
                    ctl.advance(1, 0);
                }
                for (rel, e) in tree.failed {
                    report.failed.push(Failure::new(copy::at(path, &rel), &e));
                }
            }
            Err(e) => report.failed.push(Failure::new(path.clone(), &e)),
        }
    }
    report.undo = (!steps.is_empty()).then(|| Undo { label: t!("Change permissions of {what}", what = what_of(paths)), steps });
    report
}

/// What a date becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum When {
    /// Seconds since 1970.
    At(i64),
    /// By so many seconds.
    Shift(i64),
}

impl When {
    pub fn on(self, old: i64) -> i64 {
        match self {
            When::At(at) => at,
            When::Shift(by) => old.saturating_add(by),
        }
    }
}

/// Puts back what a `Step::Dates` holds and answers the step that turns this around again.
pub(super) fn redate(path: &Path, modified: (i64, i64), opened: (i64, i64)) -> io::Result<Step> {
    let st = std::fs::symlink_metadata(path)?;
    sys::put_times(path, modified, opened)?;
    Ok(Step::Dates { path: path.into(), modified: (st.mtime(), st.mtime_nsec()), opened: (st.atime(), st.atime_nsec()) })
}

/// Lets a link lead elsewhere in one step, so it is never missing, and answers the step that turns this around again.
pub(super) fn relink(path: &Path, to: &Path) -> io::Result<Step> {
    let old = std::fs::read_link(path)?;
    let new = super::copy::temp_in(path.parent().unwrap_or(path));
    std::os::unix::fs::symlink(to, &new)?;
    std::fs::rename(&new, path).inspect_err(|_| _ = std::fs::remove_file(&new))?;
    Ok(Step::Led { path: path.into(), to: old })
}

/// `path` is no link: what was picked means its target.
pub(super) fn set_dates(path: &Path, modified: Option<When>, opened: Option<When>) -> io::Result<Step> {
    let st = std::fs::symlink_metadata(path)?;
    // A shift keeps the fraction, a time that was typed has none.
    let new = |when: Option<When>, old: (i64, i64)| match when {
        Some(w @ When::Shift(_)) => (w.on(old.0), old.1),
        Some(w) => (w.on(old.0), 0),
        None => old,
    };
    redate(path, new(modified, (st.mtime(), st.mtime_nsec())), new(opened, (st.atime(), st.atime_nsec())))
}

pub fn what_of(paths: &[PathBuf]) -> String {
    match paths {
        [one] => format!("\u{201c}{}\u{201d}", sys::name(one).to_string_lossy()),
        many => crate::tn!("{n} item", "{n} items", n = many.len()),
    }
}

/// One line of an access list for a person or group other than the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// For things made in this folder later, not for the folder itself.
    pub later: bool,
    pub group: bool,
    pub who: String,
    /// 4 read, 2 write, 1 run or enter.
    pub may: u32,
}

impl Grant {
    /// As `setfacl -m` takes it.
    pub fn spec(&self) -> String {
        let may: String = [(4, 'r'), (2, 'w'), (1, 'x')].map(|(bit, c)| if self.may & bit != 0 { c } else { '-' }).iter().collect();
        format!("{}:{may}", self.key())
    }

    fn key(&self) -> String {
        format!("{}{}:{}", if self.later { "d:" } else { "" }, if self.group { "g" } else { "u" }, self.who)
    }
}

fn acl_tool(tool: &str, args: &[&str], path: &Path, input: &str) -> io::Result<String> {
    // "./-x" is a file, "-x" would be an option.
    let mut child = Command::new(tool).args(args).arg("--").arg(path).env("LC_ALL", "C").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    child.stdin.take().expect("piped").write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(match () {
        _ if why.contains("Operation not permitted") || why.contains("Permission denied") => io::Error::from_raw_os_error(libc::EPERM),
        _ if why.contains("not supported") => io::Error::other(t!("This drive does not keep access lists.")),
        _ => io::Error::other(why),
    })
}

/// The whole access list as text, for undo and for `grants`.
pub fn acl(path: &Path) -> io::Result<String> {
    acl_tool("getfacl", &["--omit-header", "--absolute-names", "--no-effective"], path, "")
}

/// Replaces the whole list and answers the one before.
pub fn set_acl(path: &Path, list: &str) -> io::Result<String> {
    let old = acl(path)?;
    // "--set" leaves the rules for new files alone when the list has none.
    if !list.contains("default:") && old.contains("default:") {
        acl_tool("setfacl", &["-k"], path, "")?;
    }
    acl_tool("setfacl", &["--set-file=-"], path, list)?;
    Ok(old)
}

/// Gives, or with `take` removes, one entry; answers the list before.
pub fn set_grant(path: &Path, grant: &Grant, take: bool) -> io::Result<String> {
    let old = acl(path)?;
    let spec = if take { grant.key() } else { grant.spec() };
    acl_tool("setfacl", &[if take { "-x" } else { "-m" }, &spec], path, "")?;
    Ok(old)
}

/// The entries of a list that name someone.
pub fn grants(list: &str) -> Vec<Grant> {
    list.lines()
        .filter_map(|line| {
            let line = line.split('#').next()?.trim();
            let (later, line) = line.strip_prefix("default:").map_or((false, line), |l| (true, l));
            let mut parts = line.splitn(2, ':');
            let group = match parts.next()? {
                "user" => false,
                "group" => true,
                _ => return None,
            };
            let (who, may) = parts.next()?.rsplit_once(':')?;
            let may = may.chars().fold(0, |m, c| m | match c { 'r' => 4, 'w' => 2, 'x' => 1, _ => 0 });
            (!who.is_empty()).then(|| Grant { later, group, who: who.into(), may })
        })
        .collect()
}

/// Extended attributes with their values; bytes that are not text are written as numbers.
pub fn attributes(path: &Path) -> io::Result<Vec<(String, String)>> {
    let path = sys::c(path)?;
    // SAFETY: NUL-terminated names, and buffers as long as stated.
    let fetch = |name: Option<&CString>| -> io::Result<Vec<u8>> {
        let get = |at: *mut libc::c_void, len: usize| unsafe {
            match name {
                Some(name) => libc::lgetxattr(path.as_ptr(), name.as_ptr(), at, len),
                None => libc::llistxattr(path.as_ptr(), at.cast(), len),
            }
        };
        let len = sys::check(get(std::ptr::null_mut(), 0) as i64)?;
        let mut out = vec![0u8; len as usize];
        let len = sys::check(get(out.as_mut_ptr().cast(), out.len()) as i64)?;
        out.truncate(len as usize);
        Ok(out)
    };
    let names = fetch(None)?;
    let show = |value: Vec<u8>| {
        let text = value.strip_suffix(b"\0").unwrap_or(&value);
        match std::str::from_utf8(text) {
            Ok(t) if !t.chars().any(|c| c.is_control() && c != '\n' && c != '\t') => t.chars().take(2000).collect(),
            _ => {
                let hex: Vec<String> = value.iter().take(64).map(|b| format!("{b:02x}")).collect();
                format!("{}{} ({})", hex.join(" "), if value.len() > 64 { " \u{2026}" } else { "" }, crate::tn!("{n} byte", "{n} bytes", n = value.len()))
            }
        }
    };
    let mut all: Vec<_> = names.split(|&b| b == 0).filter(|n| !n.is_empty()).filter_map(|n| Some((String::from_utf8_lossy(n).into_owned(), show(fetch(Some(&CString::new(n).ok()?)).ok()?)))).collect();
    all.sort();
    Ok(all)
}

/// Every user or group the computer knows, by number.
pub fn accounts(groups: bool) -> Vec<(u32, String)> {
    // These lists are walked with one hidden position for the whole process.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = vec![];
    // SAFETY: only this function walks the lists, one thread at a time; names are copied at once.
    unsafe {
        let name = |at: *const libc::c_char| CStr::from_ptr(at).to_string_lossy().into_owned();
        if groups {
            libc::setgrent();
            while let Some(g) = libc::getgrent().as_ref() {
                all.push((g.gr_gid, name(g.gr_name)));
            }
            libc::endgrent();
        } else {
            libc::setpwent();
            while let Some(u) = libc::getpwent().as_ref() {
                all.push((u.pw_uid, name(u.pw_name)));
            }
            libc::endpwent();
        }
    }
    all.sort();
    all.dedup();
    all
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sums {
    pub md5: String,
    pub sha256: String,
    pub blake3: String,
}

/// All three in one read of the file.
pub fn checksums(path: &Path, ctl: &Control) -> io::Result<Sums> {
    use super::sums::{Algo, digest};
    let [md5, sha256, blake3] = digest(path, &[Algo::Md5, Algo::Sha256, Algo::Blake3], ctl)?.try_into().expect("one for each");
    Ok(Sums { md5, sha256, blake3 })
}

/// The name of a user or group; the number when it has none.
pub fn owner_name(id: u32, group: bool) -> String {
    let mut buffer = vec![0 as libc::c_char; 16 << 10];
    let (at, len) = (buffer.as_mut_ptr(), buffer.len());
    // SAFETY: the structs and the buffer they point into live until the name is copied out.
    unsafe {
        let name = if group {
            let (mut entry, mut found) = (std::mem::zeroed::<libc::group>(), std::ptr::null_mut());
            libc::getgrgid_r(id, &mut entry, at, len, &mut found);
            if found.is_null() { std::ptr::null() } else { entry.gr_name }
        } else {
            let (mut entry, mut found) = (std::mem::zeroed::<libc::passwd>(), std::ptr::null_mut());
            libc::getpwuid_r(id, &mut entry, at, len, &mut found);
            if found.is_null() { std::ptr::null() } else { entry.pw_name }
        };
        if name.is_null() { id.to_string() } else { std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned() }
    }
}

/// Only the owner and root may change permissions.
pub fn may_change(uid: u32) -> bool {
    let me = sys::uid();
    me == 0 || me == uid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_sizes_and_modes() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        std::fs::create_dir(p("d")).unwrap();
        std::fs::write(p("d/doc"), "abc").unwrap();
        std::fs::write(p("d/tool"), "#!").unwrap();
        std::fs::set_permissions(p("d/tool"), PermissionsExt::from_mode(0o700)).unwrap();
        std::fs::set_permissions(p("d/doc"), PermissionsExt::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink("doc", p("d/link")).unwrap();
        let ctl = Control::default();

        let sums = checksums(&p("d/doc"), &ctl).unwrap();
        assert_eq!(sums.md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(sums.sha256, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(sums.blake3.starts_with("6437b3ac38465133"));

        let usage = Usage::default();
        measure(&[p("d")], &usage, &ctl);
        assert_eq!((usage.files.load(Relaxed), usage.folders.load(Relaxed), usage.bytes.load(Relaxed)), (3, 1, 3 + 2 + 3));

        let mode = |n: &str| std::fs::metadata(p(n)).unwrap().mode() & 0o777;
        let open = Rule { set: 0o055, clear: 0o007, spare: false };
        let r = change(&[p("d")], &Change { rule: open, inside: Some((open, Rule { spare: true, ..open })), ..Change::default() }, &ctl);
        assert!(r.failed.is_empty(), "{r:?}");
        assert_eq!((mode("d"), mode("d/tool"), mode("d/doc")), (0o755, 0o755, 0o644));
        let back = super::super::undo(&r.undo.unwrap(), &ctl);
        assert!(back.failed.is_empty());
        assert_eq!((mode("d/tool"), mode("d/doc")), (0o700, 0o600));
        super::super::undo(&back.undo.unwrap(), &ctl);
        assert_eq!((mode("d/tool"), mode("d/doc")), (0o755, 0o644));
        change(&[p("d/link")], &Change { rule: Rule { clear: 0o044, ..Rule::default() }, ..Change::default() }, &ctl);
        assert_eq!(mode("d/doc"), 0o600);
        if sys::uid() != 0 {
            let r = change(&[p("d/doc")], &Change { uid: Some(0), ..Change::default() }, &ctl);
            assert!(r.failed[0].denied && r.undo.is_none());
        }
        assert!(accounts(false).contains(&(0, "root".into())) && accounts(true).iter().any(|g| g.0 == 0));
        assert_eq!(owner_name(0, false), "root");
        assert_eq!(owner_name(4_000_000_000, true), "4000000000");
    }
    #[test]
    fn access_lists_and_attributes() {
        let t = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let file = t.path().join("-odd name");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(grants("user::rwx\nuser:ada:rw-\t#effective:r--\ngroup::r-x\ndefault:group:staff:r-x\nmask::rwx\n"), [
            Grant { later: false, group: false, who: "ada".into(), may: 6 },
            Grant { later: true, group: true, who: "staff".into(), may: 5 },
        ]);
        let Ok(before) = acl(&file) else { return };
        let root = Grant { later: false, group: false, who: "root".into(), may: 6 };
        // tmpfs and ext4 have access lists; a drive without them says so.
        let Ok(old) = set_grant(&file, &root, false) else { return };
        assert_eq!(old, before);
        assert_eq!(grants(&acl(&file).unwrap()), std::slice::from_ref(&root));
        assert!(attributes(&file).unwrap().iter().any(|(name, _)| name == "system.posix_acl_access"));
        let undone = super::super::undo(&Undo { label: String::new(), steps: vec![Step::Acl { path: file.clone(), list: old }] }, &Control::default());
        assert!(undone.failed.is_empty() && grants(&acl(&file).unwrap()).is_empty());
        super::super::undo(&undone.undo.unwrap(), &Control::default());
        set_grant(&file, &root, true).unwrap();
        assert!(grants(&acl(&file).unwrap()).is_empty());
        let later = Grant { later: true, ..root };
        let dir = t.path().join("d");
        std::fs::create_dir(&dir).unwrap();
        let old = set_grant(&dir, &later, false).unwrap();
        assert_eq!(grants(&acl(&dir).unwrap()), [later]);
        set_acl(&dir, &old).unwrap();
        assert!(!acl(&dir).unwrap().contains("default:"));
    }
}
