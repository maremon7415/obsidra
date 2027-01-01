//! Search by name, by filters, and inside files. A search has its own threads, so one stuck on
//! a slow share never holds up folder listings.

use crate::t;
use crate::notes::{self, Notes};
use crate::{Cancel, Entry, Kind, index, list, words};
use anyhow::{Context, Result, anyhow, bail};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const CATEGORIES: [(&str, &[&str]); 6] = [
    ("image", &["jpg", "jpeg", "png", "gif", "webp", "avif", "heic", "heif", "jxl", "svg", "bmp", "tif", "tiff", "ico", "xcf", "psd", "psb", "raw", "cr2", "cr3", "nef", "arw", "dng", "raf", "orf", "rw2", "pef", "kra", "krz", "ora", "procreate", "afphoto", "afdesign", "sketch", "ai", "eps", "jp2", "exr", "hdr", "dds", "tga", "qoi", "icns"]),
    ("video", &["mp4", "mkv", "webm", "mov", "avi", "m4v", "mpg", "mpeg", "wmv", "flv", "ogv", "3gp", "ts", "m2ts"]),
    ("audio", &["mp3", "flac", "ogg", "opus", "wav", "m4a", "aac", "wma", "aiff", "mid", "ape"]),
    ("document", &["pdf", "doc", "docx", "odt", "rtf", "txt", "log", "md", "epub", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp", "tex", "djvu", "pages"]),
    ("archive", &["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "zst", "tzst", "lz", "lz4", "lzma", "br", "iso", "cab", "xar", "lha", "lzh", "arj", "cpio", "wim", "squashfs", "deb", "rpm", "jar", "apk", "dmg", "img"]),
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

/// How the words are meant and where they are looked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct How {
    /// In everything the index lists, not only below one folder.
    pub everywhere: bool,
    /// Whole words only.
    pub words: bool,
    /// Each word is a regular expression.
    pub regex: bool,
}

/// The most a search everywhere gives, best first. More than anyone reads, and every row costs memory.
pub const MOST: usize = 20_000;

/// A file, and for a search inside files the line that has the words.
#[derive(Clone, Debug)]
pub struct Found {
    pub entry: Entry,
    pub line: Option<Box<str>>,
}

enum Word {
    Part(String),
    /// Has `*` or `?` and must match the whole name.
    Glob(Vec<char>),
    /// A regular expression or a whole word, and its source.
    Pattern(regex::Regex, String),
}

#[derive(Default)]
pub(crate) struct Query {
    words: Vec<Word>,
    /// Any of these.
    extensions: Vec<String>,
    kinds: Vec<String>,
    size: Vec<(Compare, u64)>,
    /// Seconds since the epoch: from, up to.
    modified: Vec<(i64, i64)>,
    pub(crate) content: Vec<regex::bytes::Regex>,
    /// The first word as it was typed, in lower case: names that begin with it come first.
    first: Option<String>,
    /// Goes into hidden folders.
    pub(crate) hidden: bool,
    /// Halves of a star: from, to.
    stars: Vec<(u8, u8)>,
    /// Lower case.
    comment: Vec<String>,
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

/// The regular expression that finds a word the way it is meant.
fn source(word: &str, how: How) -> String {
    let word = if how.regex { format!("(?:{word})") } else { regex::escape(word) };
    // Not \b, for which "my_report" is one word.
    if how.words { format!(r"(?:^|[^\pL\pN]){word}(?:$|[^\pL\pN])") } else { word }
}

fn mistake(e: regex::Error) -> anyhow::Error {
    match e {
        regex::Error::Syntax(why) => anyhow!(t!("The regular expression has a mistake: {why}.", why = why.rsplit("error: ").next().unwrap_or(&why).trim())),
        _ => anyhow!(t!("The regular expression is too large.")),
    }
}

fn inside(source: &str) -> Result<regex::bytes::Regex> {
    regex::bytes::RegexBuilder::new(source).case_insensitive(true).multi_line(true).size_limit(10 << 20).build().map_err(mistake)
}

impl Query {
    pub(crate) fn parse(text: &str, contents: bool, how: How) -> Result<Query> {
        let mut q = Query::default();
        for word in split(text) {
            let lower = word.to_lowercase();
            match lower.split_once(':') {
                // A filter that is still being typed does nothing yet.
                Some(("ext" | "type" | "size" | "modified" | "content" | "comment" | "stars" | "hidden", "")) => {}
                Some(("ext", v)) => q.extensions.extend(v.split([',', '|']).map(|e| e.trim_start_matches('.').to_owned())),
                Some(("type", v)) => {
                    for kind in v.split([',', '|']).filter(|k| !k.is_empty()) {
                        let kind = kind.strip_suffix('s').unwrap_or(kind);
                        if kind != "folder" && kind != "file" && !CATEGORIES.iter().any(|(c, _)| *c == kind) {
                            bail!(t!("There is no type \"{kind}\". Try image, video, audio, document, archive, code, folder or file.", kind));
                        }
                        q.kinds.push(kind.into());
                    }
                }
                Some(("size", v)) => {
                    let (how, n) = compare(v, Compare::More);
                    if !n.is_empty() {
                        q.size.push((how, size(n).with_context(|| t!("\"{n}\" is not a size. Try size:>10mb.", n))?));
                    }
                }
                Some(("modified", v)) => q.modified.extend(period(v).with_context(|| t!("\"{v}\" is not a time. Try modified:today or modified:<7d.", v))?),
                Some(("content", _)) => q.content.push(inside(&source(&word["content:".len()..], how))?),
                Some(("comment", v)) => q.comment.push(v.into()),
                Some(("stars", v)) => q.stars.extend(stars(v).with_context(|| t!("\"{v}\" is not a number of stars. Try stars:4 or stars:<3.", v))?),
                Some(("hidden", v)) => q.hidden = v == "yes",
                _ if how.regex || how.words && !lower.contains(['*', '?']) => {
                    let source = source(&word, how);
                    q.words.push(Word::Pattern(regex::RegexBuilder::new(&source).case_insensitive(true).size_limit(10 << 20).build().map_err(mistake)?, source));
                    q.first.get_or_insert(lower);
                }
                _ if lower.contains(['*', '?']) => q.words.push(Word::Glob(lower.chars().collect())),
                _ => {
                    q.first.get_or_insert_with(|| lower.clone());
                    q.words.push(Word::Part(lower));
                }
            }
        }
        // Someone who types a dot looks for hidden things.
        q.hidden |= !how.regex && q.first.as_ref().is_some_and(|p| p.starts_with('.') && p.len() > 1) || q.words.iter().any(|w| matches!(w, Word::Part(p) if p.starts_with('.') && p.len() > 1));
        if contents {
            for word in &q.words {
                match word {
                    Word::Part(p) => q.content.push(inside(&source(p, how))?),
                    Word::Pattern(_, source) => q.content.push(inside(source)?),
                    Word::Glob(_) => {}
                }
            }
            q.words.retain(|w| matches!(w, Word::Glob(_)));
        }
        q.needs_stat = !q.size.is_empty() || !q.modified.is_empty() || !q.content.is_empty() || !q.stars.is_empty() || !q.comment.is_empty();
        Ok(q)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.words.is_empty() && self.extensions.is_empty() && self.kinds.is_empty() && !self.needs_stat
    }

    /// What the name alone can tell. `name` is lower case.
    pub(crate) fn name_fits(&self, name: &str, is_dir: bool) -> bool {
        if is_dir && (!self.content.is_empty() || !self.size.is_empty()) {
            return false;
        }
        let extension = if is_dir { "" } else { name.rsplit_once('.').map_or("", |(stem, e)| if stem.is_empty() { "" } else { e }) };
        self.words.iter().all(|w| match w {
            Word::Part(p) => name.contains(&**p),
            Word::Glob(g) => glob(g, name),
            Word::Pattern(p, _) => p.is_match(name),
        }) && (self.extensions.is_empty() || (!is_dir && self.extensions.iter().any(|e| e == extension)))
            && (self.kinds.is_empty()
                || self.kinds.iter().any(|k| match k.as_str() {
                    "folder" => is_dir,
                    "file" => !is_dir,
                    k => category(extension) == Some(k),
                }))
    }

    pub(crate) fn stat_fits(&self, e: &Entry) -> bool {
        self.facts_fit(e.size, e.modified) && (self.stars.is_empty() && self.comment.is_empty() || self.notes_fit(&notes::of(&e.path())))
    }

    fn notes_fit(&self, notes: &Notes) -> bool {
        let stars = notes.stars.unwrap_or(0);
        self.stars.iter().all(|&(from, to)| (from..=to).contains(&stars)) && (self.comment.is_empty() || notes.comment.as_ref().is_some_and(|c| {
            let c = c.to_lowercase();
            self.comment.iter().all(|w| c.contains(&**w))
        }))
    }

    pub(crate) fn facts_fit(&self, size: u64, modified: i64) -> bool {
        self.size.iter().all(|&(how, n)| match how {
            Compare::Less => size < n,
            Compare::More => size > n,
        }) && self.modified.iter().all(|(from, to)| (*from..*to).contains(&modified))
    }

    /// Less is better: the name itself, names that start with the first word, then words in them that do.
    pub(crate) fn class(&self, name: &str) -> u32 {
        let Some(first) = &self.first else { return 3 };
        match name.strip_prefix(&**first) {
            Some(rest) if rest.is_empty() || rest.starts_with('.') => 0,
            Some(_) => 1,
            None if name.match_indices(&**first).any(|(at, _)| name[..at].ends_with(|c: char| !c.is_alphanumeric())) => 2,
            None => 3,
        }
    }
}

fn compare(v: &str, default: Compare) -> (Compare, &str) {
    match v.split_at_checked(1) {
        Some(("<", rest)) => (Compare::Less, rest.trim_start_matches('=')),
        Some((">", rest)) => (Compare::More, rest.trim_start_matches('=')),
        _ => (default, v),
    }
}

/// `4` is four or more, `0` not rated; `<3`, `<=3`, `>3` and `=3` say what they mean.
fn stars(v: &str) -> Option<Option<(u8, u8)>> {
    let digits = v.trim_start_matches(['<', '>', '=']);
    if digits.is_empty() {
        return Some(None);
    }
    let n = (digits.parse::<f64>().ok().filter(|n| (0.0..=5.0).contains(n))? * 2.0) as u8;
    Some(Some(match &v[..v.len() - digits.len()] {
        "" if n == 0 => (0, 0),
        "" | ">=" => (n, 10),
        ">" => (n + 1, 10),
        "<=" => (0, n),
        "<" => (0, n.checked_sub(1)?),
        "=" => (n, n),
        _ => return None,
    }))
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

/// The line with the first of the wanted words, when all are in the file. Text files, and documents that `words` can read.
fn has_content(path: &Path, wanted: &[regex::bytes::Regex], cancel: &Cancel, buf: &mut Vec<u8>) -> Option<Box<str>> {
    if let Some(ext) = words::kind(path) {
        return look_for(words::of(path, ext, cancel)?.as_bytes(), wanted);
    }
    buf.clear();
    let mut file = std::fs::File::open(path).ok()?.take(CONTENT_MAX);
    // A zero byte near the start means it is not text.
    if (&mut file).take(8192).read_to_end(buf).is_err() || memchr::memchr(0, buf).is_some() {
        return None;
    }
    while !cancel.is_cancelled() {
        if (&mut file).take(1 << 20).read_to_end(buf).ok()? == 0 {
            return look_for(buf, wanted);
        }
    }
    None
}

fn look_for(text: &[u8], wanted: &[regex::bytes::Regex]) -> Option<Box<str>> {
    let (first, rest) = wanted.split_first()?;
    let at = first.find(text)?;
    rest.iter().all(|w| w.is_match(text)).then(|| line_at(text, at.start(), at.end()))
}

/// The line around a find, without its indent, and shortened at both ends when it is long.
fn line_at(text: &[u8], start: usize, end: usize) -> Box<str> {
    const BEFORE: usize = 60;
    const AFTER: usize = 200;
    // A find may begin with the end of the line before.
    let start = start + text[start..end].iter().take_while(|b| b.is_ascii_whitespace()).count();
    let from = memchr::memrchr(b'\n', &text[..start]).map_or(0, |i| i + 1);
    let to = memchr::memchr(b'\n', &text[start..]).map_or(text.len(), |i| start + i);
    let (mut cut, mut stop) = (from.max(start.saturating_sub(BEFORE)), to.min(start.saturating_add(AFTER)));
    let inside = |i: usize| text.get(i).is_some_and(|b| b & 0xC0 == 0x80);
    while cut < start && inside(cut) {
        cut += 1;
    }
    while stop > start && inside(stop) {
        stop -= 1;
    }
    let line = String::from_utf8_lossy(&text[cut..stop]);
    let line: Vec<&str> = line.split_whitespace().collect();
    format!("{}{}{}", if cut > from { "\u{2026}" } else { "" }, line.join(" "), if stop < to { "\u{2026}" } else { "" }).into()
}

/// Hands results on in batches: the first at once, later ones every 50 ms.
struct Out<'a> {
    #[allow(clippy::type_complexity)]
    waiting: Mutex<(Vec<(u32, Found)>, Option<Instant>)>,
    any: AtomicBool,
    batch: &'a (dyn Fn(Vec<Found>) + Sync),
}

impl Out<'_> {
    fn add(&self, found: Vec<(u32, Found)>) {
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
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| crate::sort::compare(&a.1.entry, &b.1.entry, Default::default())));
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
                        found.push((self.rank(&lower, depth), Found { entry: e, line: None }));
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
        let hit = entry.and_then(|entry| {
            let line = BUF.with_borrow_mut(|buf| has_content(path, &self.query.content, self.cancel, buf))?;
            Some((rank, Found { entry, line: Some(line) }))
        });
        self.out.add(hit.into_iter().collect());
    }

    /// Lower is better: by the name, then the shallow ones.
    fn rank(&self, name: &str, depth: u32) -> u32 {
        self.query.class(name) * 1000 + depth.min(999)
    }

    /// Finds in the index, and looks at the disk only for what is found. What is gone by now is left out.
    fn listed(&self, index: &index::Index, near: &Path, pool: &rayon::ThreadPool) {
        let hits = index.find(&self.query, near, &[], self.cancel);
        if !self.query.content.is_empty() {
            let at = std::sync::atomic::AtomicU32::new(0);
            return pool.install(|| hits.par_iter().with_max_len(1).for_each(|hit| self.look_inside(&index.path(hit), at.fetch_add(1, Relaxed))));
        }
        let (mut left, mut rest, mut size) = (MOST, &hits[..], 200);
        while left > 0 && !rest.is_empty() && !self.cancel.is_cancelled() {
            let (now, later) = rest.split_at(size.min(rest.len()));
            let mut found: Vec<Found> = pool.install(|| {
                now.par_iter().filter_map(|hit| list::entry_for(&index.path(hit)).filter(|e| self.query.stat_fits(e)).map(|entry| Found { entry, line: None })).collect()
            });
            found.truncate(left);
            left -= found.len();
            if !found.is_empty() {
                (self.out.batch)(found);
            }
            // The first screenful at once, then in larger steps.
            (rest, size) = (later, 4000);
        }
    }
}

/// Streams everything below `root` that matches, best first within a batch; with `how.everywhere` everything in the
/// index, and what is close to `root` before the rest. Without an index that is everything in the home folder.
///
/// All words must be in the name, in any case; `*.rs` matches the whole name. Filters: `ext:pdf`,
/// `type:image`, `size:>10mb`, `modified:<7d`, `modified:today`, `content:word`, `stars:4`, `comment:word`, `hidden:yes`.
/// With `contents` the words are looked for inside text files and documents instead of in names.
/// Hidden folders are left alone unless a word starts with a dot or `hidden:yes` is given.
pub fn run(root: &Path, query: &str, contents: bool, how: How, cancel: &Cancel, batch: &(dyn Fn(Vec<Found>) + Sync)) -> Result<()> {
    let query = Query::parse(query, contents, how)?;
    if query.is_empty() {
        return Ok(());
    }
    let run = Run { query, cancel, out: Out { waiting: Mutex::default(), any: AtomicBool::new(false), batch } };
    let pool = walkers()?;
    if let Some(index) = how.everywhere.then(index::open).flatten() {
        run.listed(&index, root, &pool);
    } else {
        let home = index::home();
        let root = if how.everywhere { &home } else { root };
        std::fs::read_dir(root).with_context(|| t!("Could not search {folder}", folder = root.display()))?;
        pool.scope_fifo(|scope| run.folder(scope, root.into(), 0));
    }
    if !cancel.is_cancelled() {
        run.out.flush(true);
    }
    Ok(())
}

/// The best few names in the index, for the palette. None without an index.
pub fn best(query: &str, near: &Path, recent: &[PathBuf], count: usize, cancel: &Cancel) -> Option<Vec<Entry>> {
    let index = index::open()?;
    let query = Query::parse(query, false, How { everywhere: true, ..How::default() }).ok().filter(|q| !q.is_empty() && q.content.is_empty())?;
    let hits = index.find(&query, near, recent, cancel);
    Some(hits.iter().take(count * 20).filter_map(|h| list::entry_for(&index.path(h)).filter(|e| query.stat_fits(e))).take(count).collect())
}

/// Puts rows in the order a search over everything has: those from the index are in it, those from the disk are not yet.
pub fn best_first<T: std::ops::Deref<Target = Entry>>(query: &str, how: How, rows: &mut [T]) {
    if let Ok(query) = Query::parse(query, false, how) {
        rows.sort_by_cached_key(|e| query.class(&e.display_name().to_lowercase()));
    }
}

/// How many names in the index fit, for measuring.
#[doc(hidden)]
pub fn count(index: &index::Index, query: &str, near: &Path) -> usize {
    Query::parse(query, false, How::default()).map_or(0, |q| index.find(&q, near, &[], &Cancel::default()).len())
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
        run(root, query, contents, How::default(), &Cancel::default(), &|b| all.lock().unwrap().extend(b.into_iter().map(|f| f.entry.name.into_string().unwrap()))).unwrap();
        let mut all = all.into_inner().unwrap();
        all.sort();
        all
    }

    #[test]
    fn stars_and_comments() {
        assert_eq!(["4", "<3", "<=3", ">3", "=2", "0", "3.5", ">"].map(stars), [Some(Some((8, 10))), Some(Some((0, 5))), Some(Some((0, 6))), Some(Some((7, 10))), Some(Some((4, 4))), Some(Some((0, 0))), Some(Some((7, 10))), Some(None)]);
        assert_eq!(["six", "6", "<0", "><1"].map(stars), [None; 4]);
        let t = tree();
        let f = |q| find(t.path(), q, false);
        if notes::set_stars(&t.path().join("main.rs"), 9).is_err() {
            return; // Not every disk has attributes.
        }
        notes::set_comment(&t.path().join("photo.JPG"), "At the Harbour").unwrap();
        assert_eq!(f("stars:4"), ["main.rs"]);
        assert_eq!(f("comment:harbour"), ["photo.JPG"]);
        assert!(f("stars:5").is_empty() && f("comment:sea").is_empty() && f("stars:<4 main").is_empty());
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
        let fails = |q| run(t.path(), q, false, How::default(), &Cancel::default(), &|_| {}).is_err();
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
    fn patterns_and_whole_words() {
        let t = tree();
        fs::write(t.path().join("my_report.txt"), "x").unwrap();
        fs::write(t.path().join("reporter.txt"), "a\n   the foxes and a quick  fox ran \nb").unwrap();
        let f = |q: &str, contents, words, regex| {
            let all = Mutex::new(vec![]);
            run(t.path(), q, contents, How { words, regex, everywhere: false }, &Cancel::default(), &|b| all.lock().unwrap().extend(b)).map(|()| {
                let mut all: Vec<_> = all.into_inner().unwrap().into_iter().map(|f| (f.entry.name.into_string().unwrap(), f.line.unwrap_or_default().into_string())).collect();
                all.sort();
                all
            })
        };
        let names = |q, words, regex| f(q, false, words, regex).unwrap().into_iter().map(|x| x.0).collect::<Vec<_>>();
        assert_eq!(names("report", true, false), ["Report 2024.pdf", "my report.txt", "my_report.txt"]);
        assert_eq!(names(r"^re.*\d{4} type:file", false, true), ["Report 2024.pdf"]);
        assert_eq!(names(r"port|\.rs$ size:<1kb", false, true), ["main.rs", "my report.txt", "my_report.txt", "reporter.txt"]);
        assert_eq!(names("report|main", true, true), ["Report 2024.pdf", "main.rs", "my report.txt", "my_report.txt"]);
        assert_eq!(f("fox ext:txt", true, true, false).unwrap(), [("my report.txt".into(), "brown FOX".into()), ("reporter.txt".to_string(), "the foxes and a quick fox ran".to_string())]);
        assert_eq!(f("^b", true, false, true).unwrap()[0].1, "brown FOX");
        assert_eq!(f("(", false, false, true).unwrap_err().to_string(), "The regular expression has a mistake: unclosed group.");
    }

    #[test]
    fn long_lines_are_cut_around_the_find() {
        let text = format!("one\n{}needle{}\ntwo", "é".repeat(100), "é".repeat(300));
        let line = look_for(text.as_bytes(), &[inside("needle").unwrap()]).unwrap();
        assert!(line.starts_with("\u{2026}é") && line.contains("needle") && line.ends_with("é\u{2026}") && !line.contains('\u{FFFD}'), "{line}");
    }

    #[test]
    fn ranks() {
        let t = tempfile::tempdir().unwrap();
        for name in ["a report.txt", "zreport", "reports.txt", "report.txt"] {
            fs::write(t.path().join(name), "").unwrap();
        }
        let first = Mutex::new(vec![]);
        run(t.path(), "report", false, How::default(), &Cancel::default(), &|b| first.lock().unwrap().extend(b)).unwrap();
        let names: Vec<_> = first.into_inner().unwrap().into_iter().map(|f| f.entry.name).collect();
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
        run(t.path(), "content:nowhere", false, How::default(), &cancel, &|_| {}).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(3));
                cancel.cancel();
                *stopped.lock().unwrap() = Some(Instant::now());
            });
            run(t.path(), "content:nowhere", false, How::default(), &cancel, &|_| {}).unwrap();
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
