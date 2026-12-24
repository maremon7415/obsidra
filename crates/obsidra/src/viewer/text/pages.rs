//! Reads a file of any size a few rows at a time, counts its lines and looks through it, on threads of its own.
//! Nothing here grows with the size of the file.

use obsidra_core::t;
use super::find::{self, MOST};
use super::sift::{self, Sift, Wanted};
use crate::viewer::How;
use crate::viewer::syntax::{Language, State, find as language_of};
use obsidra_core::Cancel;
use obsidra_core::text::log;
use obsidra_core::text::secret::{Finder, Hide};
use obsidra_core::text::{Coding, decode, encode, line_feeds};
use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// A longer line goes on in the next row, without a number.
const ROW: usize = 4000;
pub const PIECE: usize = 1 << 20;
/// Places of lines that are remembered; when there are more, every other one is dropped.
const MARKS: usize = 1 << 15;
/// Farther than this from a known line nobody counts just to show a number.
const COUNT: u64 = 256 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Text(Coding),
    /// So many bytes in a row.
    Bytes(usize),
}

#[derive(Clone, Default, Debug)]
pub struct Row {
    pub at: u64,
    pub end: u64,
    /// Without the line end.
    pub raw: Vec<u8>,
    pub text: String,
    /// The line begins here, and does not go on from the row above.
    pub first: bool,
    pub number: Option<u64>,
    /// Coloured words: bytes of `text` and the kind.
    pub runs: Vec<(u32, u32, u8)>,
    pub secrets: Vec<Range<usize>>,
    /// Of a line of a log, or of the line that it belongs to.
    pub level: Option<log::Level>,
}

impl Row {
    /// The place in the file of a byte of `text`.
    pub fn place(&self, kind: Kind, byte: usize) -> u64 {
        let Kind::Text(coding) = kind else { return self.at };
        let before = &self.text[..byte.min(self.text.len())];
        let chars = before.chars().count();
        let on = if coding.letters == Coding::default().letters {
            let (mut on, mut left) = (0, chars);
            for chunk in self.raw.utf8_chunks() {
                for c in chunk.valid().chars().take(left) {
                    on += c.len_utf8();
                    left -= 1;
                }
                if left == 0 {
                    break;
                }
                if !chunk.invalid().is_empty() {
                    on += chunk.invalid().len();
                    left -= 1;
                }
            }
            on
        } else if coding.unit() == 1 && self.raw.len() == self.text.chars().count() {
            chars
        } else {
            encode(before, Coding { mark: false, ..coding }).map_or(chars, |b| b.len())
        };
        self.at + (on.min(self.raw.len())) as u64
    }

    /// The byte of `text` for a place in the file.
    pub fn byte(&self, kind: Kind, place: u64) -> usize {
        let to = (place.saturating_sub(self.at) as usize).min(self.raw.len());
        let Kind::Text(coding) = kind else { return 0 };
        let chars = decode(&self.raw[..to], Coding { mark: false, ..coding }).0.chars().count();
        self.text.char_indices().nth(chars).map_or(self.text.len(), |(i, _)| i)
    }
}

/// Where every so many lines begin.
struct Marks {
    step: u64,
    places: Vec<u64>,
    /// How far the counting has come, and the lines that begin up to there.
    read: u64,
    lines: u64,
}

impl Default for Marks {
    fn default() -> Self {
        Marks { step: 256, places: vec![0], read: 0, lines: 1 }
    }
}

pub enum Ask {
    /// Rows from a place on, which is the start of a row.
    Below { from: u64, count: usize },
    /// Rows that end where this one begins.
    Above { to: u64, count: usize },
    /// Rows from the line that holds this place.
    At { place: u64, count: usize },
    Line { number: u64, count: usize },
    /// The first line of a log from this moment on. Of a day that is not said: the one of the line at `near`.
    Time { time: log::Time, near: u64, count: usize },
    /// The number of the line that begins here.
    Number(u64),
}

pub enum Got {
    Below(Vec<Row>),
    Above(Vec<Row>),
    /// Everything before is forgotten. The place that was asked for comes along.
    Fresh(Vec<Row>, u64),
    /// The language is known now, so the rows can be asked for again, with colours.
    Coloured,
    Number(u64, Option<u64>),
    /// Lines so far, and whether that is all.
    Counted(u64, bool),
    /// Matches so far, and whether that is all; the first number tells one search from the next.
    Found(u64, Vec<(u64, u32)>, bool),
    /// More lines were looked at for their levels and the filter, and whether these were all.
    Sifted(bool),
}

