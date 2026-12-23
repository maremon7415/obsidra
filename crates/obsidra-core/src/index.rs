//! A list of the names, sizes and dates below the user's folders, so that a search over everything does not
//! read the disk. It is one file in the cache folder, for nobody but the user, mapped into memory while someone
//! searches and let go a minute later. A damaged or older file counts as none.
//!
//! The file: a head, what was listed (JSON), the folders in the order they were walked, the entries folder by
//! folder in the order of their names, and all names in a row. The folders inside one folder follow each other in
//! the order of their entries, so nothing has to be stored to get from an entry to its folder and back.

use crate::t;
use crate::search::{Query, glob};
use crate::{Cancel, wire};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// The last byte is the version of the format.
const MAGIC: &[u8; 8] = b"obsidix\x01";
const HEAD: usize = 48;
const FOLDER: usize = 24;
const ENTRY: usize = 17;
const NONE: u32 = u32::MAX;
const NAME: &str = "names";
/// How long the list stays in memory after a search.
const KEPT: Duration = Duration::from_secs(60);
/// A file changed in place leaves the date of its folder alone. Those that changed in this time are looked at again.
// shortcut: an older file changed in place keeps its old size and date here until its folder changes or the list is built again.
const LIVELY: i64 = 60 * 86_400;

const DIR: u8 = 1;
const LINK: u8 = 2;
/// Its name or that of a folder above starts with a dot.
const HIDDEN: u8 = 4;
/// A folder that is listed but not looked into.
const CLOSED: u8 = 8;

/// Marks a folder as a cache, by an agreement many programs keep to: https://bford.info/cachedir
pub const CACHE_MARK: &str = "CACHEDIR.TAG";

/// What is left out at first. A line is the end of a path, may have `*` and `?`, and means a whole path when it
/// starts with `/` or `~/`. The mark leaves out every folder that has such a file in it.
pub fn usual_skips() -> Vec<String> {
    [CACHE_MARK, ".cache", ".git/objects", "node_modules", "__pycache__", "~/.local/share/Trash", ".Trash-*", "$RECYCLE.BIN", "System Volume Information"].map(Into::into).into()
}

/// What to list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(with = "paths")]
    pub roots: Vec<PathBuf>,
    pub skip: Vec<String>,
}

mod paths {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct One(#[serde(with = "wire")] PathBuf);

    pub fn serialize<S: serde::Serializer>(all: &[PathBuf], to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(all.iter().map(|p| One(p.clone())))
    }

    pub fn deserialize<'d, D: serde::Deserializer<'d>>(from: D) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<One>::deserialize(from)?.into_iter().map(|o| o.0).collect())
    }
}

// ---- the file

struct Map {
    at: *const u8,
    len: usize,
}

// SAFETY: the memory is only ever read.
unsafe impl Send for Map {}
unsafe impl Sync for Map {}

impl Map {
    fn new(file: &File) -> io::Result<Map> {
        let len = file.metadata()?.len() as usize;
        if len < HEAD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: a new private mapping. The file is replaced by renaming and never cut short, so it stays readable.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(Map { at: at.cast(), len }) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: exactly what `new` mapped, and nobody has a slice of it any more.
        unsafe { libc::munmap(self.at.cast_mut().cast(), self.len) };
    }
}

impl std::ops::Deref for Map {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: mapped readable for as long as `self` lives.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("eight bytes"))
}

#[derive(Clone, Copy)]
struct Folder {
    parent: u32,
    /// Its own entry; roots have none.
    entry: u32,
    first: u32,
    /// The first folder inside.
    child: u32,
    /// When it last changed, in nanoseconds; 0 makes the next refresh read it again.
    time: i64,
}

impl Folder {
    fn read(b: &[u8]) -> Folder {
        Folder { parent: u32_at(b, 0), entry: u32_at(b, 4), first: u32_at(b, 8), child: u32_at(b, 12), time: u64_at(b, 16) as i64 }
    }

    fn write(&self, out: &mut Vec<u8>) {
        [self.parent, self.entry, self.first, self.child].iter().for_each(|n| out.extend(n.to_le_bytes()));
        out.extend(self.time.to_le_bytes());
    }
}

