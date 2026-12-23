//! Letters: one in a file, or many one after the other in a mailbox.

use super::{base64, days, escape, number, unquote, words};
use crate::doc::html::{self, Files, Writer};
use crate::doc::{Doc, Read, Trouble};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

const MOST: u64 = 160 << 20;
const MOST_PARTS: usize = 2000;
const MOST_LETTERS: usize = 200_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Person {
    pub name: String,
    pub address: String,
}

impl Person {
    pub fn shown(&self) -> &str {
        if self.name.is_empty() { &self.address } else { &self.name }
    }
}

#[derive(Clone, Debug)]
pub struct Part {
    pub name: String,
    pub bytes: Arc<[u8]>,
}

#[derive(Debug)]
enum Text {
    Plain { text: String, flowed: bool, delsp: bool },
    Html(String),
}

#[derive(Debug, Default)]
pub struct Letter {
    pub subject: String,
    pub from: Vec<Person>,
    pub to: Vec<Person>,
    pub copy: Vec<Person>,
    /// Seconds since 1970.
    pub date: Option<i64>,
    pub parts: Vec<Part>,
    /// Only the one it is meant for can read it.
    pub sealed: bool,
    texts: Vec<Text>,
    /// By the name that the text calls them.
    inside: HashMap<String, Arc<[u8]>>,
}

/// One letter of a mailbox: where it is, and what its head says.
#[derive(Clone, Debug)]
pub struct Entry {
    pub at: (u64, u64),
    pub subject: String,
    pub from: String,
    pub date: Option<i64>,
}

struct Heads(Vec<(String, Vec<u8>)>);

impl Heads {
    /// The lines up to the first empty one, and what comes after it.
    fn split(bytes: &[u8]) -> (Heads, &[u8]) {
        let mut all: Vec<(String, Vec<u8>)> = vec![];
        let mut at = 0;
        while at < bytes.len() {
            let end = memchr::memchr(b'\n', &bytes[at..]).map_or(bytes.len(), |i| at + i + 1);
            let line = bytes[at..end].trim_ascii_end();
            if line.is_empty() {
                return (Heads(all), &bytes[end..]);
            }
            if line[0].is_ascii_whitespace() {
                if let Some((_, value)) = all.last_mut().filter(|l| l.1.len() < 1 << 20) {
                    value.push(b' ');
                    value.extend(line.trim_ascii());
                }
            } else if let Some(colon) = memchr::memchr(b':', line).filter(|c| !line[..*c].contains(&b' ')) {
                if all.len() < 2000 {
                    all.push((String::from_utf8_lossy(&line[..colon]).to_lowercase(), line[colon + 1..].trim_ascii().into()));
                }
            } else if !line.starts_with(b"From ") && !line.starts_with(b">From ") {
                // No head after all: the text begins here.
                return (Heads(all), &bytes[at..]);
            }
            at = end;
        }
        (Heads(all), &[])
    }

    fn raw(&self, name: &str) -> Option<String> {
        self.0.iter().find(|h| h.0 == name).map(|h| words(&h.1, None))
    }

    fn text(&self, name: &str) -> String {
        self.raw(name).map(|v| coded(&v)).unwrap_or_default()
    }

    fn people(&self, name: &str) -> Vec<Person> {
        self.0.iter().filter(|h| h.0 == name).flat_map(|h| people(&words(&h.1, None))).take(2000).collect()
    }
}

