//! Times and memory of the index on made-up files that are only in memory. `index_bench DIR [FILES]`, where DIR is
//! an empty folder for the index.

use obsidra_core::index::{self, Disk, Plan, Seen};
use obsidra_core::{Cancel, search};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant, SystemTime};

const WORDS: [&str; 16] = ["report", "invoice", "holiday", "photo", "main", "index", "notes", "draft", "music", "plan", "backup", "tax", "letter", "garden", "module", "test"];
const ENDS: [&str; 8] = ["pdf", "txt", "jpg", "rs", "docx", "mp3", "png", "json"];
/// Files in each folder, and folders in each folder.
const EACH: usize = 19;
const WIDE: usize = 6;

struct Fake {
    folders: usize,
    now: i64,
    /// This many folders look changed.
    changed: usize,
}

fn number(dir: &Path) -> usize {
    dir.file_name().and_then(|n| n.to_str()?.rsplit(' ').next()?.parse().ok()).unwrap_or(0)
}

impl Disk for Fake {
    fn changed(&self, dir: &Path) -> Option<i64> {
        let n = number(dir);
        Some(1_600_000_000_000_000_000 + if n > 0 && n <= self.changed { 1 } else { 0 })
    }

    fn list(&self, dir: &Path) -> Vec<Seen> {
        let n = number(dir);
        let folders = (n * WIDE + 1..=n * WIDE + WIDE).filter(|c| *c < self.folders).map(|c| Seen { name: format!("{} {c}", WORDS[c % 16]).into(), dir: true, link: false, size: 0, time: 1 });
        // One in fifty was changed lately, so its size is asked for again.
        let files = (0..EACH).map(|i| {
            let k = n * EACH + i;
            Seen { name: format!("{}_{:05}.{}", WORDS[k * 7 % 16], k % 100_000, ENDS[k * 3 % 8]).into(), dir: false, link: false, size: k as u64, time: if k.is_multiple_of(50) { self.now - 1000 } else { 1_600_000_000 } }
        });
        folders.chain(files).collect()
    }

    fn look(&self, file: &Path) -> Option<(u64, i64)> {
        let k = number(file.parent()?) * EACH;
        Some(((k..k + EACH).find(|k| k % 50 == 0)? as u64, self.now - 1000))
    }
}

fn memory(when: &str) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let get = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)).map_or(0, |v| v.trim().trim_end_matches(" kB").parse::<u64>().unwrap() / 1024);
    println!("  memory {when}: {} MB, {} MB of it the mapped file, peak {} MB", get("VmRSS:"), get("RssFile:"), get("VmHWM:"));
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let cache = PathBuf::from(args.next().expect("a folder for the index"));
    let files: usize = args.next().map_or(1_000_000, |n| n.to_str().unwrap().parse().unwrap());
    // SAFETY: nothing else runs yet.
    unsafe { std::env::set_var("XDG_CACHE_HOME", &cache) };
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
    let mut disk = Fake { folders: files / (EACH + 1), now, changed: 0 };
    let plan = Plan { roots: vec!["/made-up".into()], skip: index::usual_skips() };
    let go = |disk: &Fake, anew| {
        let start = Instant::now();
        let done = index::refresh(&index::dir(), disk, &plan, &HashSet::new(), anew, &AtomicU64::new(0), &Cancel::default()).unwrap();
        (done, start.elapsed())
    };
    memory("at the start");
    println!("build: {:?}", go(&disk, true));
    let about = index::about().unwrap();
    println!("{} files, {} bytes, {:.1} for each", about.files, about.bytes, about.bytes as f64 / about.files as f64);
    memory("after the build");
    println!("refresh, nothing changed: {:?}", go(&disk, false));
    disk.changed = 100;
    println!("refresh, 100 folders changed: {:?}", go(&disk, false));
    memory("after the refresh");
    let near = Path::new("/made-up/holiday 2");
    for words in ["report", "report", "invoice 00", "r", "*.pdf size:>1kb", "nowhere at all"] {
        let start = Instant::now();
        let index = index::open().unwrap();
        let opened = start.elapsed();
        let found = search::count(&index, words, near);
        println!("search \"{words}\": opened after {opened:?}, all {found} in order after {:?}", start.elapsed());
    }
    memory("while searching");
    std::thread::sleep(Duration::from_secs(62));
    memory("a minute later");
}