#[derive(Clone, Copy)]
struct Item<'a> {
    name: &'a [u8],
    size: u64,
    /// Seconds since the epoch.
    time: u32,
    flags: u8,
}

pub struct Index {
    map: Map,
    plan: Plan,
    folders: usize,
    entries: usize,
    /// Where the parts begin.
    at: [usize; 3],
}

/// One find: how well it fits, less is better, and where it is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    rank: u32,
    entry: u32,
    folder: u32,
}

/// What Preferences say about the list.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    pub files: usize,
    pub bytes: u64,
    /// When it was last known to be right.
    pub at: SystemTime,
    pub plan: Plan,
}

impl Index {
    /// None when there is no list, or none that can be trusted.
    pub fn read(dir: &Path) -> Option<Index> {
        let index = Self::unchecked(&File::open(dir.join(NAME)).ok()?)?;
        (blake3::hash(&index.map[24..]).as_bytes()[..16] == index.map[8..24]).then_some(index)
    }

    fn unchecked(file: &File) -> Option<Index> {
        let map = Map::new(file).ok()?;
        if &map[..8] != MAGIC {
            return None;
        }
        let [json, folders, entries] = [24, 28, 32].map(|at| u32_at(&map, at) as usize);
        let first = HEAD.checked_add(json)?;
        let second = first.checked_add((folders + 1).checked_mul(FOLDER)?)?;
        let third = second.checked_add(entries.checked_mul(ENTRY)?)?;
        if third.checked_add(usize::try_from(u64_at(&map, 40)).ok()?)? != map.len {
            return None;
        }
        let plan = serde_json::from_slice(&map[HEAD..first]).ok()?;
        Some(Index { map, plan, folders, entries, at: [first, second, third] })
    }

    fn folder(&self, i: u32) -> Folder {
        Folder::read(&self.map[self.at[0] + i as usize * FOLDER..])
    }

    fn inside(&self, folder: u32) -> std::ops::Range<u32> {
        self.folder(folder).first..self.folder(folder + 1).first
    }

