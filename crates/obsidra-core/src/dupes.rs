//! Files with the same content: same size first, then the same start and end, then the same hash.

use crate::t;
use crate::ops::sys;
use crate::{Cancel, search};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub path: PathBuf,
    pub modified: i64,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub size: u64,
    /// Oldest first: the likely original.
    pub files: Vec<Copy>,
}

impl Group {
    /// What deleting all but one gives back.
    pub fn wasted(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Files seen so far.
    Looking(u64),
    /// Bytes compared, of how many.
    Comparing(u64, u64),
}

struct Found {
    copy: Copy,
    ino: (u64, u64),
}

type BySize = Mutex<HashMap<u64, Vec<Found>>>;

/// Below this, freeing the copies is not worth the reading.
const MIN_SIZE: u64 = 1024;
/// Compared at each end before the whole file is read.
const ENDS: u64 = 16 << 10;

fn walk<'s>(scope: &rayon::Scope<'s>, dir: PathBuf, found: &'s BySize, seen: &'s AtomicU64, cancel: &'s Cancel) {
    let Ok(items) = std::fs::read_dir(&dir) else { return };
    let mut here = vec![];
    for item in items.flatten() {
        if cancel.is_cancelled() {
            return;
        }
        // Hidden files belong to programs, which expect to find their copies.
        if item.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let Ok(kind) = item.file_type() else { continue };
        if kind.is_dir() {
            scope.spawn(move |s| walk(s, item.path(), found, seen, cancel));
        } else if kind.is_file()
            && let Ok(meta) = item.metadata()
        {
            seen.fetch_add(1, Relaxed);
            if meta.len() >= MIN_SIZE {
                here.push((meta.len(), Found { copy: Copy { path: item.path(), modified: meta.mtime() }, ino: (meta.dev(), meta.ino()) }));
            }
        }
    }
    let mut found = found.lock().unwrap();
    for (size, f) in here {
        found.entry(size).or_default().push(f);
    }
}

fn ends(path: &Path, size: u64) -> std::io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut buf = Vec::with_capacity(2 * ENDS as usize);
    (&mut file).take(ENDS).read_to_end(&mut buf)?;
    if size > ENDS {
        file.seek(SeekFrom::Start(size.saturating_sub(ENDS).max(ENDS)))?;
        file.take(ENDS).read_to_end(&mut buf)?;
    }
    Ok(blake3::hash(&buf).into())
}

/// None when it can't be read, was cancelled, or is not `size` long any more.
fn whole(path: &Path, size: u64, cancel: &Cancel, tick: &(dyn Fn(u64) + Sync)) -> Option<[u8; 32]> {
    let mut file = File::open(path).ok()?;
    let mut hash = blake3::Hasher::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            return (hash.count() == size).then(|| hash.finalize().into());
        }
        if cancel.is_cancelled() {
            return None;
        }
        hash.update(&buf[..n]);
        tick(n as u64);
    }
}