/// "=?utf-8?q?=E2=9C=93?=" in the head of a letter.
pub fn coded(text: &str) -> String {
    fn word(text: &str) -> Option<(&str, Vec<u8>, usize)> {
        let inner = text.strip_prefix("=?")?;
        let (charset, rest) = inner.split_once('?')?;
        let (how, rest) = rest.split_once('?')?;
        let (body, _) = rest.split_once("?=")?;
        let bytes = match how { "b" | "B" => base64(body.as_bytes()), "q" | "Q" => unquote(body.as_bytes(), true), _ => return None };
        // "utf-8*en" says the language too.
        Some((charset.split('*').next()?, bytes, 2 + charset.len() + 1 + how.len() + 1 + body.len() + 2))
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(next) = text[at..].find("=?") {
        let start = at + next;
        out.push_str(&text[at..start]);
        let Some((charset, mut bytes, len)) = word(&text[start..]) else {
            out.push_str("=?");
            at = start + 2;
            continue;
        };
        at = start + len;
        // Words that follow each other are one: a letter may be cut in two between them.
        while let Some((more, coming, len)) = word(text[at..].trim_start()) {
            if !more.eq_ignore_ascii_case(charset) {
                break;
            }
            at += text[at..].len() - text[at..].trim_start().len() + len;
            bytes.extend(coming);
        }
        out.push_str(&words(&bytes, Some(charset)));
        if word(text[at..].trim_start()).is_some() {
            at += text[at..].len() - text[at..].trim_start().len();
        }
    }
    out.push_str(&text[at..]);
    out.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_owned()
}

/// "Anna Lee <anna@example.org>, ben@example.org (Ben)".
fn people(text: &str) -> Vec<Person> {
    let mut out = vec![];
    let (mut name, mut address, mut note) = (String::new(), None::<String>, String::new());
    let (mut quoted, mut depth, mut inside) = (false, 0u32, false);
    let mut chars = text.chars();
    let mut end = |name: &mut String, address: &mut Option<String>, note: &mut String| {
        let (said, noted) = (coded(name), coded(note));
        let address = address.take().map(|a| a.trim().to_owned());
        let one = match address {
            Some(address) => Person { name: said.trim_matches(['"', '\'']).to_owned(), address },
            None if said.contains('@') => Person { name: noted, address: said },
            None => Person { name: said, address: String::new() },
        };
        if !one.shown().is_empty() {
            out.push(if one.name == one.address { Person { name: String::new(), ..one } } else { one });
        }
        name.clear();
        note.clear();
    };
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted => name.extend(chars.next()),
            '"' if depth == 0 && !inside => quoted = !quoted,
            _ if quoted => name.push(c),
            '(' if !inside => {
                depth += 1;
                if depth > 1 { note.push(c) }
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth > 0 { note.push(c) }
            }
            _ if depth > 0 => note.push(c),
            '<' => {
                inside = true;
                address = Some(String::new());
            }
            '>' => inside = false,
            _ if inside => if let Some(a) = &mut address { a.push(c) },
            ',' | ';' => end(&mut name, &mut address, &mut note),
            // "Friends: anna@…, ben@…;" is a group with a name.
            ':' => name.clear(),
            _ => name.push(c),
        }
    }
    end(&mut name, &mut address, &mut note);
    out
}

/// "Tue, 15 Dec 2026 10:20:00 +0100" as seconds since 1970.
pub fn date(text: &str) -> Option<i64> {
    let text = text.split('(').next()?.replace(',', " ");
    let mut parts = text.split_whitespace().skip_while(|p| !p.as_bytes()[0].is_ascii_digit());
    let day = number(parts.next()?)?;
    let month = parts.next()?.get(..3)?.to_lowercase();
    let month = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|m| *m == month)? as i64 + 1;
    let year = match number(parts.next()?)? { y @ 0..50 => y + 2000, y @ 50..1000 => y + 1900, y => y };
    let mut clock = parts.next().unwrap_or("0:0").split(':').map(|n| number(n).unwrap_or(0));
    let (h, m, s) = (clock.next()?, clock.next().unwrap_or(0), clock.next().unwrap_or(0));
    if !(1..=31).contains(&day) || year > 9999 || h > 24 || m > 59 || s > 60 {
        return None;
    }
    let zone = match parts.next().unwrap_or("+0000") {
        z if z.len() == 5 && z.is_ascii() && z.starts_with(['+', '-']) => {
            let n: i64 = z[1..].parse().ok()?;
            (n / 100 * 60 + n % 100) * if z.starts_with('-') { -1 } else { 1 }
        }
        "EST" | "CDT" => -300,
        "EDT" => -240,
        "CST" | "MDT" => -360,
        "MST" | "PDT" => -420,
        "PST" => -480,
        _ => 0,
    };
    Some(days(year, month, day) * 86400 + h * 3600 + m * 60 + s - zone * 60)
}