    fn item(&self, i: u32) -> Item<'_> {
        let at = self.at[1] + i as usize * ENTRY;
        let from = if i == 0 { 0 } else { u32_at(&self.map, at - ENTRY) as usize };
        let b = &self.map[at..at + ENTRY];
        Item { name: &self.map[self.at[2] + from..self.at[2] + u32_at(b, 0) as usize], size: u64_at(b, 4), time: u32_at(b, 12), flags: b[16] }
    }

    fn folder_path(&self, folder: u32) -> PathBuf {
        path_of(&self.plan.roots, folder, |f| self.folder(f), |e| self.item(e).name)
    }

    pub fn path(&self, hit: &Hit) -> PathBuf {
        self.folder_path(hit.folder).join(OsStr::from_bytes(self.item(hit.entry).name))
    }

    pub fn is_dir(&self, hit: &Hit) -> bool {
        self.item(hit.entry).flags & DIR != 0
    }

    /// The names of the folders in a folder that were looked into, with their numbers.
    fn open_folders(&self, folder: u32) -> impl Iterator<Item = (&[u8], u32)> {
        self.inside(folder).map(|e| self.item(e)).filter(|i| i.flags & (DIR | CLOSED) == DIR).map(|i| i.name).zip(self.folder(folder).child..)
    }

    /// The folders from a root down to `path`, as far as they are listed.
    fn trail(&self, path: &Path) -> Vec<u32> {
        let root = (0..self.plan.roots.len()).filter(|&r| path.starts_with(&self.plan.roots[r])).max_by_key(|&r| self.plan.roots[r].as_os_str().len());
        let Some(root) = root else { return vec![] };
        let mut trail = vec![root as u32];
        for part in path.strip_prefix(&self.plan.roots[root]).expect("just checked") {
            match self.open_folders(trail[trail.len() - 1]).find(|(name, _)| *name == part.as_bytes()) {
                Some((_, inside)) => trail.push(inside),
                None => break,
            }
        }
        trail
    }

    fn entry_of(&self, path: &Path) -> Option<u32> {
        let (dir, name) = (path.parent()?, path.file_name()?.as_bytes());
        let folder = *self.trail(dir).last()?;
        let range = self.inside(folder);
        let at = range.start + partition(range.len() as u32, |i| self.item(range.start + i).name < name);
        (at < range.end && self.item(at).name == name && self.folder_path(folder) == dir).then_some(at)
    }

    /// Everything that fits, best first: the name itself, names that start with the words, words in names that do,
    /// then what was opened lately, then what is close to `near`.
    pub(crate) fn find(&self, query: &Query, near: &Path, recent: &[PathBuf], cancel: &Cancel) -> Vec<Hit> {
        const PART: u32 = 8192;
        let near = self.trail(near);
        let recent: HashSet<u32> = recent.iter().filter_map(|p| self.entry_of(p)).collect();
        let parts: Vec<u32> = (0..self.entries as u32).step_by(PART as usize).collect();
        let mut hits: Vec<Hit> = parts.into_par_iter().flat_map_iter(|from| {
            let mut found = vec![];
            if cancel.is_cancelled() {
                return found;
            }
            let mut folder = partition(self.folders as u32, |f| self.folder(f).first <= from) - 1;
            let mut end = self.folder(folder + 1).first;
            let mut far = None;
            let mut lower = String::new();
            for entry in from..(from + PART).min(self.entries as u32) {
                while entry >= end {
                    folder += 1;
                    end = self.folder(folder + 1).first;
                    far = None;
                }
                let item = self.item(entry);
                if item.flags & HIDDEN != 0 && !query.hidden || item.flags & LINK != 0 && !query.content.is_empty() {
                    continue;
                }
                lower.clear();
                match std::str::from_utf8(item.name) {
                    Ok(name) if name.is_ascii() => {
                        lower.push_str(name);
                        lower.make_ascii_lowercase();
                    }
                    _ => lower = String::from_utf8_lossy(item.name).to_lowercase(),
                }
                // The size and the date of a link are those of what it leads to, which is looked at later.
                if query.name_fits(&lower, item.flags & DIR != 0) && (item.flags & LINK != 0 || query.facts_fit(item.size, item.time.into())) {
                    let far = *far.get_or_insert_with(|| self.distance(folder, &near));
                    found.push(Hit { rank: query.class(&lower) << 17 | u32::from(!recent.contains(&entry)) << 16 | far, entry, folder });
                }
            }
            found
        }).collect();
        hits.par_sort_unstable();
        hits
    }

    /// Steps from the end of a trail up and down to a folder.
    fn distance(&self, mut folder: u32, near: &[u32]) -> u32 {
        let mut steps = 0;
        loop {
            if let Some(at) = near.iter().position(|&n| n == folder) {
                return (steps + (near.len() - 1 - at) as u32).min(0xFFFF);
            }
            folder = self.folder(folder).parent;
            if folder == NONE {
                return (steps + near.len() as u32).min(0xFFFF);
            }
            steps += 1;
        }
    }
}

/// The first of `0..n` that is not `before`, when all that are come first.
fn partition(n: u32, before: impl Fn(u32) -> bool) -> u32 {
    let (mut low, mut high) = (0, n);
    while low < high {
        let mid = low + (high - low) / 2;
        if before(mid) { low = mid + 1 } else { high = mid }
    }
    low
}

fn path_of<'a>(roots: &[PathBuf], mut folder: u32, of: impl Fn(u32) -> Folder, name: impl Fn(u32) -> &'a [u8]) -> PathBuf {
    let mut names = vec![];
    loop {
        let f = of(folder);
        if f.parent == NONE {
            break;
        }
        names.push(name(f.entry));
        folder = f.parent;
    }
    let mut path = roots[folder as usize].clone();
    path.extend(names.iter().rev().map(|n| OsStr::from_bytes(n)));
    path
}

// ---- making it

pub struct Seen {
    pub name: OsString,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub time: i64,
}

/// Where the names come from: the real disk, or a made-up one for tests and measurements.
pub trait Disk {
    /// When something in the folder last changed, in nanoseconds; None when it can't be reached.
    fn changed(&self, dir: &Path) -> Option<i64>;
    fn list(&self, dir: &Path) -> Vec<Seen>;
    /// Size and date of one file.
    fn look(&self, file: &Path) -> Option<(u64, i64)>;
}