fn split<K: std::hash::Hash + Eq + Send>(files: Vec<Found>, key: impl Fn(&Path) -> Option<K> + Sync) -> Vec<Vec<Found>> {
    let keyed: Vec<_> = files.into_par_iter().filter_map(|f| Some((key(&f.copy.path)?, f))).collect();
    let mut groups: HashMap<K, Vec<Found>> = HashMap::new();
    for (k, f) in keyed {
        groups.entry(k).or_default().push(f);
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

/// Groups of equal files below `roots`, the ones that waste most first. Two names of one file (hard links)
/// waste nothing and count as one.
pub fn find(root: &Path, cancel: &Cancel, tell: &(dyn Fn(Progress) + Sync)) -> Result<Vec<Group>> {
    std::fs::read_dir(root).with_context(|| t!("Could not read {folder}", folder = root.display()))?;
    let pool = search::walkers()?;
    let (found, seen) = (BySize::default(), AtomicU64::new(0));
    let next = Mutex::new(std::time::Instant::now());
    // Telling is for people: ten times a second is plenty.
    let tell = |p: Progress| {
        if let Ok(mut at) = next.try_lock()
            && at.elapsed().as_millis() > 100
        {
            *at = std::time::Instant::now();
            tell(p);
        }
    };
    pool.install(|| rayon::scope(|s| walk(s, root.into(), &found, &seen, cancel)));
    // Many readers make the head of a spinning disk jump between their files.
    let pool = if sys::is_rotational(root) { rayon::ThreadPoolBuilder::new().num_threads(1).build()? } else { pool };
    let mut groups = pool.install(|| {
        tell(Progress::Looking(seen.load(Relaxed)));
        let mut sizes: Vec<_> = found.into_inner().unwrap().into_iter().collect();
        sizes.retain_mut(|(_, files)| {
            files.sort_by(|a, b| (a.copy.modified, &a.copy.path).cmp(&(b.copy.modified, &b.copy.path)));
            let mut inodes = HashSet::new();
            files.retain(|f| inodes.insert(f.ino));
            files.len() > 1
        });
        let close: Vec<(u64, Vec<Found>)> = sizes
            .into_par_iter()
            .flat_map_iter(|(size, files)| {
                let same = if cancel.is_cancelled() { vec![] } else { split(files, |p| ends(p, size).ok()) };
                same.into_iter().map(move |g| (size, g))
            })
            .collect();
        // Small files were read whole already.
        let (big, small): (Vec<_>, Vec<_>) = close.into_iter().partition(|(size, _)| *size > 2 * ENDS);
        let total = big.iter().map(|(size, g)| size * g.len() as u64).sum();
        let done = AtomicU64::new(0);
        let tick = |n| tell(Progress::Comparing(done.fetch_add(n, Relaxed) + n, total));
        let equal: Vec<_> = big.into_par_iter().flat_map_iter(|(size, g)| split(g, |p| whole(p, size, cancel, &tick)).into_iter().map(move |g| (size, g))).collect();
        small.into_iter().chain(equal).map(|(size, g)| Group { size, files: g.into_iter().map(|f| f.copy).collect() }).collect::<Vec<_>>()
    });
    if cancel.is_cancelled() {
        bail!(t!("Cancelled"));
    }
    for g in &mut groups {
        g.files.sort_by(|a, b| (a.modified, &a.path).cmp(&(b.modified, &b.path)));
    }
    groups.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then_with(|| a.files[0].path.cmp(&b.files[0].path)));
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn finds_copies_not_links() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        fs::create_dir(p.join("d")).unwrap();
        let big = vec![7u8; 200_000];
        fs::write(p.join("one"), &big).unwrap();
        fs::write(p.join("d/two"), &big).unwrap();
        fs::hard_link(p.join("one"), p.join("same file")).unwrap();
        std::os::unix::fs::symlink("one", p.join("link")).unwrap();
        // Same size and same ends, different in the middle.
        let mut other = big.clone();
        other[100_000] = 8;
        fs::write(p.join("near"), &other).unwrap();
        fs::write(p.join("s1"), vec![1; 2000]).unwrap();
        fs::write(p.join("s2"), vec![1; 2000]).unwrap();
        fs::write(p.join("s3"), vec![2; 2000]).unwrap();
        fs::write(p.join("empty1"), "").unwrap();
        fs::write(p.join("empty2"), "").unwrap();
        fs::write(p.join(".hidden"), &big).unwrap();
        // Only hard links of each other.
        fs::write(p.join("h1"), vec![3; 5000]).unwrap();
        fs::hard_link(p.join("h1"), p.join("h2")).unwrap();
        let groups = find(p, &Cancel::default(), &|_| {}).unwrap();
        assert_eq!(groups.iter().map(|g| (g.size, g.files.len(), g.wasted())).collect::<Vec<_>>(), [(200_000, 2, 200_000), (2000, 2, 2000)]);
        assert!(groups[0].files.iter().any(|f| f.path == p.join("d/two")));
        let stop = Cancel::default();
        stop.cancel();
        assert!(find(p, &stop, &|_| {}).is_err());
    }
}