/// "text/plain; charset=utf-8; name*0*=utf-8''a%20" as the value and its parameters.
fn values(text: &str) -> (String, HashMap<String, String>) {
    let mut parts = vec![String::new()];
    let (mut quoted, mut chars) = (false, text.chars());
    while let Some(c) = chars.next() {
        let last = parts.last_mut().expect("begins with one");
        match c {
            '\\' if quoted => last.extend(chars.next()),
            '"' => quoted = !quoted,
            ';' if !quoted => parts.push(String::new()),
            _ => last.push(c),
        }
    }
    let mut parts = parts.into_iter();
    let value = parts.next().unwrap_or_default().split_whitespace().next().unwrap_or_default().to_lowercase();
    let mut plain = HashMap::new();
    let mut pieces: Vec<(String, u32, bool, String)> = vec![];
    for (name, value) in parts.take(200).filter_map(|p| p.split_once('=').map(|(n, v)| (n.trim().to_lowercase(), v.trim().to_owned()))) {
        let coded = name.ends_with('*');
        match name.trim_end_matches('*').split_once('*') {
            Some((name, n)) => pieces.push((name.into(), n.parse().unwrap_or(0), coded, value)),
            None if coded => pieces.push((name.trim_end_matches('*').into(), 0, true, value)),
            None => _ = plain.entry(name).or_insert(value),
        }
    }
    pieces.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    for all in pieces.chunk_by(|a, b| a.0 == b.0) {
        let (mut charset, mut bytes) = (None, vec![]);
        for (i, (_, _, coded, value)) in all.iter().enumerate() {
            let mut value = value.as_str();
            if i == 0 && *coded && let Some((c, rest)) = value.split_once('\'') {
                charset = Some(c.to_owned()).filter(|c| !c.is_empty());
                value = rest.split_once('\'').map_or(rest, |r| r.1);
            }
            bytes.extend(if *coded { crate::wire::decode(value.as_bytes()) } else { value.as_bytes().to_vec() });
        }
        plain.insert(all[0].0.clone(), words(&bytes, charset.as_deref()));
    }
    (value, plain)
}

/// An ending for a part that has no name.
fn ending(mime: &str) -> &str {
    match mime {
        "image/jpeg" => "jpg",
        "image/svg+xml" => "svg",
        "text/calendar" => "ics",
        "text/plain" => "txt",
        "text/vcard" | "text/x-vcard" => "vcf",
        "message/rfc822" => "eml",
        "application/pgp-signature" => "asc",
        "application/pkcs7-signature" | "application/x-pkcs7-signature" => "p7s",
        _ => match mime.split_once('/') {
            Some(("image" | "audio" | "video" | "text", kind)) if kind.len() < 6 && kind.bytes().all(|b| b.is_ascii_alphanumeric()) => kind,
            Some((_, kind @ ("pdf" | "zip" | "json" | "xml"))) => kind,
            _ => "bin",
        },
    }
}

impl Letter {
    /// The letter in a file, or the one in a part of it.
    pub fn read(path: &Path, at: Option<(u64, u64)>) -> Read<Letter> {
        use std::io::Read as _;
        let mut file = std::fs::File::open(path).map_err(|_| Trouble::Missing)?;
        let len = file.metadata().ok().filter(|m| m.is_file()).ok_or(Trouble::Missing)?.len();
        let (from, len) = at.unwrap_or((0, len));
        if len > MOST {
            return Err(Trouble::TooLarge);
        }
        file.seek(SeekFrom::Start(from)).map_err(|_| Trouble::Missing)?;
        let mut bytes = vec![];
        file.take(len).read_to_end(&mut bytes).map_err(|_| Trouble::Missing)?;
        if bytes.trim_ascii().is_empty() {
            return Err(Trouble::Empty);
        }
        Self::parse(&bytes).ok_or(Trouble::Damaged)
    }

