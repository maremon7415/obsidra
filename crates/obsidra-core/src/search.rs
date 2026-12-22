//! Search by name, by filters, and inside files. A search has its own threads, so one stuck on
//! a slow share never holds up folder listings.

use crate::{Cancel, Entry, Kind, list};
use anyhow::{Context, Result, bail};
use std::borrow::Cow;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const CATEGORIES: [(&str, &[&str]); 6] = [
    ("image", &["jpg", "jpeg", "png", "gif", "webp", "avif", "heic", "heif", "jxl", "svg", "bmp", "tif", "tiff", "ico", "xcf", "psd", "raw", "cr2", "nef", "arw", "dng", "kra"]),
    ("video", &["mp4", "mkv", "webm", "mov", "avi", "m4v", "mpg", "mpeg", "wmv", "flv", "ogv", "3gp", "ts", "m2ts"]),
    ("audio", &["mp3", "flac", "ogg", "opus", "wav", "m4a", "aac", "wma", "aiff", "mid", "ape"]),
    ("document", &["pdf", "doc", "docx", "odt", "rtf", "txt", "md", "epub", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp", "tex", "djvu", "pages"]),
    ("archive", &["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "txz", "zst", "lz4", "iso", "cab", "deb", "rpm", "jar", "apk", "dmg", "img"]),
    (
        "code",
        &[
            "rs", "py", "js", "mjs", "tsx", "jsx", "c", "h", "cpp", "cc", "hpp", "cs", "go", "java", "kt", "swift", "rb", "php", "lua", "sh", "bash", "fish", "zig", "hs", "sql", "html", "css", "scss", "json", "toml",
            "yaml", "yml", "xml", "vue", "svelte", "nix", "dart",
        ],
    ),
];

/// Which of `CATEGORIES` a lower-case extension belongs to.
pub fn category(extension: &str) -> Option<&'static str> {
    CATEGORIES.iter().find(|(_, list)| list.contains(&extension)).map(|(name, _)| *name)
}

enum Word {
    Part(String),
    /// Has `*` or `?` and must match the whole name.
    Glob(Vec<char>),
}

#[derive(Default)]
struct Query {
    words: Vec<Word>,
    /// Any of these.
    extensions: Vec<String>,
    kinds: Vec<String>,
    size: Vec<(Compare, u64)>,
    /// Seconds since the epoch: from, up to.
    modified: Vec<(i64, i64)>,
    content: Vec<regex::bytes::Regex>,
    /// Goes into hidden folders.
    hidden: bool,
    needs_stat: bool,
}

#[derive(Clone, Copy)]
enum Compare {
    Less,
    More,
}

/// Splits at spaces; "quoted words" stay together, also in `content:"two words"`.
fn split(query: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in query.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => out.push(String::new()),
            c => out.last_mut().expect("never empty").push(c),
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

fn literal(text: &str) -> regex::bytes::Regex {
    regex::bytes::RegexBuilder::new(&regex::escape(text)).case_insensitive(true).size_limit(50 << 20).build().expect("an escaped text is a valid pattern")
}

impl Query {
    fn parse(text: &str, contents: bool) -> Result<Query> {
        let mut q = Query::default();
        for word in split(text) {
            let lower = word.to_lowercase();
            match lower.split_once(':') {
                // A filter that is still being typed does nothing yet.
                Some(("ext" | "type" | "size" | "modified" | "content" | "hidden", "")) => {}
                Some(("ext", v)) => q.extensions.extend(v.split([',', '|']).map(|e| e.trim_start_matches('.').to_owned())),
                Some(("type", v)) => {
                    for kind in v.split([',', '|']).filter(|k| !k.is_empty()) {
                        let kind = kind.strip_suffix('s').unwrap_or(kind);
                        if kind != "folder" && kind != "file" && !CATEGORIES.iter().any(|(c, _)| *c == kind) {
                            bail!("There is no type \"{kind}\". Try image, video, audio, document, archive, code, folder or file.");
                        }
                        q.kinds.push(kind.into());
                    }
                }
                Some(("size", v)) => {
                    let (how, n) = compare(v, Compare::More);
                    if !n.is_empty() {
                        q.size.push((how, size(n).with_context(|| format!("\"{n}\" is not a size. Try size:>10mb."))?));
                    }
                }
                Some(("modified", v)) => q.modified.extend(period(v).with_context(|| format!("\"{v}\" is not a time. Try modified:today or modified:<7d."))?),
                Some(("content", _)) => q.content.push(literal(&word["content:".len()..])),
                Some(("hidden", v)) => q.hidden = v == "yes",
                _ if lower.contains(['*', '?']) => q.words.push(Word::Glob(lower.chars().collect())),
                _ => q.words.push(Word::Part(lower)),
            }
        }
        // Someone who types a dot looks for hidden things.
        q.hidden |= q.words.iter().any(|w| matches!(w, Word::Part(p) if p.starts_with('.') && p.len() > 1));
        if contents {
            q.content.extend(q.words.iter().filter_map(|w| if let Word::Part(p) = w { Some(literal(p)) } else { None }));
            q.words.retain(|w| matches!(w, Word::Glob(_)));
        }
        q.needs_stat = !q.size.is_empty() || !q.modified.is_empty() || !q.content.is_empty();
        Ok(q)
    }

    fn is_empty(&self) -> bool {
        self.words.is_empty() && self.extensions.is_empty() && self.kinds.is_empty() && !self.needs_stat
    }

    /// What the name alone can tell. `name` is lower case.
    fn name_fits(&self, name: &str, is_dir: bool) -> bool {
        if is_dir && (!self.content.is_empty() || !self.size.is_empty()) {
            return false;
        }
        let extension = if is_dir { "" } else { name.rsplit_once('.').map_or("", |(stem, e)| if stem.is_empty() { "" } else { e }) };
        self.words.iter().all(|w| match w {
            Word::Part(p) => name.contains(&**p),
            Word::Glob(g) => glob(g, name),
        }) && (self.extensions.is_empty() || (!is_dir && self.extensions.iter().any(|e| e == extension)))
            && (self.kinds.is_empty()
                || self.kinds.iter().any(|k| match k.as_str() {
                    "folder" => is_dir,
                    "file" => !is_dir,
                    k => category(extension) == Some(k),
                }))
    }

    fn stat_fits(&self, e: &Entry) -> bool {
        self.size.iter().all(|&(how, n)| match how {
            Compare::Less => e.size < n,
            Compare::More => e.size > n,
        }) && self.modified.iter().all(|(from, to)| (*from..*to).contains(&e.modified))
    }
}

fn compare(v: &str, default: Compare) -> (Compare, &str) {
    match v.split_at_checked(1) {
        Some(("<", rest)) => (Compare::Less, rest.trim_start_matches('=')),
        Some((">", rest)) => (Compare::More, rest.trim_start_matches('=')),
        _ => (default, v),
    }
}

fn number(v: &str) -> Option<(f64, &str)> {
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    Some((v[..end].parse().ok()?, &v[end..]))
}

fn size(v: &str) -> Option<u64> {
    let (n, unit) = number(v)?;
    let power = ["b", "k", "m", "g", "t"].iter().position(|u| unit.trim_end_matches('b').trim_end_matches('i') == *u || (*u == "b" && unit.trim_end_matches('b').is_empty()))?;
    Some((n * 1024f64.powi(power as i32)) as u64)
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// `today`, `yesterday`, or an age: `<7d` is newer than a week, `>1y` older than a year.
fn period(v: &str) -> Option<Option<(i64, i64)>> {
    const DAY: i64 = 86_400;
    let midnight = || {
        let now = now();
        // SAFETY: both calls only touch the tm they are given.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&now, &mut tm);
            (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst) = (0, 0, 0, -1);
            libc::mktime(&mut tm)
        }
    };
    Some(Some(match v {
        "today" => (midnight(), i64::MAX),
        "yesterday" => (midnight() - DAY, midnight()),
        _ => {
            let (how, age) = compare(v, Compare::Less);
            if age.is_empty() {
                return Some(None);
            }
            let (n, unit) = number(age)?;
            let unit = match unit {
                "min" => 60,
                "h" => 3600,
                "" | "d" => DAY,
                "w" => 7 * DAY,
                "m" | "mo" => 30 * DAY,
                "y" => 365 * DAY,
                _ => return None,
            };
            let then = now() - (n * unit as f64) as i64;
            match how {
                Compare::Less => (then, i64::MAX),
                Compare::More => (i64::MIN, then),
            }
        }
    }))
}

/// `*` and `?` as in a shell. Both sides are lower case.
pub fn glob(pattern: &[char], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p).is_some_and(|&c| c == '?' || c == name[n]) {
            p += 1;
            n += 1;
        } else if let Some((sp, sn)) = star {
            // The last star takes one more.
            star = Some((sp, sn + 1));
            (p, n) = (sp + 1, sn + 1);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// Files past this are not looked into.
const CONTENT_MAX: u64 = 64 << 20;

fn has_content(path: &Path, wanted: &[regex::bytes::Regex], cancel: &Cancel, buf: &mut Vec<u8>) -> bool {
    buf.clear();
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut file = file.take(CONTENT_MAX);
    // A zero byte near the start means it is not text.
    if (&mut file).take(8192).read_to_end(buf).is_err() || memchr::memchr(0, buf).is_some() {
        return false;
    }
    loop {
        if cancel.is_cancelled() {
            return false;
        }
        match (&mut file).take(1 << 20).read_to_end(buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    wanted.iter().all(|w| w.is_match(buf))
}

/// Hands results on in batches: the first at once, later ones every 50 ms.
struct Out<'a> {
    #[allow(clippy::type_complexity)]
    waiting: Mutex<(Vec<(u32, Entry)>, Option<Instant>)>,
    any: AtomicBool,
    batch: &'a (dyn Fn(Vec<Entry>) + Sync),
}

impl Out<'_> {
    fn add(&self, found: Vec<(u32, Entry)>) {
        if !found.is_empty() {
            self.waiting.lock().unwrap().0.extend(found);
            self.any.store(true, Relaxed);
        }
        if self.any.load(Relaxed) {
            self.flush(false);
        }
    }

    fn flush(&self, all: bool) {
        let mut waiting = self.waiting.lock().unwrap();
        if waiting.0.is_empty() || !(all || waiting.1.is_none_or(|t| t.elapsed() > Duration::from_millis(50))) {
            return;
        }
        waiting.1 = Some(Instant::now());
        self.any.store(false, Relaxed);
        let mut found = std::mem::take(&mut waiting.0);
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| crate::sort::compare(&a.1, &b.1, Default::default())));
        (self.batch)(found.into_iter().map(|(_, e)| e).collect());
    }
}

struct Run<'a> {
    query: Query,
    cancel: &'a Cancel,
    out: Out<'a>,
}

/// Folders of the system that are not files at all.
pub(crate) fn is_virtual(path: &Path) -> bool {
    ["/proc", "/sys", "/dev", "/run"].iter().any(|v| path == Path::new(v))
}

impl Run<'_> {
    fn folder<'s>(&'s self, scope: &rayon::ScopeFifo<'s>, dir: PathBuf, depth: u32) {
        let Ok(names) = std::fs::read_dir(&dir) else { return };
        let mut found = vec![];
        let mut inside = vec![];
        for item in names.flatten() {
            if self.cancel.is_cancelled() {
                return;
            }
            let Ok(kind) = item.file_type() else { continue };
            let name = item.file_name();
            // Names are nearly always plain ASCII, where this stays cheap.
            let lower = match name.to_string_lossy() {
                Cow::Borrowed(s) => s.to_lowercase(),
                Cow::Owned(s) => s.to_lowercase(),
            };
            if self.query.name_fits(&lower, kind.is_dir()) && (self.query.content.is_empty() || kind.is_file()) {
                if self.query.content.is_empty() {
                    if let Some(e) = list::entry_for(&item.path()).filter(|e| self.query.stat_fits(e)) {
                        found.push((self.rank(&lower, depth), e));
                    }
                } else {
                    let path = item.path();
                    let rank = self.rank(&lower, depth);
                    scope.spawn_fifo(move |_| self.look_inside(&path, rank));
                }
            }
            if kind.is_dir() && (self.query.hidden || !lower.starts_with('.')) && !is_virtual(&item.path()) {
                inside.push(item.path());
            }
        }
        self.out.add(found);
        for dir in inside {
            scope.spawn_fifo(move |scope| self.folder(scope, dir, depth + 1));
        }
    }

    fn look_inside(&self, path: &Path, rank: u32) {
        thread_local! {
            static BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(vec![]) };
        }
        if self.cancel.is_cancelled() {
            return;
        }
        let entry = list::entry_for(path).filter(|e| e.kind == Kind::File && e.size <= CONTENT_MAX && self.query.stat_fits(e));
        let hit = entry.filter(|_| BUF.with_borrow_mut(|buf| has_content(path, &self.query.content, self.cancel, buf)));
        self.out.add(hit.map(|e| (rank, e)).into_iter().collect());
    }

    /// Lower is better: the name itself, then names that start with the query, then the shallow ones.
    fn rank(&self, name: &str, depth: u32) -> u32 {
        let start = match self.query.words.first() {
            Some(Word::Part(p)) if name == p || name.strip_prefix(&**p).is_some_and(|r| r.starts_with('.')) => 0,
            Some(Word::Part(p)) if name.starts_with(&**p) => 1,
            _ => 2,
        };
        start * 1000 + depth.min(999)
    }
}

