//! Works out new names for many files at once. Nothing is renamed here: `plan` is what the dialog
//! shows, and its lines become an `ops::Request::Rename`.

use crate::t;
use crate::ops::{names, sys};
use crate::meta::{self, Meta, Need};
use crate::{Entry, format};
use regex::bytes::{NoExpand, Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    #[default]
    Keep,
    Lower,
    Upper,
    /// Every Word
    Title,
    /// First word
    Sentence,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// `{name}`, `{n}` (`{nnn}` for 001), `{date}` (last change), `{ext}`, `{folder}`, `{size}`, and what is
    /// written inside: `WORDS`. Empty: keep the name.
    pub template: String,
    pub find: String,
    pub replace: String,
    pub regex: bool,
    pub match_case: bool,
    /// Find in the extension too.
    pub extension: bool,
    pub case: Case,
    /// Drop spaces at the ends and double ones inside.
    pub trim: bool,
    pub start: u64,
}

/// What only a look into the file tells. `meta::learn` has to have read it before `plan`.
pub const WORDS: [&str; 9] = ["taken", "camera", "width", "height", "artist", "album", "title", "track", "year"];

impl Rule {
    pub fn reads_files(&self) -> bool {
        WORDS.iter().any(|w| self.template.contains(&format!("{{{w}}}")))
    }
}