    fn parse(bytes: &[u8]) -> Option<Letter> {
        let (heads, body) = Heads::split(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes).trim_ascii_start());
        if heads.0.is_empty() {
            return None;
        }
        let mut letter = Letter {
            subject: heads.text("subject"),
            from: heads.people("from"),
            to: heads.people("to"),
            copy: [heads.people("cc"), heads.people("bcc")].concat(),
            date: heads.raw("date").and_then(|d| date(&d)),
            ..Letter::default()
        };
        if letter.from.is_empty() {
            letter.from = heads.people("sender");
        }
        letter.part(&heads, body, 0, &mut MOST_PARTS.clone(), false);
        // Pictures that the text shows need no place of their own below it.
        let shown: String = letter.texts.iter().filter_map(|t| if let Text::Html(h) = t { Some(h.as_str()) } else { None }).collect();
        letter.parts = std::mem::take(&mut letter.parts).into_iter().filter(|p| {
            let id = letter.inside.iter().find(|i| Arc::ptr_eq(i.1, &p.bytes)).map(|i| i.0);
            !id.is_some_and(|id| shown.contains(&format!("cid:{id}")) || shown.contains(&format!("cid:{}", id.replace('@', "%40"))))
        }).collect();
        Some(letter)
    }

    fn part(&mut self, heads: &Heads, body: &[u8], depth: usize, left: &mut usize, related: bool) {
        if *left == 0 || depth > 24 {
            return;
        }
        *left -= 1;
        let (mime, about) = values(&heads.raw("content-type").unwrap_or_else(|| "text/plain".into()));
        let (place, placed) = values(&heads.raw("content-disposition").unwrap_or_default());
        if let (Some(kind), Some(mark)) = (mime.strip_prefix("multipart/"), about.get("boundary").filter(|b| !b.is_empty())) {
            let parts = pieces(body, mark.as_bytes());
            if kind == "alternative" {
                // The same text in several ways: the best that can be shown, which comes last.
                let from = self.texts.len();
                let mut best: Vec<Text> = vec![];
                for p in parts {
                    let (heads, body) = Heads::split(p);
                    self.part(&heads, body, depth + 1, left, false);
                    let made: Vec<Text> = self.texts.drain(from..).collect();
                    if made.iter().any(|t| match t { Text::Html(h) => !h.trim().is_empty(), Text::Plain { text, .. } => !text.trim().is_empty() }) {
                        best = made;
                    }
                }
                self.texts.extend(best);
            } else {
                for (i, p) in parts.into_iter().enumerate() {
                    let (heads, body) = Heads::split(p);
                    self.part(&heads, body, depth + 1, left, kind == "related" && i > 0);
                }
            }
            return;
        }
        let bytes = match heads.raw("content-transfer-encoding").unwrap_or_default().trim().to_lowercase().as_str() {
            "base64" => base64(body),
            "quoted-printable" => unquote(body, false),
            _ => body.to_vec(),
        };
        let name = placed.get("filename").or(about.get("name")).map(|n| coded(n)).filter(|n| !n.is_empty());
        let text = matches!(mime.as_str(), "text/plain" | "text/html" | "") && place != "attachment" && !related && (name.is_none() || place == "inline" || depth == 0);
        if text {
            let text = words(&bytes, about.get("charset").map(String::as_str)).replace("\r\n", "\n");
            let says = |key: &str, value: &str| about.get(key).is_some_and(|v| v.eq_ignore_ascii_case(value));
            return self.texts.push(if mime == "text/html" { Text::Html(text) } else { Text::Plain { text, flowed: says("format", "flowed"), delsp: says("delsp", "yes") } });
        }
        self.sealed |= mime == "application/pgp-encrypted" || matches!(mime.as_str(), "application/pkcs7-mime" | "application/x-pkcs7-mime") && !about.get("smime-type").is_some_and(|t| t.starts_with("signed"));
        let name = name.unwrap_or_else(|| {
            let of = if mime == "message/rfc822" { Heads::split(&bytes).0.text("subject") } else { String::new() };
            format!("{}.{}", if of.is_empty() { mime.split('/').next().filter(|k| !k.is_empty()).unwrap_or("file") } else { &of }, ending(&mime))
        });
        let bytes: Arc<[u8]> = bytes.into();
        if let Some(id) = heads.raw("content-id") {
            self.inside.insert(id.trim().trim_matches(['<', '>']).to_owned(), bytes.clone());
        }
        self.parts.push(Part { name: safe(&name), bytes });
    }

    /// The text as a document, and how many pictures it wants from the internet. `head` is for paper, where nothing
    /// else says who wrote it.
    pub fn doc(&self, path: &Path, head: Option<&str>) -> (Doc, usize) {
        let mut writer = Writer::new("sans-serif", Files::Parts(self.inside.clone()));
        if let Some(head) = head {
            writer.page(&html::tree(head.as_bytes(), false), "");
        }
        for text in &self.texts {
            match text {
                Text::Html(text) => {
                    let root = html::tree(text.as_bytes(), false);
                    writer.styles(&root, "");
                    writer.page(&root, "");
                }
                Text::Plain { text, flowed, delsp } => {
                    let text = if *flowed { flow(text, *delsp) } else { text.clone() };
                    writer.page(&html::tree(paper(&text).as_bytes(), false), "");
                }
            }
        }
        let missing = writer.missing;
        (writer.doc.finish(path), missing)
    }
}