pub struct Pages {
    asks: Sender<Ask>,
    len: Arc<AtomicU64>,
    file: Arc<File>,
    pub kind: Kind,
    marks: Arc<Mutex<Marks>>,
    tell: async_channel::Sender<Got>,
    counting: Mutex<Cancel>,
    finding: Mutex<Cancel>,
    /// The lines of a log. None: this is not one.
    log: Option<Log>,
}

struct Log {
    sift: Arc<Mutex<Sift>>,
    wanted: Mutex<Arc<Wanted>>,
    going: Mutex<Cancel>,
}

/// Blocks. What can't be read is left out.
pub fn read(file: &File, at: u64, most: usize) -> Vec<u8> {
    let mut out = vec![0; most];
    let mut have = 0;
    while have < most {
        match file.read_at(&mut out[have..], at + have as u64) {
            Ok(n) if n > 0 => have += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => break,
        }
    }
    out.truncate(have);
    out
}

/// A part of a file as a file of its own. Written beside and renamed.
pub fn save_part(file: &File, from: u64, to: u64, path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let part = obsidra_core::ops::temp_in(path.parent().ok_or(std::io::ErrorKind::NotFound)?);
    let work = || {
        let mut new = File::create_new(&part)?;
        let mut at = from;
        while at < to {
            let piece = read(file, at, PIECE.min((to - at) as usize));
            if piece.is_empty() {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            new.write_all(&piece)?;
            at += piece.len() as u64;
        }
        new.sync_all()?;
        std::fs::rename(&part, path)
    };
    work().inspect_err(|_| _ = std::fs::remove_file(&part))
}

impl Pages {
    /// `written` is when the file was last changed, for a log; None: it is none.
    pub fn open(file: File, kind: Kind, name: String, hide: Hide, written: Option<i64>) -> std::io::Result<(Self, async_channel::Receiver<Got>)> {
        let file = Arc::new(file);
        let len = Arc::new(AtomicU64::new(file.metadata()?.len()));
        let (asks, inbox) = channel();
        let (tell, told) = async_channel::unbounded();
        let marks = Arc::new(Mutex::new(Marks::default()));
        let reader = Reader { file: file.clone(), len: len.clone(), kind, marks: marks.clone(), language: None, hide, written, sift: written.map(|_| Arc::default()) };
        let log = reader.sift.clone().map(|sift| Log { sift, wanted: Mutex::default(), going: Mutex::default() });
        let out = tell.clone();
        std::thread::Builder::new().name("pages".into()).spawn(move || reader.work(&name, &inbox, &out))?;
        let pages = Pages { asks, len, file, kind, marks, tell, counting: Mutex::default(), finding: Mutex::default(), log };
        pages.count();
        pages.go_on();
        Ok((pages, told))
    }

    pub fn ask(&self, what: Ask) {
        let _ = self.asks.send(what);
    }

    pub fn len(&self) -> u64 {
        self.len.load(Relaxed)
    }

    pub fn file(&self) -> Arc<File> {
        self.file.clone()
    }

    /// The file has this size now. True when it only grew.
    pub fn grown(&self, new: u64) -> bool {
        let old = self.len.swap(new, Relaxed);
        self.counting.lock().unwrap().cancel();
        if new < old {
            *self.marks.lock().unwrap() = Marks::default();
        }
        self.count();
        self.go_on();
        new >= old
    }

    pub fn sift(&self) -> Option<std::sync::MutexGuard<'_, Sift>> {
        self.log.as_ref().map(|l| l.sift.lock().unwrap())
    }

    /// From now on only these lines of a log are shown.
    pub fn filter(&self, wanted: Wanted) {
        let Some(log) = &self.log else { return };
        log.going.lock().unwrap().cancel();
        *log.sift.lock().unwrap() = Sift::new(!wanted.is_all());
        *log.wanted.lock().unwrap() = Arc::new(wanted);
        self.go_on();
    }

    /// Looks at the lines of a log that were not looked at yet.
    fn go_on(&self) {
        let (Some(log), Kind::Text(coding)) = (&self.log, self.kind) else { return };
        let stop = Cancel::default();
        std::mem::replace(&mut *log.going.lock().unwrap(), stop.clone()).cancel();
        let (file, wanted, sift, tell) = (self.file.clone(), log.wanted.lock().unwrap().clone(), log.sift.clone(), self.tell.clone());
        let _ = std::thread::Builder::new().name("sift".into()).spawn(move || sift::run(&file, coding, &wanted, &sift, &stop, &tell));
    }

    fn count(&self) {
        let Kind::Text(coding) = self.kind else { return };
        let stop = Cancel::default();
        std::mem::replace(&mut *self.counting.lock().unwrap(), stop.clone()).cancel();
        let (file, len, marks, tell) = (self.file.clone(), self.len.clone(), self.marks.clone(), self.tell.clone());
        let _ = std::thread::Builder::new().name("lines".into()).spawn(move || {
            let mut at = marks.lock().unwrap().read;
            let mut told = std::time::Instant::now();
            let mut last = 0;
            loop {
                let piece = read(&file, at, PIECE);
                let mut m = marks.lock().unwrap();
                // Looked at under the lock: whoever cancels may have started over.
                if stop.is_cancelled() {
                    return;
                }
                for end in ends(&piece, coding) {
                    if m.lines.is_multiple_of(m.step) {
                        m.places.push(at + end as u64);
                        if m.places.len() > MARKS {
                            m.step *= 2;
                            let mut keep = false;
                            m.places.retain(|_| {
                                keep = !keep;
                                keep
                            });
                        }
                    }
                    m.lines += 1;
                    last = at + end as u64;
                }
                at += piece.len() as u64;
                m.read = at;
                let lines = m.lines;
                drop(m);
                let over = piece.len() < PIECE || at >= len.load(Relaxed);
                if over || told.elapsed().as_millis() > 150 {
                    told = std::time::Instant::now();
                    if tell.send_blocking(Got::Counted(lines - u64::from(over && last == at && lines > 1), over)).is_err() {
                        return;
                    }
                }
                if over {
                    return;
                }
            }
        });
    }

    /// Looks through all of the file. Told in parts, so the first match shows at once.
    pub fn find(&self, id: u64, how: &How) -> Result<(), String> {
        let stop = Cancel::default();
        std::mem::replace(&mut *self.finding.lock().unwrap(), stop.clone()).cancel();
        if how.words.is_empty() {
            return Ok(());
        }
        let wanted = pattern(how, self.kind)?;
        let (file, tell, whole) = (self.file.clone(), self.tell.clone(), how.whole);
        let unit = if let Kind::Text(c) = self.kind { c.unit() as u64 } else { 1 };
        let _ = std::thread::Builder::new().name("find".into()).spawn(move || {
            const OVER: usize = 64 << 10;
            let (mut at, mut from, mut all) = (0u64, 0u64, 0);
            loop {
                let piece = read(&file, at, 4 * PIECE + OVER);
                let last = piece.len() < 4 * PIECE + OVER;
                let edge = if last { piece.len() } else { 4 * PIECE };
                let word = |i: Option<usize>| i.and_then(|i| piece.get(i)).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b >= 0x80);
                let mut found = vec![];
                for m in wanted.find_iter(&piece) {
                    if m.start() >= edge && !last {
                        break;
                    }
                    let place = at + m.start() as u64;
                    let inside = word(Some(m.start())) && word(m.start().checked_sub(1)) || word(m.end().checked_sub(1)) && word(Some(m.end()));
                    if place < from || m.is_empty() || !place.is_multiple_of(unit) || (whole && inside) {
                        continue;
                    }
                    from = at + m.end() as u64;
                    found.push((place, m.len() as u32));
                }
                all += found.len();
                let over = last || all >= MOST;
                if stop.is_cancelled() || tell.send_blocking(Got::Found(id, found, over)).is_err() || over {
                    return;
                }
                at += edge as u64;
            }
        });
        Ok(())
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        self.counting.lock().unwrap().cancel();
        self.finding.lock().unwrap().cancel();
        if let Some(log) = &self.log {
            log.going.lock().unwrap().cancel();
        }
    }
}

