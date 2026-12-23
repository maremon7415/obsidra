//! What there is to know about files that nobody reads as they are: programs and libraries, certificates and keys,
//! compiled modules, tables of data, and subtitles as a table. They may come from anywhere: sizes and counts in them
//! are claims to be checked, and nothing in them is ever run.

mod cert;
mod der;
mod elf;
mod modules;
mod parquet;

use crate::doc::{Read, Trouble};
use crate::{subtitles, t, text, tn};
use std::path::Path;

/// More of a file is not read; what is told about it stands near its beginning, or its end is looked up.
const LARGEST_SMALL: u64 = 16 << 20;
/// Rows of a table. Programs with more symbols have been seen, readers of so many have not.
const MOST: usize = 400_000;

#[derive(Debug, Default)]
pub struct About {
    pub title: String,
    pub line: String,
    pub cards: Vec<Card>,
    pub tables: Vec<Table>,
    /// Its name need not tell.
    pub program: bool,
    /// It is text as well, which can be shown and changed.
    pub text: bool,
}

#[derive(Debug, Default)]
pub struct Card {
    pub title: String,
    /// Something to know before anything else.
    pub note: Option<(Tone, String)>,
    pub facts: Vec<(&'static str, Value)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Warning,
    Bad,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    /// Letters of one width: checksums, addresses.
    Code(String),
    /// Seconds since 1970.
    Time(i64),
    Size(u64),
    Number(u64),
    /// In base 16.
    Address(u64),
    /// Milliseconds since the start.
    Moment(i64),
}

#[derive(Debug, Default)]
pub struct Table {
    pub name: String,
    pub heads: Vec<&'static str>,
    /// Which column is wide.
    pub wide: usize,
    pub rows: Vec<Vec<Value>>,
    pub more: bool,
}

impl Card {
    fn new(title: impl Into<String>) -> Self {
        Card { title: title.into(), ..Card::default() }
    }

    /// Leaves out what is empty.
    fn add(&mut self, name: &'static str, value: Value) {
        if !matches!(&value, Value::Text(t) | Value::Code(t) if t.is_empty()) {
            self.facts.push((name, value));
        }
    }

    fn text(&mut self, name: &'static str, value: impl Into<String>) {
        self.add(name, Value::Text(value.into()));
    }
}

impl Table {
    fn new(name: impl Into<String>, heads: &[&'static str], wide: usize) -> Self {
        Table { name: name.into(), heads: heads.to_vec(), wide, ..Table::default() }
    }

    /// False when it is full.
    fn add(&mut self, row: Vec<Value>) -> bool {
        self.more = self.rows.len() >= MOST;
        if !self.more {
            self.rows.push(row);
        }
        !self.more
    }
}

/// Blocks. The first bytes say what it is; names lie.
pub fn read(path: &Path) -> Read<About> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let ending = name.rsplit_once('.').map_or("", |(_, e)| e);
    let file = std::fs::File::open(path).map_err(|_| Trouble::Missing)?;
    let meta = file.metadata().map_err(|_| Trouble::Missing)?;
    if !meta.is_file() {
        return Err(Trouble::Missing);
    }
    if meta.len() == 0 {
        return Err(Trouble::Empty);
    }
    let source = Source { file, len: meta.len() };
    let head = source.at(0, 16);
    if head.starts_with(b"\x7fELF") {
        return elf::read(&source, path);
    }
    if head.starts_with(b"\0asm") {
        return modules::wasm(&source);
    }
    if head.starts_with(b"PAR1") {
        return parquet::read(&source);
    }
    if ending == "pyc" {
        return modules::pyc(&source);
    }
    let bytes = source.at(0, meta.len().min(LARGEST_SMALL));
    if matches!(ending, "srt" | "vtt" | "ass" | "ssa") {
        return lines(&bytes, ending);
    }
    cert::read(&bytes)
}

/// Reads parts of a file, never more than there is.
struct Source {
    file: std::fs::File,
    len: u64,
}

impl Source {
    /// What is there of these bytes.
    fn at(&self, from: u64, len: u64) -> Vec<u8> {
        use std::os::unix::fs::FileExt;
        let len = len.min(self.len.saturating_sub(from));
        let mut out = vec![0; len as usize];
        let mut got = 0;
        while got < out.len() {
            match self.file.read_at(&mut out[got..], from + got as u64) {
                Ok(n) if n > 0 => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                _ => break,
            }
        }
        out.truncate(got);
        out
    }
}

fn lines(bytes: &[u8], ending: &str) -> Read<About> {
    let words = text::decode(bytes, text::detect(bytes, true).unwrap_or_default()).0;
    let lines = if ending == "ass" || ending == "ssa" { subtitles::read_ass(&words) } else { subtitles::read(&words) };
    let (Some(first), Some(last)) = (lines.first(), lines.iter().map(|l| l.to).max()) else { return Err(Trouble::Damaged) };
    let mut table = Table::new(t!("Subtitles"), &[t!("From"), t!("To"), t!("Seconds"), t!("Text")], 3);
    for l in &lines {
        let long = Value::Text(format!("{:.1}", (l.to - l.from) as f64 / 1000.0));
        if !table.add(vec![Value::Moment(l.from), Value::Moment(l.to), long, Value::Text(l.text.clone())]) {
            break;
        }
    }
    let line = format!("{} · {} – {}", tn!("{n} line", "{n} lines", n = lines.len()), moment(first.from), moment(last));
    Ok(About { line, tables: vec![table], text: true, ..About::default() })
}

/// "1:02:03.450"
pub fn moment(ms: i64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}:{:02}.{:03}", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

/// "ab:cd:ef"
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests;