impl Default for Rule {
    fn default() -> Self {
        Rule { template: String::new(), find: String::new(), replace: String::new(), regex: false, match_case: false, extension: false, case: Case::Keep, trim: false, start: 1 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub old: PathBuf,
    /// The new name only: a bad one, with a slash in it, would be a different place as a path.
    pub name: OsString,
    pub problem: Option<&'static str>,
    /// The file does not say everything the name asks for, so something general stands in its place.
    pub stand_in: bool,
}

impl Line {
    pub fn changes(&self) -> bool {
        self.old.file_name() != Some(&self.name)
    }

    pub fn target(&self) -> PathBuf {
        self.old.with_file_name(&self.name)
    }
}

/// One line for each entry, in order. The error is about the search pattern.
pub fn plan(entries: &[Arc<Entry>], rule: &Rule) -> Result<Vec<Line>, String> {
    let find = match rule.find.as_str() {
        "" => None,
        text => {
            let pattern = if rule.regex { Cow::Borrowed(text) } else { regex::escape(text).into() };
            let built = RegexBuilder::new(&pattern).case_insensitive(!rule.match_case).build();
            Some(built.map_err(|e| e.to_string().lines().last().unwrap_or_default().trim_start_matches("error: ").to_string())?)
        }
    };
    let named = |(i, e): (usize, &Arc<Entry>)| {
        let (name, stand_in) = rename(e, rule, find.as_ref(), rule.start + i as u64);
        Line { old: e.path(), problem: names::problem(&name), name, stand_in }
    };
    let mut lines: Vec<Line> = entries.iter().enumerate().map(named).collect();
    let mut wanted: HashMap<PathBuf, usize> = HashMap::new();
    lines.iter().filter(|l| l.problem.is_none()).for_each(|l| *wanted.entry(l.target()).or_default() += 1);
    let leaving: HashSet<PathBuf> = lines.iter().filter(|l| l.changes()).map(|l| l.old.clone()).collect();
    for line in lines.iter_mut().filter(|l| l.changes() && l.problem.is_none()) {
        let new = line.target();
        if wanted[&new] > 1 {
            line.problem = Some(t!("Another item gets the same name"));
        // "a" to "A" on FAT finds itself; the engine sorts that out, and refuses a real clash.
        } else if !leaving.contains(&new) && sys::exists(&new) && !line.old.as_os_str().eq_ignore_ascii_case(&new) {
            line.problem = Some(t!("This name is already in use"));
        }
    }
    Ok(lines)
}

/// The name a template gives to one file, without its ending. For what is written inside, as in `plan`.
pub fn filled(entry: &Entry, template: &str, number: u64) -> OsString {
    let (stem, ext) = names::split(&entry.name, false);
    OsString::from_vec(fill(template, stem, ext, entry, number).0)
}

fn rename(entry: &Entry, rule: &Rule, find: Option<&Regex>, number: u64) -> (OsString, bool) {
    let (stem, ext) = names::split(&entry.name, entry.is_dir());
    let mut ext = Cow::Borrowed(ext);
    let mut stem = Cow::Borrowed(stem);
    let mut stand_in = false;
    if !rule.template.is_empty() {
        let filled = fill(&rule.template, &stem, &ext, entry, number);
        stand_in = filled.1;
        stem = filled.0.into();
        if rule.template.contains("{ext}") {
            ext = Cow::Borrowed(b"");
        }
    }
    if let Some(find) = find {
        let put = |text: &[u8]| if rule.regex { find.replace_all(text, rule.replace.as_bytes()).into_owned() } else { find.replace_all(text, NoExpand(rule.replace.as_bytes())).into_owned() };
        if rule.extension {
            let whole = OsString::from_vec(put(&[&stem[..], &ext[..]].concat()));
            let (a, b) = names::split(&whole, entry.is_dir());
            (stem, ext) = (a.to_vec().into(), b.to_vec().into());
        } else {
            stem = put(&stem).into();
        }
    }
    if rule.trim {
        stem = stem.split(|b| *b == b' ' || *b == b'\t').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(&b' ').into();
    }
    if rule.case != Case::Keep {
        stem = recase(&stem, rule.case).into();
    }
    (OsString::from_vec([&stem[..], &ext[..]].concat()), stand_in)
}

/// A word for what the file says about itself, and whether it does not say it.
fn told(word: &str, meta: &Meta, entry: &Entry, name: &[u8]) -> Option<(Vec<u8>, bool)> {
    let text = |t: &Option<Box<str>>, other: &str| (t.as_deref().unwrap_or(other).replace('/', "-").into_bytes(), t.is_none());
    let number = |n: Option<u32>| (n.unwrap_or(0).to_string().into_bytes(), n.is_none());
    Some(match word {
        "taken" => (day(meta.taken.unwrap_or(entry.modified)).into_bytes(), meta.taken.is_none()),
        "camera" => text(&meta.camera, t!("Unknown camera")),
        "width" => number(meta.pixels.map(|p| p.0)),
        "height" => number(meta.pixels.map(|p| p.1)),
        "artist" => text(&meta.artist, t!("Unknown artist")),
        "album" => text(&meta.album, t!("Unknown album")),
        "title" if meta.title.is_none() => (name.to_vec(), true),
        "title" => text(&meta.title, ""),
        "track" => (format!("{:02}", meta.track.unwrap_or(0)).into_bytes(), meta.track.is_none()),
        "year" => {
            let own = meta.year.map(i32::from).or(meta.taken.map(|t| format::local_time(t).tm_year + 1900));
            (format!("{:04}", own.unwrap_or(format::local_time(entry.modified).tm_year + 1900)).into_bytes(), own.is_none())
        }
        _ => return None,
    })
}

fn day(at: i64) -> String {
    let t = format::local_time(at);
    format!("{:04}-{:02}-{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday)
}

fn fill(template: &str, name: &[u8], ext: &[u8], entry: &Entry, number: u64) -> (Vec<u8>, bool) {
    let meta = if WORDS.iter().any(|w| template.contains(w)) { meta::known(entry, Need::MEDIA) } else { None }.unwrap_or_default();
    let mut stand_in = false;
    let mut out = vec![];
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.extend_from_slice(&rest.as_bytes()[..open]);
        rest = &rest[open..];
        let Some(close) = rest.find('}') else { break };
        match &rest[1..close] {
            "name" => out.extend_from_slice(name),
            "ext" => out.extend_from_slice(ext.strip_prefix(b".").unwrap_or(ext)),
            "date" => out.extend_from_slice(day(entry.modified).as_bytes()),
            "folder" => out.extend_from_slice(entry.dir.file_name().unwrap_or_default().as_encoded_bytes()),
            "size" if !entry.is_dir() => out.extend_from_slice(format::size(entry.size).as_bytes()),
            "size" => stand_in = true,
            n if !n.is_empty() && n.bytes().all(|b| b == b'n') => out.extend_from_slice(format!("{number:0width$}", width = n.len()).as_bytes()),
            word => match told(word, &meta, entry, name) {
                Some((text, general)) => {
                    out.extend_from_slice(&text);
                    stand_in |= general;
                }
                None => out.extend_from_slice(&rest.as_bytes()[..=close]),
            },
        }
        rest = &rest[close + 1..];
    }
    out.extend_from_slice(rest.as_bytes());
    (out, stand_in)
}

/// Bytes that are not text pass through unchanged.
fn recase(name: &[u8], case: Case) -> Vec<u8> {
    let mut out = vec![];
    let mut fresh = true;
    for chunk in name.utf8_chunks() {
        for c in chunk.valid().chars() {
            let upper = match case {
                Case::Keep => unreachable!("checked by the caller"),
                Case::Lower => false,
                Case::Upper => true,
                Case::Title | Case::Sentence => fresh,
            };
            let text: String = if upper { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
            out.extend_from_slice(text.as_bytes());
            if c.is_alphanumeric() {
                fresh = false;
            } else if case == Case::Title && c != '\'' && c != '\u{2019}' {
                fresh = true;
            }
        }
        out.extend_from_slice(chunk.invalid());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::list::entry_for;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    fn names_in(files: &[&[u8]], rule: Rule) -> Vec<(String, bool)> {
        let t = tempfile::tempdir().unwrap();
        let path = |n: &[u8]| t.path().join(OsStr::from_bytes(n));
        files.iter().for_each(|n| std::fs::write(path(n), "").unwrap());
        let entries: Vec<_> = files.iter().map(|n| Arc::new(entry_for(&path(n)).unwrap())).collect();
        let show = |l: Line| (l.name.as_bytes().escape_ascii().to_string().replace(r"\'", "'"), l.problem.is_some());
        plan(&entries, &rule).unwrap().into_iter().map(show).collect()
    }

    fn one(name: &str, rule: Rule) -> String {
        names_in(&[name.as_bytes()], rule).remove(0).0
    }

    fn text(s: &str) -> String {
        s.into()
    }

    #[test]
    fn rules() {
        let d = Rule::default;
        assert_eq!(one("IMG_1.jpg", Rule { find: text("img_"), replace: text("$1 "), ..d() }), "$1 1.jpg");
        assert_eq!(one("a.b.jpg", Rule { find: text("."), replace: text("-"), ..d() }), "a-b.jpg");
        assert_eq!(one("2024-05.txt", Rule { find: text(r"(\d+)-(\d+)"), replace: text("$2-$1"), regex: true, ..d() }), "05-2024.txt");
        assert_eq!(one("a.jpeg", Rule { find: text("jpeg"), replace: text("jpg"), extension: true, ..d() }), "a.jpg");
        assert_eq!(one("x.tar.gz", Rule { template: text("Trip {nnn} {name}"), start: 7, ..d() }), "Trip 007 x.tar.gz");
        assert_eq!(one("x.gz", Rule { template: text("{ext}_{name} {what} {"), ..d() }), "gz_x {what} {");
        assert_eq!(one("  the  END of.Txt", Rule { case: Case::Title, trim: true, ..d() }), "The End Of.Txt");
        assert_eq!(one("DON'T stop.txt", Rule { case: Case::Title, ..d() }), "Don't Stop.txt");
        assert_eq!(names_in(&[b"A\xffB.txt"], Rule { case: Case::Lower, ..d() })[0].0, r"a\xffb.txt");
        assert!(plan(&[], &Rule { find: text("("), regex: true, ..d() }).is_err());
    }

    #[test]
    fn words_from_inside() {
        let mut song = Meta::default();
        (song.artist, song.title, song.track, song.year) = (Some("AC/DC".into()), Some("T.N.T.".into()), Some(3), Some(1975));
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("Loud");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.mp3"), "12345").unwrap();
        let entry = entry_for(&dir.join("a.mp3")).unwrap();
        let say = |word: &str, meta: &Meta| told(word, meta, &entry, b"a").map(|(text, general)| (String::from_utf8(text).unwrap(), general));
        assert_eq!(say("artist", &song), Some((text("AC-DC"), false)));
        assert_eq!(say("track", &song), Some((text("03"), false)));
        assert_eq!(say("year", &song), Some((text("1975"), false)));
        assert_eq!(say("album", &song), Some((text("Unknown album"), true)));
        assert_eq!(say("title", &Meta::default()), Some((text("a"), true)));
        assert_eq!(say("taken", &Meta::default()), Some((day(entry.modified), true)));
        assert_eq!(say("nonsense", &song), None);
        assert!(WORDS.iter().all(|w| say(w, &song).is_some()));
        // A file that was never read gets the stand-ins, and says so.
        let rule = Rule { template: text("{folder} {size} {artist}"), ..Rule::default() };
        let line = plan(&[Arc::new(entry)], &rule).unwrap().remove(0);
        assert_eq!((line.name.to_str().unwrap(), line.stand_in), ("Loud 5 B Unknown artist.mp3", true));
        assert!(rule.reads_files() && !Rule { template: text("{name} title"), ..rule }.reads_files());
    }

    #[test]
    fn clashes_are_found() {
        let d = Rule::default;
        let same = names_in(&[b"a1", b"a2"], Rule { find: text("[12]"), regex: true, ..d() });
        assert!(same.iter().all(|l| l.1), "{same:?}");
        // "1" becomes "2" while "2" becomes "3": fine.
        assert!(names_in(&[b"1", b"2"], Rule { template: text("{n}"), start: 2, ..d() }).iter().all(|l| !l.1));
        assert!(names_in(&[b"abc"], Rule { find: text("abc"), ..d() })[0].1, "an empty name");
        assert!(names_in(&[b"abc"], Rule { find: text("b"), replace: text("/"), ..d() })[0].1);
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a"), "").unwrap();
        std::fs::write(t.path().join("b"), "").unwrap();
        let only_a = [Arc::new(entry_for(&t.path().join("a")).unwrap())];
        assert!(plan(&only_a, &Rule { template: text("b"), ..d() }).unwrap()[0].problem.is_some());
    }
}
