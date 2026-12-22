//! The FreeDesktop trash: one can in the home folder and one on every other drive.
//! https://specifications.freedesktop.org/trash-spec/latest/

use crate::Entry;
use crate::ops::{names, sys};
use anyhow::Result;
use std::ffi::OsString;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub original: PathBuf,
    /// Seconds since the epoch.
    pub deleted: Option<i64>,
}

/// The drive can't hold a trash, so deleting is the only way.
#[derive(Debug)]
pub struct NoTrash;

impl std::fmt::Display for NoTrash {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("This drive has no trash. It can only be deleted permanently.")
    }
}
impl std::error::Error for NoTrash {}

pub fn is_no_trash(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<NoTrash>())
}

struct Can {
    dir: PathBuf,
    /// The root of the drive, for a can outside the home folder. Its paths are relative to this.
    top: Option<PathBuf>,
}

/// `OBSIDRA_TRASH_DIR` makes this the only can there is, so a test never touches a real one.
fn only_can() -> Option<PathBuf> {
    std::env::var_os("OBSIDRA_TRASH_DIR").map(PathBuf::from)
}

fn home_can() -> io::Result<PathBuf> {
    if let Some(dir) = only_can() {
        return Ok(dir);
    }
    let set = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let data = set("XDG_DATA_HOME").or_else(|| Some(set("HOME")?.join(".local/share")));
    Ok(data.ok_or_else(|| io::Error::other("The home folder is not known."))?.join("Trash"))
}

/// Network drives can stall a listing for minutes, and the rest are not drives at all.
fn holds_trash(kind: &str) -> bool {
    const NOT: [&str; 26] = [
        "autofs", "binfmt_misc", "bpf", "cgroup", "cgroup2", "configfs", "debugfs", "devpts", "devtmpfs", "efivarfs", "fusectl", "hugetlbfs", "mqueue",
        "nsfs", "proc", "pstore", "ramfs", "rpc_pipefs", "securityfs", "squashfs", "sysfs", "tracefs", "nfs", "nfs4", "cifs", "smb3",
    ];
    // Among FUSE only the ones that are a local disk.
    !NOT.contains(&kind) && (!kind.starts_with("fuse.") || ["fuse.ntfs-3g", "fuse.exfat", "fuse.mergerfs"].contains(&kind))
}

fn own_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == sys::uid())
}

fn make_dir(path: &Path) -> bool {
    DirBuilder::new().mode(0o700).create(path).is_ok() || own_dir(path)
}

/// The can on a drive: `.Trash/$uid` when an administrator set that up safely, else `.Trash-$uid`.
fn drive_can(top: &Path, uid: u32, create: bool) -> Option<PathBuf> {
    let ok = |p: &Path| own_dir(p) || (create && make_dir(p));
    let shared = top.join(".Trash");
    let own = shared.join(uid.to_string());
    if std::fs::symlink_metadata(&shared).is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0) && ok(&own) {
        return Some(own);
    }
    Some(top.join(format!(".Trash-{uid}"))).filter(|p| ok(p))
}

/// The can for something whose real path is `path`.
fn can_for(path: &Path) -> io::Result<Can> {
    let home = home_can()?;
    DirBuilder::new().recursive(true).mode(0o700).create(&home)?;
    let is_home = only_can().is_some() || std::fs::symlink_metadata(path)?.dev() == std::fs::metadata(&home)?.dev();
    if is_home {
        return Ok(Can { dir: home, top: None });
    }
    let no_trash = || io::Error::new(ErrorKind::Unsupported, NoTrash);
    let mount = sys::mount_of(path).ok_or_else(no_trash)?;
    // A btrfs subvolume of the home drive looks like another drive, but shares its disk.
    if home.canonicalize().ok().and_then(|h| sys::mount_of(&h)).is_some_and(|h| h.at == mount.at) {
        return Ok(Can { dir: home, top: None });
    }
    let dir = drive_can(&mount.at, sys::uid(), true).filter(|_| holds_trash(&mount.kind)).ok_or_else(no_trash)?;
    Ok(Can { dir, top: Some(mount.at) })
}

