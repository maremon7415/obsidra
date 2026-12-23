//! Tables kept as text: comma, semicolon, tab or bar between the cells. The text itself stays in memory and
//! is only cut where it is looked at, so what nobody changed is saved exactly as it was.

use crate::t;
use super::{Read, Trouble};
use crate::text::{self, Coding, Refused, Stamp};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// More than this is shown without its end and can't be changed.
const MOST: u64 = 256 << 20;

#[derive(Debug)]
pub struct Separated {
    path: PathBuf,
    text: String,
    /// Where each row begins, and at last the end of the text.
    starts: Vec<u32>,
    pub mark: u8,
    pub coding: Coding,
    stamp: Stamp,
    /// Changed rows as they will be written, without the end of their line. Rows past the last are new.
    changed: BTreeMap<usize, String>,
    pub wide: usize,
    /// All of the file is here, and every letter of it is known.
    pub whole: bool,
    /// The user may write to it.
    pub writable: bool,
}

/// The separator that splits the first lines most evenly.
pub fn separator(text: &str) -> u8 {
    let head = &text[..(0..=text.len().min(64 << 10)).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0)];
    let score = |mark: u8| {
        let mut widths = vec![];
        let mut at = 0;
        while at < head.len() && widths.len() < 30 {
            let (end, next) = row_end(head.as_bytes(), at, mark);
            if end > at {
                widths.push(fields(&head[at..end], mark).len());
            }
            at = next;
        }
        // The last line may be cut in half.
        if head.len() < text.len() && widths.len() > 1 {
            widths.pop();
        }
        let first = widths.first().copied().unwrap_or(0);
        if first > 1 { widths.iter().filter(|w| **w == first).count() * 100 / widths.len() * 10 + first.min(9) } else { 0 }
    };
    b"|\t;,".iter().copied().max_by_key(|m| score(*m)).expect("four of them")
}

/// Where the row that starts at `at` ends, and where the next one starts. Lines inside quotes belong to their cell.
fn row_end(text: &[u8], at: usize, mark: u8) -> (usize, usize) {
    let mut i = at;
    let mut fresh = true;
    while i < text.len() {
        match text[i] {
            b'"' if fresh => {
                i += 1;
                loop {
                    match memchr::memchr(b'"', &text[i..]) {
                        Some(n) if text.get(i + n + 1) == Some(&b'"') => i += n + 2,
                        Some(n) => break i += n + 1,
                        // A quote that never closes is a letter like others.
                        None => {
                            let end = memchr::memchr(b'\n', &text[at..]).map_or(text.len(), |n| at + n);
                            return (end - usize::from(end > at && text[end - 1] == b'\r' && end < text.len()), (end + 1).min(text.len()));
                        }
                    }
                }
                fresh = false;
            }
            b'\n' => return (i, i + 1),
            b'\r' if text.get(i + 1) == Some(&b'\n') => return (i, i + 2),
            b'\r' => return (i, i + 1),
            b => {
                fresh = b == mark;
                i += 1;
                if !fresh {
                    // Straight on to the next letter that means something.
                    i += text[i..].iter().position(|b| *b == mark || *b == b'\n' || *b == b'\r').unwrap_or(text.len() - i);
                }
            }
        }
    }
    (text.len(), text.len())
}

/// The stretches of a row between its separators, quotes included.
fn fields(row: &str, mark: u8) -> Vec<Range<usize>> {
    let bytes = row.as_bytes();
    let mut out = vec![];
    let (mut start, mut i) = (0, 0);
    loop {
        if i == start && bytes.get(i) == Some(&b'"') {
            let mut j = i + 1;
            while let Some(n) = memchr::memchr(b'"', &bytes[j.min(bytes.len())..]) {
                j += n + 1;
                if bytes.get(j) != Some(&b'"') {
                    i = j;
                    break;
                }
                j += 1;
            }
        }
        match memchr::memchr(mark, &bytes[i..]) {
            Some(n) => {
                out.push(start..i + n);
                start = i + n + 1;
                i = start;
            }
            None => {
                out.push(start..bytes.len());
                return out;
            }
        }
    }
}

/// What a stretch says without its quotes.
fn plain(field: &str) -> Cow<'_, str> {
    match field.strip_prefix('"') {
        Some(rest) if rest.contains('"') => {
            let (inside, after) = rest.rsplit_once('"').expect("has one");
            if inside.contains('"') || !after.is_empty() { (inside.replace("\"\"", "\"") + after).into() } else { inside.into() }
        }
        _ => field.into(),
    }
}

/// All cells of a short text, like the one on the clipboard.
pub fn cells(text: &str, mark: u8) -> Vec<Vec<String>> {
    let mut out = vec![];
    let mut at = 0;
    while at < text.len() {
        let (end, next) = row_end(text.as_bytes(), at, mark);
        let row = &text[at..end];
        out.push(fields(row, mark).into_iter().map(|f| plain(&row[f]).into_owned()).collect());
        at = next;
    }
    out
}