/// A name for a file that a stranger chose.
fn safe(name: &str) -> String {
    let name: String = name.chars().map(|c| if c == '/' || c == '\\' || c.is_control() || ('\u{202a}'..='\u{202e}').contains(&c) || ('\u{2066}'..='\u{2069}').contains(&c) { '_' } else { c }).collect();
    let name = name.trim().trim_start_matches('.');
    // Names have room for 255 bytes, and the ending is what tells the kind.
    let (stem, end) = name.rsplit_once('.').filter(|(_, e)| e.len() < 16).unwrap_or((name, ""));
    let cut = (0..=stem.len().min(180)).rev().find(|i| stem.is_char_boundary(*i)).unwrap_or(0);
    match (&stem[..cut], end) { ("", "") => "file".into(), (s, "") => s.into(), (s, e) => format!("{s}.{e}") }
}

/// What lies between the lines that start with "--mark".
fn pieces<'a>(body: &'a [u8], mark: &[u8]) -> Vec<&'a [u8]> {
    let line = [b"--", mark].concat();
    let (mut out, mut from) = (vec![], None);
    for at in memchr::memmem::find_iter(body, &line) {
        if at > 0 && body[at - 1] != b'\n' {
            continue;
        }
        let rest = &body[at + line.len()..];
        let last = rest.starts_with(b"--");
        let tail = if last { &rest[2..] } else { rest };
        // Another mark may begin the same way.
        let end = memchr::memchr(b'\n', tail).unwrap_or(tail.len());
        if !tail[..end].trim_ascii().is_empty() {
            continue;
        }
        if let Some(from) = from.take() {
            let piece: &[u8] = &body[from..at.max(from)];
            let piece = piece.strip_suffix(b"\n").unwrap_or(piece);
            out.push(piece.strip_suffix(b"\r").unwrap_or(piece));
        }
        if last || out.len() >= MOST_PARTS {
            return out;
        }
        from = Some((body.len() - tail.len() + end + 1).min(body.len()));
    }
    // The end is missing.
    out.extend(from.map(|f| &body[f..]));
    out
}

/// Lines that end in a space go on in the next (RFC 3676).
fn flow(text: &str, delsp: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut open: Option<usize> = None;
    for line in text.lines() {
        let deep = line.bytes().take_while(|b| *b == b'>').count();
        let rest = &line[deep..];
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        if open != Some(deep) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.extend(std::iter::repeat_n('>', deep));
            if deep > 0 {
                out.push(' ');
            }
        }
        let soft = rest.ends_with(' ') && rest != "-- ";
        out.push_str(if soft && delsp { &rest[..rest.len() - 1] } else { rest });
        open = soft.then_some(deep);
        if !soft {
            open = None;
        }
    }
    out
}

/// Plain text as a page: quotes stand in, addresses are links, and what comes after "-- " is quiet.
fn paper(text: &str) -> String {
    static LINK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)\b(?:https?://[^\s<>"]+|[a-z0-9._%+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+)"#).expect("is well written"));
    let mut out = String::with_capacity(text.len() * 5 / 4);
    let (mut deep, mut open) = (0usize, false);
    let shut = |out: &mut String, open: &mut bool| if std::mem::take(open) { out.push_str("</p>") };
    for line in text.lines() {
        // "> > text" and ">> text" are the same.
        let (mut now, mut rest) = (0, line);
        while let Some(more) = rest.strip_prefix('>') {
            now += 1;
            rest = more.strip_prefix(' ').filter(|m| m.starts_with('>')).unwrap_or(more);
        }
        if now > 0 {
            rest = rest.strip_prefix(' ').unwrap_or(rest);
        }
        // "From " at the start of a line is written as ">From " in mailboxes.
        let now = now.min(12);
        if now != deep {
            shut(&mut out, &mut open);
            (deep..now).for_each(|_| out.push_str("<blockquote>"));
            (now..deep).for_each(|_| out.push_str("</blockquote>"));
            deep = now;
        }
        if rest.trim().is_empty() {
            shut(&mut out, &mut open);
            continue;
        }
        if rest.trim_end() == "--" {
            shut(&mut out, &mut open);
            out.push_str("<div style='color:#7a8583'><hr>");
            continue;
        }
        if open {
            out.push('\n');
        } else {
            out.push_str("<p style='white-space:pre-wrap'>");
            open = true;
        }
        let mut at = 0;
        for m in LINK.find_iter(rest) {
            // The dot at the end belongs to the sentence.
            let found = m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '\'']);
            out.push_str(&escape(&rest[at..m.start()]));
            let to = if found.contains("://") { "" } else { "mailto:" };
            out.push_str(&format!("<a href=\"{to}{0}\">{0}</a>", escape(found)));
            at = m.start() + found.len();
        }
        out.push_str(&escape(&rest[at..]));
    }
    out
}