pub struct Real;

impl Disk for Real {
    fn changed(&self, dir: &Path) -> Option<i64> {
        let m = fs::symlink_metadata(dir).ok()?;
        // Permissions count as well: they decide what can be read. Unpacking programs set the date back, but not this one.
        Some((m.mtime() * 1_000_000_000 + m.mtime_nsec()).max(m.ctime() * 1_000_000_000 + m.ctime_nsec()))
    }

    fn list(&self, dir: &Path) -> Vec<Seen> {
        let Ok(names) = fs::read_dir(dir) else { return vec![] };
        names.flatten().filter_map(|e| {
            let m = e.metadata().ok()?;
            Some(Seen { name: e.file_name(), dir: m.is_dir(), link: m.is_symlink(), size: if m.is_file() { m.len() } else { 0 }, time: m.mtime() })
        }).collect()
    }

    fn look(&self, file: &Path) -> Option<(u64, i64)> {
        fs::symlink_metadata(file).ok().map(|m| (m.len(), m.mtime()))
    }
}

#[derive(Default)]
struct Made {
    folders: Vec<Folder>,
    entries: Vec<u8>,
    names: Vec<u8>,
}

impl Made {
    fn count(&self) -> u32 {
        (self.entries.len() / ENTRY) as u32
    }

    fn push(&mut self, item: Item) -> Result<()> {
        self.names.extend(item.name);
        // The numbers in the file have 32 bits. That is some two hundred million files.
        let end = u32::try_from(self.names.len()).ok().filter(|_| self.count() < NONE - 1).context(t!("There are too many files to list"))?;
        self.entries.extend(end.to_le_bytes());
        self.entries.extend(item.size.to_le_bytes());
        self.entries.extend(item.time.to_le_bytes());
        self.entries.push(item.flags);
        Ok(())
    }

    fn name(&self, i: u32) -> &[u8] {
        let end = |i: u32| u32_at(&self.entries, i as usize * ENTRY) as usize;
        &self.names[if i == 0 { 0 } else { end(i - 1) }..end(i)]
    }

    fn path(&self, roots: &[PathBuf], folder: u32) -> PathBuf {
        path_of(roots, folder, |f| self.folders[f as usize], |e| self.name(e))
    }
}

struct Skips {
    ends: Vec<Vec<Vec<char>>>,
    whole: Vec<PathBuf>,
    marked: bool,
}

impl Skips {
    fn new(skip: &[String], home: &Path) -> Skips {
        let mut all = Skips { ends: vec![], whole: vec![], marked: false };
        for line in skip.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
            if line == CACHE_MARK {
                all.marked = true;
            } else if let Some(rest) = line.strip_prefix("~/") {
                all.whole.push(home.join(rest));
            } else if line.starts_with('/') {
                all.whole.push(line.into());
            } else {
                all.ends.push(line.trim_end_matches('/').split('/').rev().map(|p| p.chars().collect()).collect());
            }
        }
        all
    }

    fn has(&self, path: &Path) -> bool {
        self.whole.iter().any(|w| w == path)
            || self.ends.iter().any(|end| {
                let mut parts = path.components().rev();
                end.iter().all(|p| parts.next().is_some_and(|c| glob(p, &c.as_os_str().to_string_lossy())))
            })
    }
}