fn pattern(how: &How, kind: Kind) -> Result<regex::bytes::Regex, String> {
    let coding = if let Kind::Text(c) = kind { c } else { Coding::default() };
    let plain = coding.letters == Coding::default().letters;
    let digits: String = how.words.chars().filter(|c| !c.is_whitespace()).collect();
    let words = if matches!(kind, Kind::Bytes(_)) && !how.regex && digits.len() >= 2 && digits.len().is_multiple_of(2) && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        // "de ad be ef" are bytes, and may be the letters as well.
        let bytes: String = digits.as_bytes().chunks(2).map(|c| format!("\\x{}{}", c[0] as char, c[1] as char)).collect();
        format!("(?-ui:{bytes})|{}", regex::escape(&how.words))
    } else if how.regex {
        if !plain {
            return Err(t!("Only for UTF-8 text").into());
        }
        // The same limits as in the editor.
        find::pattern(how)?;
        how.words.clone()
    } else if plain {
        regex::escape(&how.words)
    } else {
        // Each letter as its bytes, in upper and lower case.
        let mut out = String::new();
        for c in how.words.chars() {
            let mut ways: Vec<char> = vec![c];
            if !how.case {
                ways.extend(c.to_lowercase().chain(c.to_uppercase()));
            }
            let bytes = |c: char| encode(c.encode_utf8(&mut [0; 4]), Coding { mark: false, ..coding }).ok();
            let mut ways: Vec<String> = ways.into_iter().filter_map(bytes).map(|b| b.iter().map(|b| format!("\\x{b:02x}")).collect()).collect();
            ways.sort();
            ways.dedup();
            if ways.is_empty() {
                return Err(t!("Not in this encoding").into());
            }
            out += &format!("(?-u:{})", ways.join("|"));
        }
        out
    };
    regex::bytes::RegexBuilder::new(&words).case_insensitive(!how.case && plain).multi_line(true).size_limit(4 << 20).build().map_err(|_| t!("Not a valid expression").into())
}