/// Every letter of a mailbox, in the order of the file. None when the file is only one.
pub fn mailbox(path: &Path, stop: &crate::Cancel) -> Read<Option<Vec<Entry>>> {
    let file = std::fs::File::open(path).map_err(|_| Trouble::Missing)?;
    let mut lines = BufReader::with_capacity(1 << 20, file);
    let mut all: Vec<Entry> = vec![];
    let (mut line, mut at, mut head, mut blank) = (vec![], 0u64, None::<Vec<u8>>, true);
    let close = |all: &mut Vec<Entry>, head: Option<Vec<u8>>, end: u64| {
        let Some(last) = all.last_mut() else { return };
        last.at.1 = end - last.at.0;
        if let Some(head) = head {
            describe(last, &head);
        }
    };
    loop {
        line.clear();
        // A line of a gigabyte is read in pieces.
        let n = std::io::Read::take(&mut lines, 1 << 20).read_until(b'\n', &mut line).map_err(|_| Trouble::Missing)?;
        if at == 0 && !line.starts_with(b"From ") {
            return Ok(None);
        }
        if n == 0 || stop.is_cancelled() || all.len() >= MOST_LETTERS {
            close(&mut all, head.take(), at);
            return Ok(Some(all));
        }
        let empty = line.trim_ascii().is_empty();
        if blank && line.starts_with(b"From ") {
            close(&mut all, head.take(), at);
            all.push(Entry { at: (at + n as u64, 0), subject: String::new(), from: String::new(), date: None });
            head = Some(vec![]);
        } else if let Some(have) = &mut head {
            if have.len() < 64 << 10 && !empty {
                have.extend_from_slice(&line);
            } else if let Some(last) = all.last_mut() {
                describe(last, have);
                head = None;
            }
        }
        blank = empty;
        at += n as u64;
    }
}

