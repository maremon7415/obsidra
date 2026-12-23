//! What takes the space: folder sizes as the disk counts them, with hard links counted once.

use crate::{t, tn};
use crate::{Cancel, format, search};
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::HashSet;
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: OsString,
    /// Bytes on the disk, with everything inside.
    pub size: u64,
    pub files: u64,
    pub is_dir: bool,
    /// Biggest first. Shared, so that whoever draws a level can keep it at no cost.
    pub children: Vec<Arc<Node>>,
    /// Smaller files that got no node of their own.
    pub rest: Rest,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rest {
    pub files: u64,
    pub size: u64,
}

impl Node {
    pub fn label(&self) -> String {
        tn!("{size} in {n} file", "{size} in {n} files", n = self.files, size = format::size(self.size))
    }

    /// The folder at `path` below this one.
    pub fn at<'a>(self: &'a Arc<Self>, path: &[OsString]) -> Option<&'a Arc<Node>> {
        path.iter().try_fold(self, |node, name| node.children.iter().find(|c| c.name == *name))
    }

    /// Takes the item at `path` out and corrects every size above it.
    pub fn remove(&mut self, path: &[OsString]) -> Option<Arc<Node>> {
        let (first, deeper) = path.split_first()?;
        let at = self.children.iter().position(|c| c.name == *first)?;
        let gone = if deeper.is_empty() { self.children.remove(at) } else { Arc::make_mut(&mut self.children[at]).remove(deeper)? };
        self.size = self.size.saturating_sub(gone.size);
        self.files = self.files.saturating_sub(gone.files);
        self.children.sort_by_key(|n| std::cmp::Reverse(n.size));
        Some(gone)
    }
}

/// Files a folder lists one by one; the smaller ones are summed up in `rest`.
const FILES_KEPT: usize = 200;

struct Scan<'a> {
    device: u64,
    seen: Mutex<HashSet<u64>>,
    cancel: &'a Cancel,
    unreadable: AtomicU64,
}

/// One item of the scanned folder, growing while its inside is read.
#[derive(Default)]
struct Sum {
    size: AtomicU64,
    files: AtomicU64,
}

impl Scan<'_> {
    fn folder(&self, dir: &Path, name: OsString, own: u64, sum: &Sum) -> Node {
        let mut node = Node { name, size: own, is_dir: true, ..Node::default() };
        sum.size.fetch_add(own, Relaxed);
        let Ok(items) = std::fs::read_dir(dir) else {
            self.unreadable.fetch_add(1, Relaxed);
            return node;
        };
        let mut folders = vec![];
        let mut files = 0;
        let mut bytes = 0;
        for item in items.flatten() {
            if self.cancel.is_cancelled() {
                return node;
            }
            let Ok(meta) = item.metadata() else { continue };
            if meta.is_dir() {
                if meta.dev() == self.device {
                    folders.push((item.file_name(), meta.blocks() * 512));
                }
                continue;
            }
            files += 1;
            let size = if meta.nlink() > 1 && !self.seen.lock().unwrap().insert(meta.ino()) { 0 } else { meta.blocks() * 512 };
            bytes += size;
            node.children.push(Arc::new(Node { name: item.file_name(), size, files: 1, ..Node::default() }));
        }
        sum.size.fetch_add(bytes, Relaxed);
        sum.files.fetch_add(files, Relaxed);
        if node.children.len() > FILES_KEPT {
            node.children.select_nth_unstable_by(FILES_KEPT, |a, b| b.size.cmp(&a.size));
            for small in node.children.drain(FILES_KEPT..) {
                node.rest.files += 1;
                node.rest.size += small.size;
            }
        }
        let inside: Vec<Arc<Node>> = folders.into_par_iter().map(|(name, own)| Arc::new(self.folder(&dir.join(&name), name, own, sum))).collect();
        node.files = files + inside.iter().map(|n| n.files).sum::<u64>();
        node.size += bytes + inside.iter().map(|n| n.size).sum::<u64>();
        node.children.extend(inside);
        node.children.sort_unstable_by_key(|n| std::cmp::Reverse(n.size));
        node.children.shrink_to_fit();
        node
    }
}

pub struct Usage {
    pub root: Node,
    /// Folders that could not be read.
    pub unreadable: u64,
}

