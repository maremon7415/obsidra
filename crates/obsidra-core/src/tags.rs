//! Colour tags. They live on the file itself in the `user.xdg.tags` attribute, where Dolphin keeps
//! them too, so they follow a file when it moves. An index of tagged paths makes them listable, and
//! holds the tags of files on disks that have no attributes.

use crate::{mark, t};
use crate::{Entry, list};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::ffi::{CString, OsStr};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const TAGS: [&str; 7] = [mark!("Red"), mark!("Orange"), mark!("Yellow"), mark!("Green"), mark!("Blue"), mark!("Purple"), mark!("Gray")];

const ATTRIBUTE: &std::ffi::CStr = c"user.xdg.tags";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Record {
    tags: Vec<u8>,
    /// The file's own attribute could not be written: these tags are all there is.
    only_here: bool,
    /// Finds the file again after a rename.
    device: u64,
    inode: u64,
}

#[derive(Default)]
struct Index {
    file: PathBuf,
    records: BTreeMap<PathBuf, Record>,
    dirty: bool,
}

static INDEX: Mutex<Option<Index>> = Mutex::new(None);

/// `OBSIDRA_CONFIG_DIR` keeps tests away from the real index.
fn index_file() -> PathBuf {
    let dir = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let data = || dir("XDG_DATA_HOME").or_else(|| Some(dir("HOME")?.join(".local/share"))).unwrap_or_else(std::env::temp_dir).join("obsidra");
    dir("OBSIDRA_CONFIG_DIR").unwrap_or_else(data).join("tags")
}

impl Index {
    /// One record after another: tags as digits, whether they are only here, device, inode, path, NUL.
    fn open(file: PathBuf) -> Index {
        let bytes = std::fs::read(&file).unwrap_or_default();
        let record = |line: &[u8]| {
            let mut fields = line.splitn(5, |&b| b == b' ');
            let mut text = || std::str::from_utf8(fields.next()?).ok();
            let tags = text()?.bytes().filter_map(|b| b.checked_sub(b'0').filter(|t| usize::from(*t) < TAGS.len())).collect();
            let (only_here, device, inode) = (text()? == "1", text()?.parse().ok()?, text()?.parse().ok()?);
            Some((PathBuf::from(OsStr::from_bytes(fields.next()?)), Record { tags, only_here, device, inode }))
        };
        Index { records: bytes.split(|&b| b == 0).filter_map(record).collect(), file, dirty: false }
    }

    fn save(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let mut out = vec![];
        for (path, r) in &self.records {
            out.extend(r.tags.iter().map(|t| t + b'0'));
            out.extend(format!(" {} {} {} ", r.only_here as u8, r.device, r.inode).bytes());
            out.extend(path.as_os_str().as_bytes());
            out.push(0);
        }
        std::fs::create_dir_all(self.file.parent().expect("has a folder"))?;
        let tmp = self.file.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, out)?;
        std::fs::rename(tmp, &self.file)?;
        self.dirty = false;
        Ok(())
    }

    fn put(&mut self, path: &Path, tags: &[u8], only_here: bool) {
        let Ok(meta) = path.symlink_metadata() else { return };
        let new = Record { tags: tags.into(), only_here, device: meta.dev(), inode: meta.ino() };
        if tags.is_empty() {
            self.dirty |= self.records.remove(path).is_some();
        } else if self.records.get(path) != Some(&new) {
            self.records.insert(path.into(), new);
            self.dirty = true;
        }
    }
}

/// What the file says now, or None when it is gone.
fn check(path: &Path, r: &Record) -> Option<Vec<u8>> {
    let id = inode(path)?;
    if !r.only_here {
        return Some(read(path).map(|t| colours(&t)).unwrap_or_default());
    }
    // Another file under the old name does not inherit the tags.
    (id == (r.device, r.inode)).then(|| r.tags.clone())
}

fn with<T>(f: impl FnOnce(&mut Index) -> T) -> T {
    f(INDEX.lock().unwrap().get_or_insert_with(|| Index::open(index_file())))
}