/// Where lines end: the place behind each line end, in bytes of `piece`.
pub fn ends(piece: &[u8], coding: Coding) -> impl Iterator<Item = usize> {
    let wide = coding.unit() == 2;
    // Little-endian: the zero comes after. Big-endian: before.
    let after = wide && encode("\n", Coding { mark: false, ..coding }).is_ok_and(|b| b[0] == b'\n');
    line_feeds(piece).filter_map(move |i| match () {
        _ if !wide => Some(i + 1),
        _ if after => (i.is_multiple_of(2) && piece.get(i + 1) == Some(&0)).then_some(i + 2),
        _ => (!i.is_multiple_of(2) && piece[i - 1] == 0).then_some(i + 1),
    })
}

struct Reader {
    file: Arc<File>,
    len: Arc<AtomicU64>,
    kind: Kind,
    marks: Arc<Mutex<Marks>>,
    language: Option<Language>,
    hide: Hide,
    written: Option<i64>,
    sift: Option<Arc<Mutex<Sift>>>,
}

impl Reader {
    fn work(mut self, name: &str, inbox: &Receiver<Ask>, out: &async_channel::Sender<Got>) {
        let mut named = false;
        while let Ok(ask) = inbox.recv() {
            let got = match ask {
                Ask::Below { from, count } => Got::Below(self.kept(|s| s.before(from)..s.before(from) + count).unwrap_or_else(|| self.below(from, count, u64::MAX))),
                Ask::Above { to, count } => Got::Above(self.kept(|s| s.before(to).saturating_sub(count)..s.before(to)).unwrap_or_else(|| self.above(to, count))),
                Ask::At { place, count } => Got::Fresh(self.at(place, count), place),
                Ask::Line { number, count } => {
                    let place = self.place_of(number);
                    Got::Fresh(self.at(place, count), place)
                }
                Ask::Time { time, near, count } => {
                    let place = self.place_at(time, near);
                    Got::Fresh(self.at(place, count), place)
                }
                Ask::Number(at) => Got::Number(at, self.number_at(at)),
            };
            if out.send_blocking(got).is_err() {
                return;
            }
            // Reading the grammars takes a moment, so the first rows come without colours.
            if !std::mem::replace(&mut named, true) && matches!(self.kind, Kind::Text(_)) && self.written.is_none() {
                let first = decode(&read(&self.file, 0, 400), Coding::default()).0;
                self.language = language_of(name, first.lines().next().unwrap_or_default());
                if self.language.is_some() && out.send_blocking(Got::Coloured).is_err() {
                    return;
                }
            }
        }
    }

    fn at(&self, place: u64, count: usize) -> Vec<Row> {
        self.kept(|s| {
            let first = s.before(place + 1).saturating_sub(1);
            first..first + count
        }).unwrap_or_else(|| self.below(self.start_of(place), count, u64::MAX))
    }

    /// The rows of these lines out of the ones that the filter keeps. None without a filter.
    fn kept(&self, which: impl FnOnce(&Sift) -> Range<usize>) -> Option<Vec<Row>> {
        let lines = {
            let sift = self.sift.as_ref()?.lock().unwrap();
            if !sift.on {
                return None;
            }
            sift.lines(which(&sift), self.len.load(Relaxed))
        };
        let mut rows: Vec<Row> = vec![];
        let mut above = None;
        for (from, to, next) in lines {
            let mut line = self.below(from, usize::MAX, to);
            // A trace goes on from the error above it, when nothing between them is hidden.
            if let (Some(row), Some((end, level))) = (line.first_mut(), above)
                && end == from && row.level.is_none() && log::time(row.text.as_bytes()).is_none()
            {
                row.level = level;
            }
            above = line.first().map(|r| (to, r.level));
            rows.extend(line);
            if let Some(last) = rows.last_mut() {
                last.end = next;
            }
        }
        Some(rows)
    }