/// Measures `root` without leaving its file system. `partial` gets the top level as far as it is
/// known, about eight times a second.
pub fn scan(root: &Path, cancel: &Cancel, partial: &(dyn Fn(Node) + Sync)) -> Result<Usage> {
    let meta = std::fs::metadata(root).with_context(|| t!("Could not read {folder}", folder = root.display()))?;
    let items = std::fs::read_dir(root).with_context(|| t!("Could not read {folder}", folder = root.display()))?;
    let scan = Scan { device: meta.dev(), seen: Mutex::default(), cancel, unreadable: AtomicU64::new(0) };
    // The top level is walked here, so that each of its folders has a sum to show while it grows.
    let mut top = Node { name: root.file_name().unwrap_or(root.as_os_str()).into(), size: meta.blocks() * 512, is_dir: true, ..Node::default() };
    let mut folders = vec![];
    for item in items.flatten() {
        let Ok(meta) = item.metadata() else { continue };
        if meta.is_dir() {
            if meta.dev() == scan.device {
                folders.push((item.file_name(), meta.blocks() * 512, Sum::default()));
            }
            continue;
        }
        let size = if meta.nlink() > 1 && !scan.seen.lock().unwrap().insert(meta.ino()) { 0 } else { meta.blocks() * 512 };
        top.children.push(Arc::new(Node { name: item.file_name(), size, files: 1, ..Node::default() }));
    }
    top.children.sort_unstable_by_key(|n| std::cmp::Reverse(n.size));
    if top.children.len() > FILES_KEPT {
        for small in top.children.drain(FILES_KEPT..) {
            top.rest.files += 1;
            top.rest.size += small.size;
        }
    }
    top.size += top.rest.size + top.children.iter().map(|c| c.size).sum::<u64>();
    top.files = top.rest.files + top.children.len() as u64;

    let with = |inside: Vec<Arc<Node>>| {
        let mut all = top.clone();
        all.size += inside.iter().map(|n| n.size).sum::<u64>();
        all.files += inside.iter().map(|n| n.files).sum::<u64>();
        all.children.extend(inside);
        all.children.sort_by_key(|n| std::cmp::Reverse(n.size));
        all
    };
    let so_far = || with(folders.iter().map(|(name, _, sum)| Arc::new(Node { name: name.clone(), size: sum.size.load(Relaxed), files: sum.files.load(Relaxed), is_dir: true, ..Node::default() })).collect());
    let pool = search::walkers()?;
    let done = Mutex::new(false);
    let finished = std::sync::Condvar::new();
    let inside = std::thread::scope(|s| {
        s.spawn(|| {
            let mut over = done.lock().unwrap();
            while !*over {
                let wait = Instant::now();
                over = finished.wait_timeout(over, std::time::Duration::from_millis(120)).unwrap().0;
                if !*over && wait.elapsed().as_millis() >= 100 {
                    partial(so_far());
                }
            }
        });
        let inside: Vec<Arc<Node>> = pool.install(|| folders.par_iter().map(|(name, own, sum)| Arc::new(scan.folder(&root.join(name), name.clone(), *own, sum))).collect());
        *done.lock().unwrap() = true;
        finished.notify_all();
        inside
    });
    if cancel.is_cancelled() {
        anyhow::bail!(t!("Cancelled"));
    }
    Ok(Usage { root: with(inside), unreadable: scan.unreadable.into_inner() })
}

/// The size of what each folder holds, counted like the files of a listing: by length, not by blocks.
/// `done` gets each one as soon as it is known. Folders on another file system than `root` are left out.
pub fn folder_sizes(root: &Path, folders: &[PathBuf], cancel: &Cancel, done: &(dyn Fn(&Path, u64) + Sync)) -> Result<()> {
    fn walk(scan: &Scan, dir: &Path, sum: &AtomicU64) {
        let Ok(items) = std::fs::read_dir(dir) else { return };
        let mut folders = vec![];
        for item in items.flatten() {
            if scan.cancel.is_cancelled() {
                return;
            }
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_dir() {
                if meta.nlink() < 2 || scan.seen.lock().unwrap().insert(meta.ino()) {
                    sum.fetch_add(meta.len(), Relaxed);
                }
            } else if meta.dev() == scan.device {
                folders.push(item.path());
            }
        }
        folders.par_iter().for_each(|d| walk(scan, d, sum));
    }
    let device = std::fs::metadata(root)?.dev();
    search::walkers()?.install(|| {
        folders.par_iter().filter(|f| f.symlink_metadata().is_ok_and(|m| m.is_dir() && m.dev() == device)).for_each(|folder| {
            // Each folder counts for itself, so a file linked into two of them is part of both.
            let scan = Scan { device, seen: Mutex::default(), cancel, unreadable: AtomicU64::new(0) };
            let sum = AtomicU64::new(0);
            walk(&scan, folder, &sum);
            if !cancel.is_cancelled() {
                done(folder, sum.into_inner());
            }
        })
    });
    Ok(())
}