fn read(path: &Path) -> io::Result<String> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut buf = vec![0u8; 4096];
    // SAFETY: both strings end in NUL and the length is that of `buf`.
    let n = unsafe { libc::lgetxattr(path.as_ptr(), ATTRIBUTE.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    buf.truncate(usize::try_from(n).map_err(|_| io::Error::last_os_error())?);
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: strings end in NUL, and the value is passed with its length.
    let done = unsafe {
        if text.is_empty() {
            libc::lremovexattr(path.as_ptr(), ATTRIBUTE.as_ptr())
        } else {
            libc::lsetxattr(path.as_ptr(), ATTRIBUTE.as_ptr(), text.as_ptr().cast(), text.len(), 0)
        }
    };
    let e = io::Error::last_os_error();
    if done == 0 || (text.is_empty() && e.raw_os_error() == Some(libc::ENODATA)) { Ok(()) } else { Err(e) }
}

fn colour(name: &str) -> Option<u8> {
    TAGS.iter().position(|t| t.eq_ignore_ascii_case(name.trim())).map(|i| i as u8)
}

fn colours(text: &str) -> Vec<u8> {
    let mut found: Vec<u8> = text.split(',').filter_map(colour).collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The tags of a file, as indexes into `TAGS`.
pub fn of(path: &Path) -> Vec<u8> {
    let own = read(path).map(|t| colours(&t));
    with(|index| match own {
        // Tagged by another program, or moved here: remember where it is.
        Ok(tags) if !tags.is_empty() => {
            index.put(path, &tags, false);
            tags
        }
        _ => index.records.get(path).filter(|r| r.only_here).and_then(|r| check(path, r)).unwrap_or_default(),
    })
}

/// Replaces the colour tags. Tags other programs put there stay.
pub fn set(path: &Path, tags: &[u8]) -> Result<()> {
    if tags.iter().any(|&t| usize::from(t) >= TAGS.len()) {
        bail!(t!("There is no such tag"));
    }
    path.symlink_metadata().with_context(|| t!("Could not tag {path}", path = path.display()))?;
    let old = read(path).unwrap_or_default();
    let others = old.split(',').map(str::trim).filter(|t| !t.is_empty() && colour(t).is_none());
    let names: Vec<&str> = others.chain(tags.iter().map(|&t| TAGS[usize::from(t)])).collect();
    let only_here = write(path, &names.join(",")).is_err();
    with(|index| {
        index.put(path, tags, only_here);
        index.save()
    })
    .context(t!("Could not save the tag"))
}

/// Tell the index about a move or rename made here, so files on disks without attributes keep their tags.
pub fn moved(from: &Path, to: &Path) {
    with(|index| {
        let below: Vec<PathBuf> = index.records.range(from.to_path_buf()..).map(|(p, _)| p).take_while(|p| p.starts_with(from)).cloned().collect();
        for old in below {
            let new = old.strip_prefix(from).map(|rest| if rest.as_os_str().is_empty() { to.into() } else { to.join(rest) }).expect("just checked");
            let mut record = index.records.remove(&old).expect("just listed");
            // Another disk gives the file another number.
            if let Ok(meta) = new.symlink_metadata() {
                (record.device, record.inode) = (meta.dev(), meta.ino());
            }
            index.records.insert(new, record);
            index.dirty = true;
        }
        let _ = index.save();
    });
}

/// Every file known to have this tag. Files that were renamed in their folder are found again;
/// missing ones are left out but remembered, since their disk may only be unplugged.
pub fn entries(tag: &str) -> Result<Vec<Entry>> {
    let wanted = colour(tag).with_context(|| t!("There is no tag {tag}", tag))?;
    let known = with(|index| index.records.clone());
    let mut found = BTreeMap::new();
    for (old, record) in known {
        let (path, tags) = match check(&old, &record) {
            Some(tags) => (old.clone(), tags),
            None => {
                let Some(new) = renamed(&old, &record) else { continue };
                let tags = if record.only_here { record.tags.clone() } else { read(&new).map(|t| colours(&t)).unwrap_or_default() };
                (new, tags)
            }
        };
        with(|index| {
            if path != old {
                index.records.remove(&old);
                index.dirty = true;
            }
            index.put(&path, &tags, record.only_here);
        });
        if tags.contains(&wanted)
            && let Some(entry) = list::entry_for(&path)
        {
            found.insert(path, entry);
        }
    }
    with(Index::save).context(t!("Could not save the tags"))?;
    Ok(found.into_values().collect())
}

fn inode(path: &Path) -> Option<(u64, u64)> {
    path.symlink_metadata().ok().map(|m| (m.dev(), m.ino()))
}

fn renamed(old: &Path, record: &Record) -> Option<PathBuf> {
    use std::os::unix::fs::DirEntryExt;
    let mut siblings = std::fs::read_dir(old.parent()?).ok()?.flatten();
    siblings.find(|e| e.ino() == record.inode && inode(&e.path()) == Some((record.device, record.inode))).map(|e| e.path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn tags_follow_files() {
        let t = tempfile::tempdir().unwrap();
        // SAFETY: this is the only test that reads the variable.
        unsafe { std::env::set_var("OBSIDRA_CONFIG_DIR", t.path().join("config")) };
        let (a, b) = (t.path().join("a"), t.path().join("b\n odd"));
        fs::write(&a, "").unwrap();
        fs::write(&b, "").unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        let has_attributes = write(&a, "work,red").is_ok();
        let names = |tag: &str| entries(tag).unwrap().into_iter().map(|e| e.path()).collect::<Vec<_>>();

        set(&a, &[0, 4]).unwrap();
        set(&b, &[4]).unwrap();
        assert_eq!((of(&a), of(&b)), (vec![0, 4], vec![4]));
        if has_attributes {
            assert_eq!(read(&a).unwrap(), "work,Red,Blue");
        }
        assert_eq!(names("Blue"), [a.clone(), b.clone()]);
        assert_eq!(names("Red"), std::slice::from_ref(&a));
        assert!(names("Green").is_empty() && entries("Pink").is_err() && set(&a, &[7]).is_err());

        // Renamed by someone else, and read back from disk.
        let c = t.path().join("c");
        fs::rename(&a, &c).unwrap();
        with(|i| *i = Index::open(i.file.clone()));
        assert_eq!(names("Red"), std::slice::from_ref(&c));
        // Moved by us, with its folder.
        let deep = t.path().join("d/c");
        fs::rename(&c, &deep).unwrap();
        moved(&c, &deep);
        fs::rename(t.path().join("d"), t.path().join("e")).unwrap();
        moved(&t.path().join("d"), &t.path().join("e"));
        assert_eq!(names("Red"), [t.path().join("e/c")]);

        // A disk without attributes: only the index knows.
        with(|i| i.put(&b, &[2], true));
        let _ = write(&b, "");
        assert_eq!((of(&b), names("Yellow")), (vec![2], vec![b.clone()]));
        fs::remove_file(&b).unwrap();
        assert!(names("Yellow").is_empty() && of(&b).is_empty());

        set(&t.path().join("e/c"), &[]).unwrap();
        assert!(names("Red").is_empty());
        if has_attributes {
            assert_eq!(read(&t.path().join("e/c")).unwrap(), "work");
        }
    }
}