/// Streams everything below `root` that matches, best first within a batch.
///
/// All words must be in the name, in any case; `*.rs` matches the whole name. Filters: `ext:pdf`,
/// `type:image`, `size:>10mb`, `modified:<7d`, `modified:today`, `content:word`, `hidden:yes`.
/// With `contents` the words are looked for inside text files instead of in names.
/// Hidden folders are left alone unless a word starts with a dot or `hidden:yes` is given.
pub fn run(root: &Path, query: &str, contents: bool, cancel: &Cancel, batch: &(dyn Fn(Vec<Entry>) + Sync)) -> Result<()> {
    let query = Query::parse(query, contents)?;
    if query.is_empty() {
        return Ok(());
    }
    std::fs::read_dir(root).with_context(|| format!("Could not search {}", root.display()))?;
    let run = Run { query, cancel, out: Out { waiting: Mutex::default(), any: AtomicBool::new(false), batch } };
    walkers()?.scope_fifo(|scope| run.folder(scope, root.into(), 0));
    if !cancel.is_cancelled() {
        run.out.flush(true);
    }
    Ok(())
}

/// Threads for one walk over the disk. Waiting for the disk is most of the work, so a few more than cores.
pub(crate) fn walkers() -> Result<rayon::ThreadPool> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 16);
    Ok(rayon::ThreadPoolBuilder::new().num_threads(threads).stack_size(16 << 20).thread_name(|_| "obsidra-walk".into()).build()?)
}