    /// Where the first line stands that was written at that moment or later.
    fn place_at(&self, time: log::Time, near: u64) -> u64 {
        const STEP: u64 = 64 << 10;
        let written = self.written.unwrap_or_default();
        // The first time from here on, and the start of its line.
        let next = |at: u64| {
            let piece = read(&self.file, at, 4 * STEP as usize);
            let Kind::Text(coding) = self.kind else { return None };
            let mut from = 0;
            for end in ends(&piece, coding).chain([piece.len()]) {
                let line = &piece[from..end];
                let found = if coding.unit() == 1 { log::time(line) } else { log::time(decode(line, coding).0.as_bytes()) };
                if let Some((time, _)) = found {
                    return Some((time.at(written), at + from as u64, at + end as u64));
                }
                from = end;
            }
            None
        };
        let mut want = time.at(written);
        if let log::Time::Clock(clock) = time {
            // In a log that knows only the clock itself this is day 0.
            want += next(self.start_of(near)).map_or(0, |n| n.0.div_euclid(86400) * 86400) * i64::from(clock < 86400);
        }
        let (mut low, mut high) = (0, self.len.load(Relaxed));
        while high - low > STEP {
            let middle = low + (high - low) / 2;
            match next(self.start_of(middle)) {
                Some((time, ..)) if time < want => low = middle,
                _ => high = middle,
            }
        }
        let mut at = self.start_of(low);
        while let Some((time, from, end)) = next(at) {
            if time >= want {
                return from;
            }
            if end <= at {
                break;
            }
            at = end;
        }
        at
    }

    /// At most `count` rows, and none that begins at `until` or later.
    fn below(&self, from: u64, count: usize, until: u64) -> Vec<Row> {
        let mut rows = vec![];
        let (mut at, len) = (from, self.len.load(Relaxed));
        let coding = match self.kind {
            Kind::Bytes(wide) => {
                for raw in read(&self.file, at, wide * count).chunks(wide) {
                    rows.push(Row { at, end: at + raw.len() as u64, raw: raw.into(), first: true, ..Default::default() });
                    at += raw.len() as u64;
                }
                return rows;
            }
            Kind::Text(coding) => coding,
        };
        let mut first = self.is_start(at);
        let mut number = if first { self.number_at(at) } else { None };
        while rows.len() < count && at < until && at < len {
            let most = (until - at).saturating_add(2 * ROW as u64).min(PIECE as u64) as usize;
            let piece = read(&self.file, at, most.min((count - rows.len()).saturating_mul(200)).max(4 * ROW));
            let last = at + piece.len() as u64 >= len;
            let mut on = 0;
            while on < piece.len() && rows.len() < count && at + (on as u64) < until {
                let rest = &piece[on..];
                let line = ends(&rest[..rest.len().min(ROW + 2)], coding).next();
                if line.is_none() && rest.len() < ROW + 2 && !last {
                    break;
                }
                let end = line.unwrap_or_else(|| cut(rest, coding));
                let row = self.row(at + on as u64, &rest[..end], line.is_some(), coding);
                rows.push(Row { first, number: number.filter(|_| first), ..row });
                first = line.is_some();
                if first {
                    number = number.map(|n| n + 1);
                }
                on += end;
            }
            at += on as u64;
            if on == 0 {
                break;
            }
        }
        // Behind the last line end there is one more line, an empty one.
        if first && at >= len && rows.len() < count && at < until {
            rows.push(Row { at, end: at, first, number, ..Default::default() });
        }
        self.dress(&mut rows);
        rows
    }

    fn row(&self, at: u64, bytes: &[u8], ended: bool, coding: Coding) -> Row {
        let bare = Coding { mark: false, ..coding };
        let mark = if at == 0 { (mark(coding) as usize).min(bytes.len()) } else { 0 };
        let mut raw = &bytes[mark..];
        if ended {
            raw = &raw[..raw.len() - coding.unit()];
            let back = encode("\r", bare).unwrap_or_default();
            raw = raw.strip_suffix(&back[..]).unwrap_or(raw);
        }
        Row { at: at + mark as u64, end: at + bytes.len() as u64, raw: raw.into(), text: decode(raw, bare).0.replace('\0', "\u{2400}"), ..Default::default() }
    }