fn cans() -> Vec<Can> {
    let mut all: Vec<Can> = home_can().map(|dir| Can { dir, top: None }).into_iter().collect();
    if only_can().is_none() {
        for m in sys::mounts().into_iter().filter(|m| holds_trash(&m.kind)) {
            if let Some(dir) = drive_can(&m.at, sys::uid(), false).filter(|d| all.iter().all(|c| c.dir != *d)) {
                all.push(Can { dir, top: Some(m.at) });
            }
        }
    }
    all
}

/// The real path: links in the folders resolved, the last part left as it is.
pub(crate) fn real(path: &Path) -> io::Result<PathBuf> {
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => Ok(dir.canonicalize()?.join(name)),
        _ => Ok(path.into()),
    }
}

/// Puts `item` in the trash as if it had been at `original`, and returns where it is now.
/// `relocate` moves a file to a new path and refuses to overwrite.
pub(crate) fn put(item: &Path, original: &Path, relocate: &dyn Fn(&Path, &Path) -> io::Result<()>) -> io::Result<PathBuf> {
    let (item, original) = (real(item)?, real(original)?);
    if sys::is_mount_point(&item) {
        return Err(io::Error::other("This is a drive. Unmount it instead."));
    }
    let can = can_for(&item)?;
    let dir = can.dir.canonicalize()?;
    if item.starts_with(&dir) {
        return Err(io::Error::other("This is already in the trash."));
    }
    if dir.starts_with(&item) {
        return Err(io::Error::other("The trash itself is inside this folder."));
    }
    let (files, infos) = (can.dir.join("files"), can.dir.join("info"));
    for dir in [&files, &infos] {
        if !make_dir(dir) {
            return Err(io::Error::other(format!("The trash folder {} can not be used.", dir.display())));
        }
    }
    let shown = can.top.as_deref().and_then(|top| original.strip_prefix(top).ok()).unwrap_or(&original);
    let text = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", encode(shown.as_os_str().as_bytes()), now());
    let is_dir = std::fs::symlink_metadata(&item)?.is_dir();
    let (stem, ext) = names::split(sys::name(&original), is_dir);
    for n in 1.. {
        let middle = if n == 1 { String::new() } else { format!(".{n}") };
        let name = names::join(stem, &middle, ext, names::MAX - ".trashinfo".len());
        let info = info_path(&infos, &name);
        let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&info) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            opened => opened?,
        };
        let target = files.join(&name);
        match file.write_all(text.as_bytes()).and_then(|()| relocate(&item, &target)) {
            Ok(()) => return Ok(target),
            Err(e) => {
                let _ = std::fs::remove_file(&info);
                // A file without an info file was already there under this name.
                if e.kind() != ErrorKind::AlreadyExists {
                    return Err(e);
                }
            }
        }
    }
    unreachable!()
}

fn info_path(infos: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let mut name = name.to_owned();
    name.push(".trashinfo");
    infos.join(name)
}

fn info_file(file: &Path) -> Option<PathBuf> {
    let files = file.parent().filter(|p| p.ends_with("files"))?;
    Some(info_path(&files.with_file_name("info"), file.file_name()?))
}

/// Where a file in a trash can came from and when; `Entry::path()` of a trash listing is what to pass.
pub fn info(file: &Path) -> Option<Info> {
    let text = std::fs::read(info_file(file)?).ok()?;
    let value = |key: &[u8]| text.split(|&b| b == b'\n').find_map(|l| l.strip_prefix(key)).map(|v| v.trim_ascii());
    let path = PathBuf::from(OsString::from_vec(decode(value(b"Path=")?)));
    let can = file.parent()?.parent()?;
    let top = match (can.file_name()?.as_bytes(), can.parent()?) {
        (name, top) if name.starts_with(b".Trash-") => Some(top),
        (_, shared) if shared.ends_with(".Trash") => shared.parent(),
        _ => None,
    };
    let original = match top {
        // The file may come from a stranger's drive: it must not name a place outside of it.
        Some(top) if path.components().all(|c| matches!(c, Component::Normal(_))) => top.join(path),
        None if path.is_absolute() => path,
        _ => return None,
    };
    let deleted = value(b"DeletionDate=").and_then(|d| parse_date(std::str::from_utf8(d).ok()?));
    Some(Info { original, deleted })
}