fn seconds(now: SystemTime) -> i64 {
    now.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Goes through all folders. Those that did not change since `old` are copied from it. The second value tells
/// whether anything is different. None when it was cancelled.
fn walk(disk: &dyn Disk, plan: &Plan, stop: &HashSet<PathBuf>, old: Option<&Index>, count: &AtomicU64, cancel: &Cancel) -> Result<Option<(Made, bool)>> {
    let skips = Skips::new(&plan.skip, &home());
    let old = old.filter(|o| o.plan.skip == plan.skip);
    let now = seconds(SystemTime::now());
    let mut made = Made::default();
    let mut different = old.is_none_or(|o| o.plan != *plan);
    // The number each folder had in the old list.
    let mut was: Vec<u32> = vec![];
    for root in &plan.roots {
        made.folders.push(Folder { parent: NONE, entry: NONE, first: 0, child: 0, time: 0 });
        was.push(old.and_then(|o| o.plan.roots.iter().position(|r| r == root)).map_or(NONE, |i| i as u32));
    }
    let mut at = 0;
    while at < made.folders.len() {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let path = made.path(&plan.roots, at as u32);
        let time = disk.changed(&path).unwrap_or(0);
        let hidden = match made.folders[at].entry {
            NONE => 0,
            entry => made.entries[entry as usize * ENTRY + 16] & HIDDEN,
        };
        let first = made.count();
        let child = made.folders.len() as u32;
        // A clock tick may hold several changes: a folder that changed just now is read again next time.
        made.folders[at] = Folder { first, child, time: if time / 1_000_000_000 > now - 2 { 0 } else { time }, ..made.folders[at] };
        let before = old.filter(|_| was[at] != NONE).map(|o| (o, was[at]));
        let mut open = |made: &mut Made, was_open: Option<u32>, flags: &mut u8, name: &[u8]| {
            let inside = path.join(OsStr::from_bytes(name));
            // Another disk is listed on its own, if at all.
            if stop.contains(&inside) || plan.roots.contains(&inside) || skips.has(&inside) {
                *flags |= CLOSED;
            } else {
                *flags &= !CLOSED;
                made.folders.push(Folder { parent: at as u32, entry: made.count(), first: 0, child: 0, time: 0 });
                was.push(was_open.unwrap_or(NONE));
            }
        };
        match before.filter(|(o, id)| time != 0 && o.folder(*id).time == time) {
            Some((o, id)) => {
                let mut numbers = o.folder(id).child..;
                for item in o.inside(id).map(|e| o.item(e)) {
                    let mut new = item;
                    if item.flags & DIR != 0 {
                        let number = if item.flags & CLOSED == 0 { numbers.next() } else { None };
                        open(&mut made, number, &mut new.flags, item.name);
                    } else if item.flags & LINK == 0 && i64::from(item.time) > now - LIVELY
                        && let Some((size, time)) = disk.look(&path.join(OsStr::from_bytes(item.name)))
                    {
                        (new.size, new.time) = (size, time.clamp(0, NONE.into()) as u32);
                    }
                    different |= (new.size, new.time, new.flags) != (item.size, item.time, item.flags);
                    made.push(new)?;
                }
            }
            None => {
                different = true;
                let mut items = if time == 0 { vec![] } else { disk.list(&path) };
                if skips.marked && made.folders[at].parent != NONE && items.iter().any(|i| i.name == CACHE_MARK) {
                    items.clear();
                }
                items.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                // Both are in the order of the names.
                let mut known = before.into_iter().flat_map(|(o, id)| o.open_folders(id)).peekable();
                for seen in items {
                    let name = seen.name.as_bytes();
                    let mut flags = hidden | if name.starts_with(b".") { HIDDEN } else { 0 } | if seen.link { LINK } else { 0 };
                    if seen.dir {
                        flags |= DIR;
                        while known.next_if(|(n, _)| *n < name).is_some() {}
                        open(&mut made, known.next_if(|(n, _)| *n == name).map(|k| k.1), &mut flags, name);
                    }
                    made.push(Item { name, size: seen.size, time: seen.time.clamp(0, NONE.into()) as u32, flags })?;
                }
            }
        }
        count.store(made.count().into(), Relaxed);
        at += 1;
    }
    Ok(Some((made, different)))
}

/// Held while the file is put in place or taken away, so a list that was deleted does not come back.
static GATE: Mutex<()> = Mutex::new(());

#[derive(Debug, PartialEq)]
pub enum Done {
    /// The list was right already.
    Same,
    New,
    Cancelled,
    /// Another window of another Obsidra is doing it.
    Busy,
}

/// Brings the list in `dir` up to date, or makes it; `anew` does not believe the old one. `stop` are places to stay
/// out of, `count` tells how many files were listed so far. Takes long: give it a thread of its own.
pub fn refresh(dir: &Path, disk: &dyn Disk, plan: &Plan, stop: &HashSet<PathBuf>, anew: bool, count: &AtomicU64, cancel: &Cancel) -> Result<Done> {
    let failed = || t!("Could not keep the list of your files");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(failed)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).with_context(failed)?;
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(dir.join("lock")).with_context(failed)?;
    // One that was cancelled a moment ago needs a little time to stop.
    let mut tries = 0;
    while lock.try_lock().is_err() {
        tries += 1;
        if tries > 20 || cancel.is_cancelled() {
            return Ok(Done::Busy);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let old = if anew { None } else { Index::read(dir) };
    let Some((made, different)) = walk(disk, plan, stop, old.as_ref(), count, cancel)? else { return Ok(Done::Cancelled) };
    if !different {
        // Its date tells when it was last right.
        File::open(dir.join(NAME)).and_then(|f| f.set_modified(SystemTime::now())).with_context(failed)?;
        return Ok(Done::Same);
    }
    drop(old);
    let new = dir.join("names.new");
    let _ = fs::remove_file(&new);
    let written = write(&new, plan, &made);
    let _gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
    if written.is_err() || cancel.is_cancelled() {
        let _ = fs::remove_file(&new);
        return written.with_context(failed).map(|()| Done::Cancelled);
    }
    fs::rename(&new, dir.join(NAME)).with_context(failed)?;
    Ok(Done::New)
}

fn write(file: &Path, plan: &Plan, made: &Made) -> Result<()> {
    let json = serde_json::to_vec(plan)?;
    let mut folders = Vec::with_capacity((made.folders.len() + 1) * FOLDER);
    made.folders.iter().for_each(|f| f.write(&mut folders));
    // One more tells where the last one ends.
    Folder { parent: NONE, entry: NONE, first: made.count(), child: made.folders.len() as u32, time: 0 }.write(&mut folders);
    let mut counts = vec![];
    [json.len() as u32, made.folders.len() as u32, made.count(), 0].iter().for_each(|n| counts.extend(n.to_le_bytes()));
    counts.extend((made.names.len() as u64).to_le_bytes());
    let parts = [&counts[..], &json, &folders, &made.entries, &made.names];
    let mut sum = blake3::Hasher::new();
    parts.iter().for_each(|p| _ = sum.update(p));
    let mut out = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file)?;
    out.write_all(MAGIC)?;
    out.write_all(&sum.finalize().as_bytes()[..16])?;
    parts.iter().try_for_each(|p| out.write_all(p))?;
    Ok(())
}

// ---- the one of the user

/// Where the list is kept.
pub fn dir() -> PathBuf {
    let set = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    set("XDG_CACHE_HOME").or_else(|| Some(set("HOME")?.join(".cache"))).unwrap_or_else(std::env::temp_dir).join("obsidra/index")
}

struct Held {
    index: Arc<Index>,
    file: (u64, u64),
    used: Instant,
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);

/// The list, from memory when the last search was less than a minute ago.
pub fn open() -> Option<Arc<Index>> {
    let dir = dir();
    let meta = fs::metadata(dir.join(NAME)).ok()?;
    let file = (meta.ino(), meta.size());
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = held.as_mut().filter(|h| h.file == file) {
        h.used = Instant::now();
        return Some(h.index.clone());
    }
    let index = Arc::new(Index::read(&dir)?);
    let watched = held.replace(Held { index: index.clone(), file, used: Instant::now() }).is_some();
    if !watched {
        std::thread::spawn(|| loop {
            let left = {
                let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
                let left = held.as_ref().map_or(Duration::ZERO, |h| KEPT.saturating_sub(h.used.elapsed()));
                if left.is_zero() {
                    held.take();
                    return;
                }
                left
            };
            std::thread::sleep(left);
        });
    }
    Some(index)
}

/// What there is, without reading all of it.
pub fn about() -> Option<About> {
    let file = File::open(dir().join(NAME)).ok()?;
    let meta = file.metadata().ok()?;
    let index = Index::unchecked(&file)?;
    Some(About { files: index.entries, bytes: meta.len(), at: meta.modified().ok()?, plan: index.plan.clone() })
}

/// Takes the list away. Cancel a refresh first, or it writes a new one.
pub fn delete() -> Result<()> {
    let _gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
    HELD.lock().unwrap_or_else(|e| e.into_inner()).take();
    match fs::remove_dir_all(dir()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => bail!(t!("Could not delete the list of your files: {e}", e)),
        _ => Ok(()),
    }
}

/// From here on this thread only gets what nobody else wants of the disk and the processor.
pub fn step_back() {
    // SAFETY: plain calls about the calling thread. 1 is "this thread", 3 the idle class.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
        libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
    }
}