/// How well `query` fits `name` when its letters only have to appear in order; None when they don't.
/// Higher is better: starts of words and letters in a row count most.
pub fn fuzzy(query: &str, name: &str) -> Option<i32> {
    let query: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let original: Vec<char> = name.chars().collect();
    let lower: Vec<char> = original.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let Some(&first) = query.first() else { return Some(0) };
    let starts_word = |i: usize| i == 0 || !lower[i - 1].is_alphanumeric() || (original[i].is_uppercase() && original[i - 1].is_lowercase());
    // From every place the first letter occurs, take the nearest next letters; the best run wins.
    let from = |start: usize| {
        let mut score = 0;
        let mut last: Option<usize> = None;
        let mut at = start;
        for &c in &query {
            // A letter that starts a word a little later beats the very next one.
            let next = (at..lower.len()).find(|&i| lower[i] == c)?;
            let word = (next..lower.len()).find(|&i| lower[i] == c && starts_word(i));
            let i = if last.is_some_and(|l| l + 1 == next) { next } else { word.unwrap_or(next) };
            score += 10;
            if starts_word(i) {
                score += 12;
            }
            match last {
                Some(l) if l + 1 == i => score += 15,
                Some(l) => score -= (i - l).min(10) as i32,
                None if i == 0 => score += 5,
                None => score -= i.min(10) as i32,
            }
            last = Some(i);
            at = i + 1;
        }
        Some(score)
    };
    let best = (0..lower.len()).filter(|&i| lower[i] == first).filter_map(from).max()?;
    Some(best + if lower == query { 50 } else { 0 } - (lower.len() as i32 / 8).min(10))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree() -> tempfile::TempDir {
        let t = tempfile::Builder::new().prefix("obsidra").tempdir().unwrap();
        let p = t.path();
        fs::create_dir_all(p.join("Reports/old")).unwrap();
        fs::create_dir_all(p.join(".git")).unwrap();
        fs::write(p.join("Reports/Report 2024.pdf"), vec![0; 3000]).unwrap();
        fs::write(p.join("Reports/old/my report.txt"), "The Quick\nbrown FOX").unwrap();
        fs::write(p.join("photo.JPG"), vec![0; 2 << 20]).unwrap();
        fs::write(p.join("main.rs"), "fn main() {} // fox").unwrap();
        fs::write(p.join("blob.txt"), b"fox\0").unwrap();
        fs::write(p.join(".git/report"), "").unwrap();
        fs::write(p.join("ÜBER.md"), "").unwrap();
        let old = fs::File::open(p.join("photo.JPG")).unwrap();
        old.set_modified(std::time::SystemTime::now() - Duration::from_secs(40 * 86400)).unwrap();
        std::os::unix::fs::symlink("..", p.join("Reports/loop")).unwrap();
        t
    }

    fn find(root: &Path, query: &str, contents: bool) -> Vec<String> {
        let all = Mutex::new(vec![]);
        run(root, query, contents, &Cancel::default(), &|b| all.lock().unwrap().extend(b.into_iter().map(|e| e.name.into_string().unwrap()))).unwrap();
        let mut all = all.into_inner().unwrap();
        all.sort();
        all
    }

    #[test]
    fn names_and_filters() {
        let t = tree();
        let f = |q| find(t.path(), q, false);
        assert_eq!(f("REPORT"), ["Report 2024.pdf", "Reports", "my report.txt"]);
        assert_eq!(f("report my"), ["my report.txt"]);
        assert_eq!(f("\"my rep\""), ["my report.txt"]);
        assert_eq!(f("*.rs"), ["main.rs"]);
        assert_eq!(f("m*r?port*"), ["my report.txt"]);
        assert_eq!(f("über"), ["ÜBER.md"]);
        assert_eq!(f("ext:pdf"), ["Report 2024.pdf"]);
        assert_eq!(f("ext:.pdf,jpg"), ["Report 2024.pdf", "photo.JPG"]);
        assert_eq!(f("type:image"), ["photo.JPG"]);
        assert_eq!(f("type:folders report"), ["Reports"]);
        assert_eq!(f("type:code|document fox"), Vec::<String>::new());
        assert_eq!(f("size:>1mb"), ["photo.JPG"]);
        assert_eq!(f("size:<3kb size:>2kb"), ["Report 2024.pdf"]);
        assert_eq!(f("modified:>30d type:file"), ["photo.JPG"]);
        assert!(!f("modified:today").contains(&"photo.JPG".into()));
        assert!(f("modified:<2h").contains(&"main.rs".into()));
        assert_eq!(f("content:\"quick\""), ["my report.txt"]);
        assert_eq!(f("report hidden:yes"), ["Report 2024.pdf", "Reports", "my report.txt", "report"]);
        assert_eq!(f("  "), Vec::<String>::new());
        assert_eq!(f("ext:"), Vec::<String>::new());
        let fails = |q| run(t.path(), q, false, &Cancel::default(), &|_| {}).is_err();
        assert!(fails("size:>big") && fails("type:thing") && fails("modified:<1fortnight"));
    }

    #[test]
    fn inside_files() {
        let t = tree();
        assert_eq!(find(t.path(), "fox", true), ["main.rs", "my report.txt"]);
        assert_eq!(find(t.path(), "fox quick", true), ["my report.txt"]);
        assert_eq!(find(t.path(), "fox *.rs", true), ["main.rs"]);
    }

    #[test]
    fn best_first() {
        let t = tempfile::tempdir().unwrap();
        for name in ["a report.txt", "zreport", "reports.txt", "report.txt"] {
            fs::write(t.path().join(name), "").unwrap();
        }
        let first = Mutex::new(vec![]);
        run(t.path(), "report", false, &Cancel::default(), &|b| first.lock().unwrap().extend(b)).unwrap();
        let names: Vec<_> = first.into_inner().unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["report.txt", "reports.txt", "a report.txt", "zreport"]);
    }

    #[test]
    fn stops_quickly() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..40 {
            let d = t.path().join(format!("{i}"));
            fs::create_dir(&d).unwrap();
            for j in 0..200 {
                fs::write(d.join(format!("{j}.txt")), "x".repeat(20_000)).unwrap();
            }
        }
        let cancel = Cancel::default();
        let stopped = Mutex::new(None);
        run(t.path(), "content:nowhere", false, &cancel, &|_| {}).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(3));
                cancel.cancel();
                *stopped.lock().unwrap() = Some(Instant::now());
            });
            run(t.path(), "content:nowhere", false, &cancel, &|_| {}).unwrap();
            if let Some(at) = *stopped.lock().unwrap() {
                assert!(at.elapsed() < Duration::from_millis(100), "{:?}", at.elapsed());
            }
        });
    }

    #[test]
    fn fuzzy_order() {
        let best = |q: &str, names: &[&'static str]| *names.iter().filter(|n| fuzzy(q, n).is_some()).max_by_key(|n| fuzzy(q, n)).unwrap();
        assert_eq!(best("nt", &["Parent folder", "New tab", "Contents"]), "New tab");
        assert_eq!(best("dow", &["Windows", "Shadow", "Downloads"]), "Downloads");
        assert_eq!(best("du", &["Find duplicates", "Disk usage"]), "Disk usage");
        assert_eq!(best("dupl", &["Disk usage pool", "Find duplicates"]), "Find duplicates");
        assert_eq!(fuzzy("xyz", "New tab"), None);
        assert_eq!(fuzzy("", "New tab"), Some(0));
    }
}