    /// Colours and secrets.
    fn dress(&self, rows: &mut [Row]) {
        let mut finder = Finder::new(self.hide);
        let mut state = self.language.map(State::new);
        // shortcut: the rows of one reading. A trace that began above them has no colour until it is read again.
        let mut above = None;
        for row in rows {
            row.secrets = finder.next(&row.text);
            if self.written.is_some() {
                let time = log::time(row.text.as_bytes()).filter(|_| row.first);
                let level = log::level(row.text.as_bytes()).filter(|_| row.first);
                above = level.as_ref().map(|l| l.0).or(above.filter(|_| time.is_none()));
                row.level = above;
                row.runs.extend(time.map(|(_, r)| (r.start as u32, r.end as u32, 1)));
                // The kinds of words that are red, amber, green and grey elsewhere.
                row.runs.extend(level.map(|(l, r)| (r.start as u32, r.end as u32, [1, 5, 3, 7][l as usize])));
            }
            let Some(state) = &mut state else { continue };
            // From characters to bytes.
            let runs = state.line(&mut row.text);
            let mut places = row.text.char_indices().map(|(i, _)| i as u32).chain([row.text.len() as u32]).zip(0u32..).peekable();
            let mut byte = |c: u32| {
                while places.next_if(|(_, i)| *i < c).is_some() {}
                places.peek().map_or(0, |(b, _)| *b)
            };
            row.runs = runs.into_iter().map(|(from, to, kind)| (byte(from), byte(to), kind)).collect();
        }
    }

    /// Whether a line begins here.
    fn is_start(&self, at: u64) -> bool {
        let Kind::Text(coding) = self.kind else { return true };
        let unit = coding.unit() as u64;
        at <= mark(coding) || ends(&read(&self.file, at.saturating_sub(unit), unit as usize), coding).next().is_some()
    }

    /// The start of the row that holds a place: of its line, or of a part of a very long one.
    fn start_of(&self, place: u64) -> u64 {
        let place = place.min(self.len.load(Relaxed));
        let coding = match self.kind {
            Kind::Bytes(wide) => return place / wide as u64 * wide as u64,
            Kind::Text(coding) => coding,
        };
        let unit = coding.unit() as u64;
        let from = place.saturating_sub(4 * ROW as u64) / unit * unit;
        let piece = read(&self.file, from, (place - from) as usize);
        if let Some(end) = ends(&piece, coding).last() {
            return from + end as u64;
        }
        if from == 0 {
            return 0;
        }
        // Somewhere in a very long line: at the start of a letter.
        let near = place / unit * unit;
        near + if coding.letters == Coding::default().letters { read(&self.file, near, 3).iter().take_while(|b| **b & 0xc0 == 0x80).count() as u64 } else { 0 }
    }

    fn above(&self, to: u64, count: usize) -> Vec<Row> {
        let coding = match self.kind {
            _ if to == 0 => return vec![],
            Kind::Bytes(wide) => {
                let from = to.saturating_sub((wide * count) as u64);
                return self.below(from, ((to - from) as usize).div_ceil(wide), to);
            }
            Kind::Text(coding) => coding,
        };
        // Far enough back for that many usual lines; what is too much is cut away again.
        let from = self.start_of(to.saturating_sub((count * 120).max(4 * ROW) as u64));
        let mut rows = self.below(from, usize::MAX, to);
        // The parts of a long line are counted from where the reading began, so the last one may reach too far.
        if let Some(last) = rows.last_mut().filter(|r| r.end > to) {
            let keep = ((to - last.at) as usize).min(last.raw.len());
            let short = self.row(last.at, &last.raw[..keep], false, coding);
            *last = Row { first: last.first, number: last.number, end: to, ..short };
        }
        rows.drain(..rows.len().saturating_sub(count));
        rows
    }

    /// The number of the line that begins at a place, once the counting got that far.
    fn number_at(&self, at: u64) -> Option<u64> {
        let Kind::Text(coding) = self.kind else { return None };
        let (from, mut line) = {
            let m = self.marks.lock().unwrap();
            if at > m.read {
                // The top of the file needs no counting.
                return (at <= mark(coding)).then_some(1);
            }
            let i = m.places.partition_point(|p| *p <= at).max(1) - 1;
            (m.places[i], i as u64 * m.step + 1)
        };
        if at - from > COUNT {
            return None;
        }
        let mut on = from;
        while on < at {
            let piece = read(&self.file, on, PIECE.min((at - on) as usize));
            if piece.is_empty() {
                break;
            }
            line += ends(&piece, coding).count() as u64;
            on += piece.len() as u64;
        }
        Some(line)
    }

    /// Where a line begins, counted from 1; the last one for a number that is too high.
    fn place_of(&self, number: u64) -> u64 {
        let Kind::Text(coding) = self.kind else { return 0 };
        let (mut start, mut line) = {
            let m = self.marks.lock().unwrap();
            let i = ((number.max(1) - 1) / m.step).min(m.places.len() as u64 - 1);
            (m.places[i as usize], i * m.step + 1)
        };
        let mut at = start;
        while line < number {
            let piece = read(&self.file, at, PIECE);
            for end in ends(&piece, coding).take((number - line) as usize) {
                start = at + end as u64;
                line += 1;
            }
            at += piece.len() as u64;
            if piece.len() < PIECE {
                break;
            }
        }
        start
    }
}