impl Separated {
    pub fn open(path: &Path) -> Read<Self> {
        let about = std::fs::metadata(path).map_err(|_| Trouble::Missing)?;
        let cut = about.len() > MOST;
        let (bytes, stamp) = if cut {
            use std::io::Read as _;
            let mut bytes = vec![];
            std::fs::File::open(path).and_then(|f| f.take(MOST).read_to_end(&mut bytes)).map_err(|_| Trouble::Missing)?;
            // The last row may be only half there.
            let end = memchr::memrchr(b'\n', &bytes).map_or(bytes.len(), |i| i + 1);
            bytes.truncate(end);
            (bytes, Stamp::of(path).ok_or(Trouble::Missing)?)
        } else {
            text::read(path, MOST).map_err(|_| Trouble::Missing)?
        };
        if bytes.is_empty() {
            return Err(Trouble::Empty);
        }
        let coding = text::detect(&bytes, true).ok_or(Trouble::Damaged)?;
        let (text, good) = text::decode(&bytes, coding);
        drop(bytes);
        let mark = match super::ending(path).as_str() { "tsv" | "tab" => b'\t', _ => separator(&text) };
        let mut out = Separated { path: path.into(), text, starts: vec![], mark, coding, stamp, changed: BTreeMap::new(), wide: 1, whole: good && !cut, writable: text::may_write(path) };
        out.cut();
        Ok(out)
    }

    /// Splits the text another way.
    pub fn set_mark(&mut self, mark: u8) {
        self.mark = mark;
        self.cut();
    }

    fn cut(&mut self) {
        self.starts.clear();
        self.wide = 1;
        let mut at = 0;
        while at < self.text.len() {
            self.starts.push(at as u32);
            let (end, next) = row_end(self.text.as_bytes(), at, self.mark);
            // Not every row: a million are cut only to be thrown away.
            if self.starts.len() < 2000 || self.starts.len().is_multiple_of(64) {
                self.wide = self.wide.max(fields(&self.text[at..end], self.mark).len());
            }
            at = next;
        }
        self.starts.push(self.text.len() as u32);
    }

    /// Rows in the file itself.
    fn old(&self) -> usize {
        self.starts.len() - 1
    }

    pub fn tall(&self) -> usize {
        self.old().max(self.changed.last_key_value().map_or(0, |r| r.0 + 1))
    }

    /// A row as it is written, and the end of its line.
    fn raw(&self, row: usize) -> (&str, &str) {
        let (from, to) = if row < self.old() { (self.starts[row] as usize, self.starts[row + 1] as usize) } else { (0, 0) };
        let whole = &self.text[from..to];
        let bare = whole.strip_suffix("\r\n").or_else(|| whole.strip_suffix(['\n', '\r'])).unwrap_or(whole);
        (self.changed.get(&row).map_or(bare, String::as_str), &whole[bare.len()..])
    }

    pub fn row(&self, row: usize) -> Vec<String> {
        let raw = self.raw(row).0;
        fields(raw, self.mark).into_iter().map(|f| plain(&raw[f]).into_owned()).collect()
    }

    /// The first cells of a row; long rows are not cut to their end for one look.
    pub fn cell(&self, row: usize, column: usize) -> String {
        let raw = self.raw(row).0;
        fields(raw, self.mark).into_iter().nth(column).map(|f| plain(&raw[f]).into_owned()).unwrap_or_default()
    }

    pub fn is_changed(&self) -> bool {
        !self.changed.is_empty()
    }