/// Rectangles (x, y, w, h) for `sizes`, biggest first, filling the given one with shapes as square as they get.
pub fn treemap(sizes: &[u64], (mut x, mut y, mut w, mut h): (f64, f64, f64, f64)) -> Vec<(f64, f64, f64, f64)> {
    let mut left = sizes.iter().map(|&s| s as f64).sum::<f64>();
    let mut out = Vec::with_capacity(sizes.len());
    let mut at = 0;
    while at < sizes.len() {
        if left <= 0.0 || w <= 0.0 || h <= 0.0 {
            out.push((x, y, 0.0, 0.0));
            at += 1;
            continue;
        }
        let side = w.min(h);
        let scale = w * h / left;
        // Grow the row while its worst shape gets better.
        let worst = |first: f64, last: f64, sum: f64| {
            let thick = sum / side;
            let ratio = |a: f64| (a / thick / thick).max(thick * thick / a);
            ratio(first).max(ratio(last))
        };
        let first = sizes[at] as f64 * scale;
        let (mut sum, mut end) = (first, at + 1);
        while end < sizes.len() && sizes[end] > 0 {
            let next = sizes[end] as f64 * scale;
            if worst(first, next, sum + next) > worst(first, sizes[end - 1] as f64 * scale, sum) {
                break;
            }
            sum += next;
            end += 1;
        }
        let thick = sum / side;
        let mut along = 0.0;
        for &s in &sizes[at..end] {
            let long = s as f64 * scale / thick;
            out.push(if w >= h { (x, y + along, thick, long) } else { (x + along, y, long, thick) });
            along += long;
            left -= s as f64;
        }
        if w >= h {
            x += thick;
            w -= thick;
        } else {
            y += thick;
            h -= thick;
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sums_and_hard_links() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        fs::create_dir_all(p.join("a/b")).unwrap();
        fs::write(p.join("a/b/big"), vec![1; 400_000]).unwrap();
        fs::write(p.join("a/small"), vec![1; 10_000]).unwrap();
        fs::write(p.join("top"), vec![1; 100_000]).unwrap();
        let once = scan(p, &Cancel::default(), &|_| {}).unwrap().root;
        fs::hard_link(p.join("a/b/big"), p.join("again")).unwrap();
        std::os::unix::fs::symlink("a", p.join("link")).unwrap();
        let u = scan(p, &Cancel::default(), &|_| {}).unwrap();
        // The link itself may take a block; the second name of "big" takes nothing.
        assert!(u.root.size - once.size <= 4096, "{} {}", u.root.size, once.size);
        assert_eq!((u.root.files, u.unreadable), (5, 0));
        assert!(u.root.size >= 510_000);
        let names = ["a".into(), "b".into()];
        let size = u.root.size;
        let mut root = Arc::new(u.root);
        assert!(root.at(&names).unwrap().is_dir);
        let gone = Arc::get_mut(&mut root).unwrap().remove(&names).unwrap();
        assert_eq!(root.size, size - gone.size);
        assert!(root.at(&names).is_none() && Arc::get_mut(&mut root).unwrap().remove(&names).is_none());
    }

    #[test]
    fn folder_sizes_count_lengths() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        fs::create_dir_all(p("a/b")).unwrap();
        fs::create_dir(p("empty")).unwrap();
        fs::write(p("a/one"), "12345").unwrap();
        fs::write(p("a/b/two"), "123").unwrap();
        fs::hard_link(p("a/one"), p("a/b/again")).unwrap();
        std::os::unix::fs::symlink("a", p("link")).unwrap();
        let found = Mutex::new(vec![]);
        let all = [p("a"), p("empty"), p("link"), p("gone")];
        folder_sizes(t.path(), &all, &Cancel::default(), &|f, n| found.lock().unwrap().push((f.to_owned(), n))).unwrap();
        let mut found = found.into_inner().unwrap();
        found.sort();
        assert_eq!(found, [(p("a"), 8), (p("empty"), 0)]);
        let stop = Cancel::default();
        stop.cancel();
        folder_sizes(t.path(), &all, &stop, &|_, _| panic!("cancelled")).unwrap();
    }

    #[test]
    fn many_files_are_summed_up() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        for i in 0..FILES_KEPT + 50 {
            fs::write(t.path().join(format!("d/{i}")), "x").unwrap();
        }
        let u = scan(t.path(), &Cancel::default(), &|_| {}).unwrap();
        let d = &u.root.children[0];
        assert_eq!((d.children.len(), d.rest.files, d.files), (FILES_KEPT, 50, FILES_KEPT as u64 + 50));
        assert_eq!(d.size, d.rest.size + d.children.iter().map(|c| c.size).sum::<u64>() + fs::metadata(t.path().join("d")).unwrap().blocks() * 512);
    }

    #[test]
    fn treemap_fills_the_space() {
        let sizes = [600, 600, 400, 300, 200, 200, 100, 0];
        let boxes = treemap(&sizes, (0.0, 0.0, 600.0, 400.0));
        assert_eq!(boxes.len(), sizes.len());
        for (s, b) in sizes.iter().zip(&boxes) {
            assert!((b.2 * b.3 - *s as f64 * 100.0).abs() < 0.01);
            assert!(b.0 >= -0.01 && b.1 >= -0.01 && b.0 + b.2 <= 600.01 && b.1 + b.3 <= 400.01);
            assert!(*s == 0 || (b.2 / b.3).max(b.3 / b.2) < 4.0, "{b:?}");
        }
        assert!(treemap(&[], (0.0, 0.0, 1.0, 1.0)).is_empty());
    }
}