// ---- where files are

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    Home,
    Drive,
    Removable,
    Network,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    pub kind: PlaceKind,
}

/// In a debug build, folders that play the home folder and the local drives, so that a test never lists the real ones.
fn pretended() -> Option<Vec<PathBuf>> {
    let set = std::env::var_os("OBSIDRA_INDEX_HOME").filter(|_| cfg!(debug_assertions))?;
    Some(std::env::split_paths(&set).collect())
}

/// A debug build lists nothing before it is told what plays the home folder.
pub fn possible() -> bool {
    !cfg!(debug_assertions) || pretended().is_some()
}

/// The home folder, for a search over everything.
pub fn home() -> PathBuf {
    pretended().and_then(|p| p.into_iter().next()).or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_default()
}

/// The home folder and the drives that hold the user's own files, and every place where some file system begins.
pub fn places() -> (Vec<Place>, HashSet<PathBuf>) {
    if let Some(all) = pretended() {
        let kind = |i| if i == 0 { PlaceKind::Home } else { PlaceKind::Drive };
        let places: Vec<_> = all.into_iter().enumerate().filter(|(i, p)| *i == 0 || p.is_dir()).map(|(i, path)| Place { path, kind: kind(i) }).collect();
        return (places, HashSet::new());
    }
    from_table(&fs::read_to_string("/proc/self/mounts").unwrap_or_default(), &home(), |device| {
        let real = fs::canonicalize(device).unwrap_or_else(|_| device.into());
        real.file_name().is_some_and(|n| is_removable(n, 0))
    })
}