    /// Writes into a cell; rows and columns up to it are made. Says what was there.
    pub fn set(&mut self, row: usize, column: usize, words: &str) -> String {
        let old = self.cell(row, column);
        if old == words {
            return old;
        }
        let raw = self.raw(row).0;
        let parts = fields(raw, self.mark);
        let mark = self.mark as char;
        let mut out = String::with_capacity(raw.len() + words.len() + 4);
        for i in 0..parts.len().max(column + 1) {
            if i > 0 {
                out.push(mark);
            }
            let was = parts.get(i).map_or("", |f| &raw[f.clone()]);
            if i != column {
                out.push_str(was);
            } else if was.starts_with('"') || words.contains([mark, '"', '\n', '\r']) || words.starts_with(' ') || words.ends_with(' ') {
                out.push('"');
                out.push_str(&words.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(words);
            }
        }
        self.wide = self.wide.max(column + 1);
        // Back to how it was: not a change any more.
        let same = row < self.old() && {
            let (from, to) = (self.starts[row] as usize, self.starts[row + 1] as usize);
            let was = self.text[from..to].trim_end_matches(['\n', '\r']);
            let values = |row: &str| fields(row, self.mark).into_iter().map(|f| plain(&row[f]).into_owned()).collect::<Vec<_>>();
            values(was) == values(&out)
        };
        if same || row >= self.old() && out.chars().all(|c| c == mark) {
            self.changed.remove(&row);
        } else {
            self.changed.insert(row, out);
        }
        old
    }

    fn written(&self) -> String {
        let usual = match memchr::memchr(b'\n', self.text.as_bytes()) { Some(i) if i > 0 && self.text.as_bytes()[i - 1] == b'\r' => "\r\n", None if self.text.contains('\r') => "\r", _ => "\n" };
        let mut out = String::with_capacity(self.text.len() + self.changed.values().map(String::len).sum::<usize>());
        // Untouched stretches go over as they are.
        let mut at = 0;
        for (row, new) in self.changed.range(..self.old()) {
            let from = self.starts[*row] as usize;
            out.push_str(&self.text[at..from]);
            out.push_str(new);
            at = self.starts[row + 1] as usize;
            out.push_str(self.raw(*row).1);
        }
        out.push_str(&self.text[at..]);
        for row in self.old()..self.tall() {
            if !out.is_empty() && !out.ends_with(['\n', '\r']) {
                out.push_str(usual);
            }
            out.push_str(self.changed.get(&row).map_or("", String::as_str));
            out.push_str(usual);
        }
        out
    }

    /// Saves over the file and goes on from there. `anyway` also when another program changed it meanwhile.
    pub fn save(&mut self, anyway: bool, spare: &dyn Fn(&[u8]) -> io::Result<()>) -> Result<(), Refused> {
        let bytes = self.bytes()?;
        let stamp = text::save(&self.path, &bytes, (!anyway).then_some(self.stamp), &|| spare(&bytes))?;
        self.settle(stamp);
        Ok(())
    }

    /// Everything as it would be saved.
    pub fn bytes(&self) -> io::Result<Vec<u8>> {
        if !self.whole {
            return Err(io::Error::other(t!("Only a part of this file is open, so it can’t be saved.")));
        }
        text::encode(&self.written(), self.coding).map_err(|c| io::Error::other(t!("This file is written in {name}, which has no letter “{letter}”.", name = self.coding.name(), letter = c)))
    }

    fn settle(&mut self, stamp: Stamp) {
        self.text = self.written();
        self.changed.clear();
        self.stamp = stamp;
        self.cut();
    }

    /// Whether the file is still the one that was read.
    pub fn is_current(&self) -> bool {
        Stamp::of(&self.path) == Some(self.stamp)
    }

    pub fn set_path(&mut self, path: &Path) {
        self.path = path.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(name: &str, bytes: &[u8], test: impl Fn(&Path)) {
        let dir = std::env::temp_dir().join(format!("obsidra-separated-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        std::fs::write(&file, bytes).unwrap();
        test(&file);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rows_and_separators() {
        with("a.csv", b"name;age;said\r\nAnn;30;\"hi; \"\"you\"\"\r\nthere\"\r\n;;\r\nBob;4", |f| {
            let t = Separated::open(f).unwrap();
            assert_eq!((t.mark, t.tall(), t.wide), (b';', 4, 3));
            assert_eq!(t.row(1), ["Ann", "30", "hi; \"you\"\r\nthere"]);
            assert_eq!((t.row(2), t.row(3), t.cell(3, 7)), (vec![String::new(); 3], vec!["Bob".into(), "4".into()], String::new()));
        });
        assert_eq!((separator("a\tb\nc\td"), separator("1,5;2\n3,5;4\n7;8"), separator("one word"), separator("")), (b'\t', b';', b',', b','));
        // Quotes that never close don't swallow the file.
        with("b.csv", b"a,\"b\nc,d\n", |f| assert_eq!(Separated::open(f).unwrap().tall(), 2));
    }

    #[test]
    fn saving_changes_only_what_was_changed() {
        with("c.csv", b"\xef\xbb\xbfa , \"b\"\r\n\"x\",y\r\nlast,1", |f| {
            let mut t = Separated::open(f).unwrap();
            assert_eq!(t.set(1, 0, "say \"x\""), "x");
            t.set(4, 1, "new, too");
            t.set(0, 0, "z");
            t.set(0, 0, "a ");
            t.save(false, &|_| Ok(())).unwrap();
            assert_eq!(std::fs::read(f).unwrap(), b"\xef\xbb\xbfa , \"b\"\r\n\"say \"\"x\"\"\",y\r\nlast,1\r\n\r\n,\"new, too\"\r\n");
            assert!(!t.is_changed() && t.row(4)[1] == "new, too");
            std::fs::write(f, "changed elsewhere").unwrap();
            t.set(0, 0, "q");
            assert!(matches!(t.save(false, &|_| Ok(())), Err(Refused::Changed)));
        });
        with("d.csv", b"caf\xe9,1\n", |f| {
            let mut t = Separated::open(f).unwrap();
            t.set(0, 1, "\u{20ac}");
            t.save(false, &|_| Ok(())).unwrap();
            assert_eq!(std::fs::read(f).unwrap(), b"caf\xe9,\x80\n");
            t.set(0, 1, "\u{4e2d}");
            assert!(t.save(false, &|_| Ok(())).is_err());
        });
    }
}
