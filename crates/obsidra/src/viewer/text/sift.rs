//! Goes through every line of a log on a thread: how bad each one is, and which ones are asked for.

use super::pages::{Got, PIECE, ends, read};
use obsidra_core::text::log::{self, Level};
use obsidra_core::text::{Coding, decode};
use obsidra_core::{Cancel, t};
use regex::bytes::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::fs::File;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Bits of a found line that hold its length.
const LEN: u32 = 20;
// shortcut: 64 MB of places. Past that many lines the filter keeps no more; a filter that lets so much through is none.
const MOST: usize = 8 << 20;

/// What a line must hold to be shown.
#[derive(Default)]
pub struct Wanted {
    with: Vec<Regex>,
    without: Vec<Regex>,
    pub least: Option<Level>,
}

impl Wanted {
    /// `words -without "a phrase" /an expression/`: a line needs all of it, in any order.
    pub fn new(text: &str, least: Option<Level>) -> Result<Self, String> {
        let mut wanted = Wanted { least, ..Default::default() };
        let mut rest = text.trim_start();
        while !rest.is_empty() {
            let (not, bare) = match rest.strip_prefix('-').filter(|r| !r.is_empty() && !r.starts_with(' ')) {
                Some(bare) => (true, bare),
                None => (false, rest),
            };
            let quoted = |mark: char| bare.strip_prefix(mark).and_then(|r| r.split_once(mark)).filter(|(inner, after)| !inner.is_empty() && (after.is_empty() || after.starts_with(' ')));
            let (words, after) = if let Some((phrase, after)) = quoted('"') {
                (regex::escape(phrase), after)
            } else if let Some((expression, after)) = quoted('/') {
                (expression.to_owned(), after)
            } else {
                let (word, after) = bare.split_once(' ').unwrap_or((bare, ""));
                (regex::escape(word), after)
            };
            let found = RegexBuilder::new(&words).case_insensitive(true).size_limit(1 << 20).build().map_err(|_| t!("Not a valid expression"))?;
            if not { wanted.without.push(found) } else { wanted.with.push(found) }
            rest = after.trim_start();
        }
        Ok(wanted)
    }

    pub fn is_all(&self) -> bool {
        self.with.is_empty() && self.without.is_empty() && self.least.is_none()
    }

    fn takes(&self, line: &[u8], level: Option<Level>) -> bool {
        self.least.is_none_or(|least| level.is_some_and(|l| l >= least)) && self.with.iter().all(|w| w.is_match(line)) && !self.without.iter().any(|w| w.is_match(line))
    }
}

/// How far it came, and what was found.
#[derive(Default)]
pub struct Sift {
    /// Only the kept lines are shown.
    pub on: bool,
    kept: Vec<u64>,
    /// How many lines there are of each level.
    pub counts: [u64; 4],
    /// The start of the last line, which may still grow, and what was known before it.
    at: u64,
    level: Option<Level>,
    before: (usize, [u64; 4]),
}

impl Sift {
    pub fn new(on: bool) -> Self {
        Sift { on, ..Default::default() }
    }

    pub fn len(&self) -> usize {
        self.kept.len()
    }

    pub fn looked_at(&self) -> u64 {
        self.at
    }

    fn start(&self, i: usize) -> u64 {
        self.kept[i] >> LEN
    }

    /// The kept lines that begin before this place.
    pub fn before(&self, place: u64) -> usize {
        self.kept.partition_point(|k| k >> LEN < place)
    }

    /// Where these lines begin and end, and where the next kept one begins.
    pub fn lines(&self, range: std::ops::Range<usize>, len: u64) -> Vec<(u64, u64, u64)> {
        (range.start..range.end.min(self.kept.len())).map(|i| {
            let start = self.start(i);
            (start, start + (self.kept[i] & ((1 << LEN) - 1)), if i + 1 < self.kept.len() { self.start(i + 1) } else { len.max(start + 1) })
        }).collect()
    }

    pub fn shows(&self, place: u64) -> bool {
        let i = self.before(place + 1);
        !self.on || i > 0 && place < self.start(i - 1) + (self.kept[i - 1] & ((1 << LEN) - 1))
    }
}