fn describe(entry: &mut Entry, head: &[u8]) {
    let heads = Heads::split(head).0;
    entry.subject = heads.text("subject");
    entry.from = heads.people("from").first().map(|p| p.shown().to_owned()).unwrap_or_default();
    entry.date = heads.raw("date").and_then(|d| date(&d));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(letter: &Letter) -> String {
        let doc = letter.doc(Path::new("/a.eml"), None).0;
        doc.paras.iter().map(|p| p.plain(0, p.text.len())).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn heads() {
        assert_eq!(coded("Harbour =?utf-8?q?=E2=80=93_pic?= =?UTF-8?B?w6k=?= x =?bad"), "Harbour – picé x =?bad");
        // A letter cut in two between two words.
        assert_eq!(coded("=?utf-8?B?w6nD?= =?utf-8?B?qQ==?="), "éé");
        let p = |n: &str, a: &str| Person { name: n.into(), address: a.into() };
        assert_eq!(people("\"Lee, Anna\" <anna@x.org>, ben@x.org (Ben), =?utf-8?q?J=C3=B8?= <j@x>, Team: a@x, b@x;"), [p("Lee, Anna", "anna@x.org"), p("Ben", "ben@x.org"), p("Jø", "j@x"), p("", "a@x"), p("", "b@x")]);
        assert_eq!(date("Tue, 15 Dec 2026 10:20:00 +0100"), Some(days(2026, 12, 15) * 86400 + 9 * 3600 + 20 * 60));
        assert_eq!(date("1 Feb 99 1:02 EST (x)"), Some(days(1999, 2, 1) * 86400 + 6 * 3600 + 120));
        assert_eq!([date(""), date("32 Dec 2026"), date("5"), date("é é é")], [None; 4]);
        let (_, v) = values("attachment; filename*0*=utf-8''a%C3; filename*1*=%A9.pdf; size=\"3;4\"");
        assert_eq!((v["filename"].as_str(), v["size"].as_str()), ("aé.pdf", "3;4"));
    }

    #[test]
    fn a_letter_with_everything() {
        let text = "From: A <a@x>\r\nTo: b@x\r\nSubject: s\r\nContent-Type: multipart/mixed;\r\n boundary=\"o\"\r\n\r\nskip\r\n--o\r\nContent-Type: multipart/related; boundary=oo\r\n\r\n--oo\r\nContent-Type: multipart/alternative; boundary=i\r\n\r\n--i\r\n\r\nplain\r\n--i\r\nContent-Type: text/html; charset=latin1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>caf=E9 <img src=3D\"http://t/x.png\" alt=3Dfar><img src=3D'cid:p@x'><img src=3Dhttp://t/1 width=3D1 height=3D1>\r\n--i--\r\n--oo\r\nContent-Type: image/gif\r\nContent-ID: <p@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nR0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7\r\n--oo--\r\n--o\r\nContent-Disposition: attachment; filename=\"../../etc/pass wd\"\r\n\r\nabc\r\n--o\r\nContent-Type: message/rfc822\r\n\r\nSubject: inner\r\n\r\nx\r\n";
        let l = Letter::parse(text.as_bytes()).unwrap();
        assert_eq!(l.parts.iter().map(|p| (p.name.as_str(), p.bytes.len())).collect::<Vec<_>>(), [("_.._etc_pass wd", 3), ("inner.eml", 21)]);
        let (doc, missing) = l.doc(Path::new("/x"), None);
        assert_eq!((doc.pictures.len(), missing), (0, 1), "a picture of one point is not shown");
        assert_eq!(said(&l), "café [far]");
    }

    #[test]
    fn plain_letters() {
        let l = Letter::parse(b"Subject: s\nContent-Type: text/plain; format=flowed\n\nOne \nline.\n> quoted \n> on\n>> deep\n\nSee https://x.org/a?b=1. <b>\n-- \nme").unwrap();
        assert_eq!(said(&l), "One line.|quoted on|deep|See https://x.org/a?b=1. <b>|me");
        let link = l.doc(Path::new("/x"), None).0.paras.iter().flat_map(|p| &p.spans).find_map(|s| s.1.link.clone());
        assert_eq!(link.as_deref(), Some("https://x.org/a?b=1"));
    }

    #[test]
    fn mailboxes() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.mbox");
        std::fs::write(&path, "From a@x Tue\nSubject: one\nFrom: A <a@x>\n\ntext\nFrom here on\n\nFrom b@x Wed\nSubject: two\n\nlast\n").unwrap();
        let all = mailbox(&path, &Default::default()).unwrap().unwrap();
        assert_eq!(all.iter().map(|e| (e.subject.as_str(), e.from.as_str())).collect::<Vec<_>>(), [("one", "A"), ("two", "")]);
        assert_eq!(said(&Letter::read(&path, Some(all[0].at)).unwrap()), "text\nFrom here on");
        assert_eq!(said(&Letter::read(&path, Some(all[1].at)).unwrap()), "last");
        std::fs::write(&path, "Subject: x\n\ny").unwrap();
        assert!(mailbox(&path, &Default::default()).unwrap().is_none());
    }

    #[test]
    fn hostile_letters() {
        assert!(Letter::parse(b"").is_none() && Letter::parse(b"\x89PNG\0\0").is_none());
        // Boxes in boxes, all with the same mark, and a mark without an end.
        let deep = "Content-Type: multipart/mixed; boundary=a\n\n--a\n".repeat(3000);
        assert!(Letter::parse(deep.as_bytes()).is_some());
        let mut nested = String::from("Subject: x\n");
        (0..400).for_each(|i| nested += &format!("Content-Type: multipart/mixed; boundary=b{i}\n\n--b{i}\n"));
        assert!(Letter::parse(nested.as_bytes()).is_some());
        for text in ["A: b\nContent-Type: ;;;=\n\n", "A: b\nContent-Type: multipart/mixed; boundary=\"\"\n\nx", "A: =?utf-8?b?", "A: b\nContent-Transfer-Encoding: base64\n\n====", "A:\n\n>>>>>>>>>>>>>>>>>>>>>>>>x"] {
            let l = Letter::parse(text.as_bytes()).unwrap();
            l.doc(Path::new("/x"), None);
        }
        assert_eq!([safe("a/b\u{202e}gpj.exe"), safe("..."), safe(&"é".repeat(300))].map(|s| s.len()), [11, 4, 180]);
    }
}