/// How long the mark at the start of the file is.
fn mark(coding: Coding) -> u64 {
    if coding.mark { encode("", coding).map_or(0, |m| m.len() as u64) } else { 0 }
}

/// Where to cut a line that is too long: not inside a letter.
fn cut(rest: &[u8], coding: Coding) -> usize {
    if rest.len() <= ROW {
        return rest.len();
    }
    let mut end = ROW;
    while coding.letters == Coding::default().letters && end > ROW - 4 && rest[end] & 0xc0 == 0x80 {
        end -= 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidra_core::text::{CODINGS, detect};

    fn open(bytes: &[u8]) -> (Pages, async_channel::Receiver<Got>, Coding) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("obsidra-pages-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        std::fs::write(&path, bytes).unwrap();
        let coding = detect(&bytes[..bytes.len().min(4096)], bytes.len() <= 4096).unwrap();
        let (pages, told) = Pages::open(File::open(&path).unwrap(), Kind::Text(coding), "a".into(), Hide::Nothing, None).unwrap();
        std::fs::remove_file(&path).unwrap();
        while !matches!(told.recv_blocking().unwrap(), Got::Counted(_, true)) {}
        (pages, told, coding)
    }

    fn rows(pages: &Pages, told: &async_channel::Receiver<Got>, ask: Ask) -> Vec<Row> {
        pages.ask(ask);
        loop {
            if let Got::Below(r) | Got::Above(r) | Got::Fresh(r, _) = told.recv_blocking().unwrap() {
                return r;
            }
        }
    }

    fn texts(rows: &[Row]) -> Vec<(Option<u64>, &str)> {
        rows.iter().map(|r| (r.number, r.text.as_str())).collect()
    }

    #[test]
    fn rows_from_anywhere() {
        let text: String = (1..=5000).map(|i| format!("line {i} é\r\n")).collect();
        for coding in [Coding::default(), Coding { letters: CODINGS[1].1, mark: true }, Coding { letters: CODINGS[2].1, mark: false }] {
            let (pages, told, found) = open(&encode(&text, coding).unwrap());
            assert_eq!(found, coding);
            let line = rows(&pages, &told, Ask::Line { number: 4000, count: 2 });
            assert_eq!(texts(&line), [(Some(4000), "line 4000 é"), (Some(4001), "line 4001 é")]);
            let inside = rows(&pages, &told, Ask::At { place: line[0].at + 6, count: 1 });
            assert_eq!(inside[0].at, line[0].at);
            let above = rows(&pages, &told, Ask::Above { to: line[0].at, count: 2 });
            assert_eq!(texts(&above), [(Some(3998), "line 3998 é"), (Some(3999), "line 3999 é")]);
            assert_eq!(above[1].end, line[0].at);
            assert_eq!(texts(&rows(&pages, &told, Ask::Line { number: 9999, count: 5 })), [(Some(5001), "")]);
            let top = rows(&pages, &told, Ask::At { place: 3, count: 1 });
            assert_eq!(texts(&top), [(Some(1), "line 1 é")]);
            assert_eq!(rows(&pages, &told, Ask::Above { to: top[0].end, count: 5 }).len(), 1);
            assert!(rows(&pages, &told, Ask::Above { to: 0, count: 5 }).is_empty());
            // Places in the file and in the row are the same thing.
            let r = &line[0];
            let at = r.text.find('é').unwrap();
            assert_eq!(r.byte(pages.kind, r.place(pages.kind, at)), at);
            assert_eq!(r.place(pages.kind, r.text.len()), r.at + r.raw.len() as u64);
        }
        let (pages, told, _) = open(b"");
        assert_eq!(texts(&rows(&pages, &told, Ask::At { place: 0, count: 9 })), [(Some(1), "")]);
    }

    #[test]
    fn one_line_of_a_megabyte() {
        let (pages, told, _) = open("é".repeat(500_000).as_bytes());
        let some = rows(&pages, &told, Ask::Below { from: 0, count: 3 });
        assert!(some.iter().all(|r| r.text.chars().all(|c| c == 'é')) && some[0].first && !some[1].first);
        assert_eq!(some[1].at, some[0].end);
        let middle = rows(&pages, &told, Ask::At { place: 600_001, count: 1 });
        assert!(middle[0].text.starts_with('é'));
        let above = rows(&pages, &told, Ask::Above { to: middle[0].at, count: 2 });
        assert_eq!(above.last().unwrap().end, middle[0].at);
        assert!(above.iter().all(|r| !r.text.contains('\u{fffd}')));
    }

    #[test]
    fn finds_over_the_edges_of_pieces() {
        let mut text = vec![b'x'; 9 << 20];
        let edge = 4 * PIECE - 2;
        text[edge..edge + 4].copy_from_slice(b"Word");
        text[100..104].copy_from_slice(b"word");
        let (pages, told, _) = open(&text);
        let found = |how: How| {
            pages.find(1, &how).unwrap();
            let mut all = vec![];
            loop {
                if let Got::Found(_, some, over) = told.recv_blocking().unwrap() {
                    all.extend(some);
                    if over {
                        return all;
                    }
                }
            }
        };
        assert_eq!(found(How { words: "word".into(), ..Default::default() }), [(100, 4), (edge as u64, 4)]);
        assert_eq!(found(How { words: "word".into(), case: true, ..Default::default() }), [(100, 4)]);
        assert!(found(How { words: "word".into(), whole: true, ..Default::default() }).is_empty());
        assert!(pages.find(1, &How { words: "(".into(), regex: true, ..Default::default() }).is_err());
        let latin = Kind::Text(Coding { letters: CODINGS[3].1, mark: false });
        assert!(pattern(&How { words: "É".into(), ..Default::default() }, latin).unwrap().is_match(b"\xe9"));
        assert!(pattern(&How { words: "de AD".into(), ..Default::default() }, Kind::Bytes(16)).unwrap().is_match(b"\xde\xad"));
    }

    #[test]
    fn many_lines_need_little_memory() {
        let (pages, told, _) = open(&b"\n".repeat(MARKS * 256 + 5));
        assert!(pages.marks.lock().unwrap().places.len() <= MARKS);
        let r = rows(&pages, &told, Ask::Line { number: 8_000_001, count: 1 });
        assert_eq!((r[0].at, r[0].number), (8_000_000, Some(8_000_001)));
    }

    #[test]
    fn a_log_by_time_and_by_filter() {
        let path = std::env::temp_dir().join(format!("obsidra-log-{}", std::process::id()));
        let text: String = (0..60_000).map(|i| format!("2023-11-{:02} {:02}:{:02}:00 {} line {i}\n{}", 14 + i / 1440, i / 60 % 24, i % 60, if i % 10_000 == 7 { "ERROR" } else { "INFO" }, if i % 9 == 0 { "  more\n" } else { "" })).take(20_000).collect();
        std::fs::write(&path, &text).unwrap();
        let (pages, told) = Pages::open(File::open(&path).unwrap(), Kind::Text(Coding::default()), "a.log".into(), Hide::Nothing, Some(1_700_000_000)).unwrap();
        std::fs::remove_file(&path).unwrap();
        let sifted = || while !matches!(told.recv_blocking().unwrap(), Got::Sifted(true)) {};
        sifted();
        assert_eq!(pages.sift().unwrap().counts, [0, 20_000 - 2 + 2223, 0, 2]);
        let time = |text: &str| log::time(text.as_bytes()).unwrap().0;
        let row = |ask| rows(&pages, &told, ask).remove(0);
        let day = row(Ask::Time { time: time("2023-11-20 05:30"), near: 0, count: 1 });
        assert!(day.text.starts_with("2023-11-20 05:30:00") && day.level == Some(log::Level::Info), "{}", day.text);
        assert!(row(Ask::Time { time: time("06:00"), near: day.at, count: 1 }).text.starts_with("2023-11-20 06:00:00"));
        assert!(row(Ask::Time { time: time("2001-01-01"), near: 0, count: 1 }).text.ends_with("line 0"));
        assert_eq!(rows(&pages, &told, Ask::Time { time: time("2030-01-01"), near: 0, count: 3 }).len(), 1);
        pages.filter(Wanted::new("error", None).unwrap());
        sifted();
        let all = rows(&pages, &told, Ask::Below { from: 0, count: 9 });
        assert_eq!(all.len(), 2);
        assert!(all[1].text.ends_with("ERROR line 10007") && all[0].end == all[1].at && all[1].end == pages.len());
        assert_eq!(rows(&pages, &told, Ask::Above { to: all[1].at, count: 5 })[0].number, all[0].number);
        assert_eq!(rows(&pages, &told, Ask::At { place: pages.len(), count: 5 })[0].at, all[1].at);
        pages.filter(Wanted::new("nothing has this", None).unwrap());
        sifted();
        assert!(rows(&pages, &told, Ask::At { place: 0, count: 5 }).is_empty());
    }
}