/// Goes on from where `sift` is, up to the end of the file.
pub fn run(file: &File, coding: Coding, wanted: &Wanted, sift: &Arc<Mutex<Sift>>, stop: &Cancel, tell: &async_channel::Sender<Got>) {
    let plain = coding.unit() == 1;
    let (mut at, mut level) = {
        let mut s = sift.lock().unwrap();
        if stop.is_cancelled() {
            return;
        }
        let (kept, counts) = s.before;
        s.kept.truncate(kept);
        s.counts = counts;
        (s.at, s.level)
    };
    let on = !wanted.is_all();
    // The level of a line, and its place when it is kept.
    let see = |line: &[u8], start: u64, len: u64, above: Option<Level>| {
        let text = if plain { Cow::Borrowed(line) } else { Cow::Owned(decode(line, coding).0.into_bytes()) };
        // Lines below an error that say nothing about themselves belong to it: a trace, a dump.
        let level = log::level(&text).map(|l| l.0).or(above.filter(|_| log::time(&text).is_none()));
        (level, (on && wanted.takes(&text, level)).then(|| start << LEN | len.min((1 << LEN) - 1)))
    };
    let mut told = Instant::now();
    loop {
        let piece = read(file, at, PIECE);
        let last = piece.len() < PIECE;
        let mut found = vec![];
        let mut from = 0;
        for end in ends(&piece, coding) {
            found.push(see(piece[from..end].trim_ascii_end(), at + from as u64, (end - from) as u64, level));
            level = found[found.len() - 1].0;
            from = end;
        }
        let mut next = at + from as u64;
        let mut tail = None;
        if last {
            tail = (from < piece.len()).then(|| see(&piece[from..], next, (piece.len() - from) as u64, level));
        } else if from == 0 {
            // One line longer than all of this: its first part speaks for it.
            found.push(see(&piece, at, u64::MAX, level));
            level = found[0].0;
            next += piece.len() as u64;
            while !stop.is_cancelled() {
                let more = read(file, next, PIECE);
                let end = ends(&more, coding).next();
                next += end.unwrap_or(more.len()) as u64;
                if end.is_some() || more.is_empty() {
                    break;
                }
            }
        }
        let mut s = sift.lock().unwrap();
        // Looked at under the lock: whoever cancels may have started over.
        if stop.is_cancelled() {
            return;
        }
        let mut add = |all: Vec<(Option<Level>, Option<u64>)>| {
            for (level, kept) in all {
                if let Some(l) = level {
                    s.counts[l as usize] += 1;
                }
                s.kept.extend(kept);
            }
            s.kept.truncate(MOST);
            (s.kept.len(), s.counts)
        };
        let before = add(found);
        add(tail.into_iter().collect());
        s.before = before;
        (s.at, s.level) = (next, level);
        drop(s);
        at = next;
        if last || told.elapsed().as_millis() > 150 {
            told = Instant::now();
            if tell.send_blocking(Got::Sifted(last)).is_err() || last {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sifted(text: &[u8], words: &str, least: Option<Level>) -> (Vec<String>, [u64; 4]) {
        let path = std::env::temp_dir().join(format!("obsidra-sift-{}-{:?}", std::process::id(), std::thread::current().id()));
        let sift = Arc::new(Mutex::new(Sift { on: true, ..Default::default() }));
        let (tell, _told) = async_channel::unbounded();
        let wanted = Wanted::new(words, least).unwrap();
        // In two parts, as when it is written while it is read; the first one ends inside of a line.
        for part in [text.len() * 2 / 3, text.len()] {
            std::fs::write(&path, &text[..part]).unwrap();
            run(&File::open(&path).unwrap(), Coding::default(), &wanted, &sift, &Cancel::default(), &tell);
        }
        std::fs::remove_file(&path).unwrap();
        let s = sift.lock().unwrap();
        let lines = s.lines(0..s.len(), text.len() as u64);
        assert!(lines.windows(2).all(|w| w[0].2 == w[1].0) && lines.last().is_none_or(|l| l.2 == text.len() as u64));
        assert!(lines.iter().all(|l| s.shows(l.0) && s.shows(l.1 - 1)));
        (lines.iter().map(|l| String::from_utf8_lossy(&text[l.0 as usize..l.1.min(text.len() as u64) as usize]).trim_end().chars().take(40).collect()).collect(), s.counts)
    }

    #[test]
    fn words_and_levels() {
        let text = b"10:00:00 INFO start\n10:00:01 ERROR no disk\n  at main\n  at run\n10:00:02 plain\n10:00:03 WARN Disk full\n10:00:04 ERROR last";
        let all = |words, least| sifted(text, words, least).0;
        assert_eq!(sifted(text, "", None).1, [0, 1, 1, 4]);
        assert_eq!(all("disk", None), ["10:00:01 ERROR no disk", "10:00:03 WARN Disk full"]);
        assert_eq!(all("disk -full", None), ["10:00:01 ERROR no disk"]);
        assert_eq!(all("\"no disk\" error", None), ["10:00:01 ERROR no disk"]);
        assert_eq!(all("/^10:00:0[04]/", None), ["10:00:00 INFO start", "10:00:04 ERROR last"]);
        assert_eq!(all("", Some(Level::Error)), ["10:00:01 ERROR no disk", "  at main", "  at run", "10:00:04 ERROR last"]);
        assert_eq!(all("- \"open /half", None), Vec::<String>::new());
        assert!(Wanted::new("/(/", None).is_err() && Wanted::new("  ", None).unwrap().is_all());
    }

    #[test]
    fn a_line_longer_than_a_piece() {
        let mut text = b"one\nERROR ".to_vec();
        text.resize(3 * PIECE, b'x');
        text.extend(b"\ntwo\nERROR three\n");
        let (lines, counts) = sifted(&text, "error", None);
        assert_eq!((lines.len(), counts[3]), (2, 4));
        assert_eq!(lines[1], "ERROR three");
    }
}