/// By what the system says about the disk; for an encrypted one, about the disk below it.
fn is_removable(device: &OsStr, depth: u8) -> bool {
    let Ok(at) = fs::canonicalize(Path::new("/sys/class/block").join(device)) else { return false };
    let says = |p: &Path| fs::read_to_string(p.join("removable")).is_ok_and(|s| s.trim() == "1");
    at.to_string_lossy().contains("/usb") || says(&at) || at.parent().is_some_and(says)
        || depth < 4 && fs::read_dir(at.join("slaves")).is_ok_and(|all| all.flatten().any(|s| is_removable(&s.file_name(), depth + 1)))
}

fn from_table(table: &str, home: &Path, removable: impl Fn(&str) -> bool) -> (Vec<Place>, HashSet<PathBuf>) {
    let lines: Vec<(&str, PathBuf, &str)> = table.lines().filter_map(|line| {
        let mut parts = line.split(' ');
        let (from, at, kind) = (parts.next()?, parts.next()?, parts.next()?);
        Some((from, at.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\").into(), kind))
    }).collect();
    let mut places = vec![Place { path: home.into(), kind: PlaceKind::Home }];
    // The disk of the system, or of the home folder, shows up in more places than one.
    let own: HashSet<&str> = lines.iter().filter(|(_, at, _)| home.starts_with(at) || ["/boot", "/efi", "/usr", "/var"].iter().any(|s| at.starts_with(s))).map(|l| l.0).collect();
    for (from, at, kind) in &lines {
        let network = ["nfs", "nfs4", "cifs", "smb3", "fuse.sshfs", "fuse.rclone"].contains(kind);
        let disk = from.starts_with("/dev/") && !from.starts_with("/dev/loop") && !own.contains(from) && !at.starts_with("/boot") && !at.starts_with("/efi");
        if (network || disk) && !places.iter().any(|p| p.path == *at) {
            places.push(Place { path: at.clone(), kind: if network { PlaceKind::Network } else if removable(from) { PlaceKind::Removable } else { PlaceKind::Drive } });
        }
    }
    (places, lines.into_iter().map(|l| l.1).collect())
}

#[cfg(test)]
mod tests;