/// Drops the record of a file that left the can.
pub(crate) fn forget(file: &Path) {
    if let Some(info) = info_file(file) {
        let _ = std::fs::remove_file(info);
    }
}

/// Everything in every trash can. `Entry::path()` is the file inside the can.
pub fn entries() -> Result<Vec<Entry>> {
    Ok(cans().iter().filter_map(|c| crate::list::list_dir(&c.dir.join("files")).ok()).flatten().collect())
}

/// Records whose file is gone, left behind by a crash.
pub(crate) fn sweep() {
    for can in cans() {
        for info in std::fs::read_dir(can.dir.join("info")).into_iter().flatten().flatten() {
            let name = info.file_name();
            if let Some(name) = name.as_bytes().strip_suffix(b".trashinfo")
                && !sys::exists(&can.dir.join("files").join(std::ffi::OsStr::from_bytes(name)))
            {
                let _ = std::fs::remove_file(info.path());
            }
        }
    }
}

fn encode(path: &[u8]) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
    }
    out
}

fn decode(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let hex = text.get(i + 1..i + 3).filter(|_| text[i] == b'%').and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(text[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    out
}

fn now() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let t = crate::format::local_time(now);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec)
}

fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.split(['-', 'T', ':']).map(|p| p.parse::<i32>().ok());
    let mut next = || parts.next().flatten();
    let (year, month, day, hour, min, sec) = (next()?, next()?, next()?, next()?, next()?, next()?);
    // SAFETY: an all-zero tm is valid.
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    (t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec, t.tm_isdst) = (year - 1900, month - 1, day, hour, min, sec, -1);
    // SAFETY: `t` is a live tm.
    Some(unsafe { libc::mktime(&mut t) }).filter(|&s| s != -1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn paths_and_dates_survive() {
        let odd = b"/a b/100%/\xff\xc3\xa9\n.txt";
        assert_eq!(decode(encode(odd).as_bytes()), odd);
        assert_eq!(encode("/a b".as_bytes()), "/a%20b");
        let stamp = now();
        let t = crate::format::local_time(parse_date(&stamp).unwrap());
        assert_eq!(stamp[14..], format!("{:02}:{:02}", t.tm_min, t.tm_sec));
        assert_eq!(parse_date("nonsense"), None);
    }

    #[test]
    fn a_drive_can_is_checked() {
        let t = tempfile::tempdir().unwrap();
        let top = t.path();
        let uid = sys::uid();
        assert_eq!(drive_can(top, uid, false), None);
        let own = top.join(format!(".Trash-{uid}"));
        assert_eq!(drive_can(top, uid, true), Some(own.clone()));
        // Without the sticky bit the shared can is not safe to use.
        let shared = top.join(".Trash");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, PermissionsExt::from_mode(0o777)).unwrap();
        assert_eq!(drive_can(top, uid, true), Some(own.clone()));
        std::fs::set_permissions(&shared, PermissionsExt::from_mode(0o1777)).unwrap();
        assert_eq!(drive_can(top, uid, true), Some(shared.join(uid.to_string())));
        // Nor is a link, wherever it leads.
        std::fs::rename(&shared, top.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink("elsewhere", &shared).unwrap();
        assert_eq!(drive_can(top, uid, true), Some(own.clone()));
        std::fs::remove_dir(&own).unwrap();
        std::os::unix::fs::symlink("elsewhere", &own).unwrap();
        assert_eq!(drive_can(top, uid, true), None);
    }

    #[test]
    fn a_strange_record_can_not_escape_its_drive() {
        let t = tempfile::tempdir().unwrap();
        let can = t.path().join(".Trash-7");
        std::fs::create_dir_all(can.join("info")).unwrap();
        let read = |path: &str| {
            std::fs::write(can.join("info/x.trashinfo"), format!("[Trash Info]\nPath={path}\nDeletionDate=2026-01-02T03:04:05\n")).unwrap();
            info(&can.join("files/x")).map(|i| i.original)
        };
        assert_eq!(read("docs/a%20b"), Some(t.path().join("docs/a b")));
        assert_eq!(read("../../etc/passwd"), None);
        assert_eq!(read("/etc/passwd"), None);
    }
}
