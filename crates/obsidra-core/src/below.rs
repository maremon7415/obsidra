//! Every file under a folder as one list, for the flat view.

use crate::t;
use crate::search::{is_virtual, walkers};
use crate::{Cancel, Entry, list};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// More rows than this help nobody, and their memory has to come from somewhere.
pub const MOST: usize = 500_000;

struct Run<'a> {
    hidden: bool,
    most: usize,
    cancel: &'a Cancel,
    found: AtomicUsize,
    folders: Mutex<Vec<PathBuf>>,
    batch: &'a (dyn Fn(Vec<Entry>) + Sync),
}

/// What a walk saw besides the files.
#[derive(Debug, Default)]
pub struct Walked {
    /// The folders that were read.
    pub folders: Vec<PathBuf>,
    /// There are more files than were handed on.
    pub cut: bool,
}

impl Run<'_> {
    fn folder<'s>(&'s self, scope: &rayon::ScopeFifo<'s>, dir: PathBuf) {
        if self.cancel.is_cancelled() || self.found.load(Relaxed) > self.most {
            return;
        }
        // One that may not be read is left out, as in a search.
        let Ok(mut all) = list::list_dir(&dir) else { return };
        all.retain(|e| self.hidden || !e.is_hidden());
        // A link to a folder is a row of its own and never followed: it could lead back up.
        let (inside, mut files): (Vec<Entry>, Vec<Entry>) = all.into_iter().partition(|e| e.is_dir() && !e.is_link);
        let before = self.found.fetch_add(files.len(), Relaxed);
        files.truncate(self.most.saturating_sub(before));
        if !files.is_empty() {
            (self.batch)(files);
        }
        self.folders.lock().unwrap().push(dir);
        for path in inside.iter().map(Entry::path).filter(|p| !is_virtual(p)) {
            scope.spawn_fifo(move |scope| self.folder(scope, path));
        }
    }
}

/// Hands on all files below `root` as they are found, folder by folder. Folders themselves are not rows.
/// Hidden files and what is in hidden folders only with `hidden`.
pub fn run(root: &Path, hidden: bool, cancel: &Cancel, batch: &(dyn Fn(Vec<Entry>) + Sync)) -> Result<Walked> {
    up_to(MOST, root, hidden, cancel, batch)
}

fn up_to(most: usize, root: &Path, hidden: bool, cancel: &Cancel, batch: &(dyn Fn(Vec<Entry>) + Sync)) -> Result<Walked> {
    // The error itself, so that the caller can tell a missing folder from a locked one.
    std::fs::read_dir(root)?;
    let run = Run { hidden, most, cancel, found: AtomicUsize::new(0), folders: Mutex::default(), batch };
    walkers().context(t!("No threads left to read the folders"))?.scope_fifo(|scope| run.folder(scope, root.into()));
    Ok(Walked { cut: run.found.into_inner() > most, folders: run.folders.into_inner().unwrap() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_files_once() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        std::fs::create_dir_all(p.join("a/b/c")).unwrap();
        std::fs::create_dir_all(p.join(".git/x")).unwrap();
        for f in ["1", "a/2", "a/b/3", "a/b/c/4", ".git/x/5", "a/.6"] {
            std::fs::write(p.join(f), "").unwrap();
        }
        std::os::unix::fs::symlink("..", p.join("a/up")).unwrap();
        let find = |most, hidden| {
            let all = Mutex::new(vec![]);
            let walked = up_to(most, p, hidden, &Cancel::default(), &|b| all.lock().unwrap().extend(b.into_iter().map(|e| e.path().strip_prefix(p).unwrap().to_str().unwrap().to_owned()))).unwrap();
            let mut all = all.into_inner().unwrap();
            all.sort();
            (all, walked)
        };
        let (all, walked) = find(100, false);
        assert_eq!(all, ["1", "a/2", "a/b/3", "a/b/c/4", "a/up"]);
        assert_eq!((walked.folders.len(), walked.cut), (4, false));
        assert_eq!(find(100, true).0.len(), 7);
        let (some, walked) = find(3, true);
        assert_eq!((some.len(), walked.cut), (3, true));
        assert!(run(&p.join("gone"), false, &Cancel::default(), &|_| {}).unwrap_err().downcast_ref::<std::io::Error>().is_some());
    }
}
