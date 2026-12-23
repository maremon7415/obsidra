//! Torrents: a list of files with their checksums, and who knows where to find them.

use super::{head, words};
use crate::doc::{Read, Trouble};
use sha1::Digest;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MOST: u64 = 128 << 20;
const MOST_FILES: usize = 500_000;

#[derive(Debug)]
enum Value<'a> {
    Number(i64),
    Bytes(&'a [u8]),
    List(Vec<Value<'a>>),
    /// With the bytes it was read from.
    Map(BTreeMap<&'a [u8], Value<'a>>, &'a [u8]),
}

impl<'a> Value<'a> {
    fn get(&self, key: &str) -> Option<&Value<'a>> {
        match self { Value::Map(m, _) => m.get(key.as_bytes()), _ => None }
    }

    fn text(&self, key: &str) -> String {
        // Some programs write a second, better one.
        [format!("{key}.utf-8"), key.into()].iter().find_map(|k| match self.get(k) { Some(Value::Bytes(b)) => Some(words(b, None)), _ => None }).unwrap_or_default()
    }

    fn number(&self, key: &str) -> Option<i64> {
        match self.get(key) { Some(Value::Number(n)) => Some(*n), _ => None }
    }

    fn list(&self, key: &str) -> &[Value<'a>] {
        match self.get(key) { Some(Value::List(l)) => l, _ => &[] }
    }
}

struct Reader<'a> {
    all: &'a [u8],
    at: usize,
    left: usize,
}

impl<'a> Reader<'a> {
    fn number(&mut self, end: u8) -> Option<i64> {
        let len = self.all[self.at..].iter().take(24).position(|b| *b == end)?;
        let n = std::str::from_utf8(&self.all[self.at..self.at + len]).ok()?.parse().ok()?;
        self.at += len + 1;
        Some(n)
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.number(b':')?).ok()?;
        let out = self.all.get(self.at..self.at.checked_add(len)?)?;
        self.at += len;
        Some(out)
    }

    fn value(&mut self, depth: usize) -> Option<Value<'a>> {
        self.left = self.left.checked_sub(1).filter(|_| depth < 100)?;
        let start = self.at;
        match *self.all.get(self.at)? {
            b'i' => {
                self.at += 1;
                Some(Value::Number(self.number(b'e')?))
            }
            b'l' => {
                self.at += 1;
                let mut all = vec![];
                while *self.all.get(self.at)? != b'e' {
                    all.push(self.value(depth + 1)?);
                }
                self.at += 1;
                Some(Value::List(all))
            }
            b'd' => {
                self.at += 1;
                let mut all = BTreeMap::new();
                while *self.all.get(self.at)? != b'e' {
                    let key = self.bytes()?;
                    all.insert(key, self.value(depth + 1)?);
                }
                self.at += 1;
                Some(Value::Map(all, &self.all[start..self.at]))
            }
            _ => self.bytes().map(Value::Bytes),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Torrent {
    pub name: String,
    pub files: Vec<(PathBuf, u64)>,
    pub size: u64,
    pub trackers: Vec<String>,
    pub comment: String,
    pub maker: String,
    /// Seconds since 1970.
    pub made: Option<i64>,
    pub piece: u64,
    pub private: bool,
    /// The checksum it is known by.
    pub hash: String,
    pub magnet: String,
}

pub fn read(path: &Path) -> Read<Torrent> {
    parse(&head(path, MOST)?).ok_or(Trouble::Damaged)
}

/// A path that stays inside of its folder.
fn place(parts: impl Iterator<Item = String>) -> PathBuf {
    parts.filter(|p| !matches!(p.as_str(), "" | "." | "..")).map(|p| p.replace('/', "_")).collect()
}

fn parse(bytes: &[u8]) -> Option<Torrent> {
    let whole = Reader { all: bytes, at: 0, left: 4_000_000 }.value(0)?;
    let info = whole.get("info")?;
    let Value::Map(_, raw) = info else { return None };
    let mut out = Torrent { name: info.text("name"), comment: whole.text("comment"), maker: whole.text("created by"), made: whole.number("creation date"), private: info.number("private") == Some(1), piece: info.number("piece length").unwrap_or(0).max(0) as u64, ..Torrent::default() };
    let size = |v: &Value| v.number("length").unwrap_or(0).max(0) as u64;
    if info.get("file tree").is_some() && info.get("files").is_none() && info.get("length").is_none() {
        tree(info.get("file tree")?, &mut vec![], &mut out.files);
    } else if info.get("files").is_some() {
        for file in info.list("files").iter().take(MOST_FILES) {
            // Filling between files, so that each begins with a new piece.
            if file.text("attr").contains('p') {
                continue;
            }
            let parts = if file.get("path.utf-8").is_some() { file.list("path.utf-8") } else { file.list("path") };
            let path = place(parts.iter().map(|p| if let Value::Bytes(b) = p { words(b, None) } else { String::new() }));
            out.files.push((path, size(file)));
        }
    } else {
        out.files.push((place([out.name.clone()].into_iter()), size(info)));
    }
    out.size = out.files.iter().fold(0, |n, f| n.saturating_add(f.1));
    let groups = whole.list("announce-list").iter().flat_map(|g| if let Value::List(l) = g { &l[..] } else { &[] });
    for one in whole.get("announce").into_iter().chain(groups).take(1000) {
        if let Value::Bytes(b) = one {
            let text = words(b, None).trim().to_owned();
            if !text.is_empty() && !out.trackers.contains(&text) {
                out.trackers.push(text);
            }
        }
    }
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let (old, new) = (info.get("pieces").map(|_| hex(&sha1::Sha1::digest(raw))), (info.number("meta version") == Some(2)).then(|| hex(&sha2::Sha256::digest(raw))));
    let ways: Vec<String> = old.iter().map(|h| format!("xt=urn:btih:{h}")).chain(new.iter().map(|h| format!("xt=urn:btmh:1220{h}"))).collect();
    out.hash = old.or(new)?;
    let safe = |text: &str| text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    out.magnet = format!("magnet:?{}&dn={}{}", ways.join("&"), safe(&out.name), out.trackers.iter().take(50).map(|t| format!("&tr={}", safe(t))).collect::<String>());
    Some(out)
}

/// The newer way: folders in folders, and a file is one that has an entry without a name.
fn tree(node: &Value, at: &mut Vec<String>, out: &mut Vec<(PathBuf, u64)>) {
    let Value::Map(all, _) = node else { return };
    for (name, inner) in all {
        if out.len() >= MOST_FILES {
            return;
        }
        if name.is_empty() {
            out.push((place(at.iter().cloned()), inner.number("length").unwrap_or(0).max(0) as u64));
        } else {
            at.push(words(name, None));
            tree(inner, at, out);
            at.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn torrents() {
        let info = "d5:filesld6:lengthi5e4:pathl3:sub5:a.txteed4:attr1:p6:lengthi9e4:pathl4:.pad1:9eed6:lengthi7e4:pathl2:..5:b.txteee4:name4:My é12:piece lengthi16384e6:pieces0:e".replace("4:My é", "5:My é");
        let text = format!("d8:announce5:udp:/13:announce-listll5:udp:/el6:http:/ee7:comment2:hi13:creation datei1700000000e4:info{info}e");
        let t = parse(text.as_bytes()).unwrap();
        assert_eq!(t.files, [("sub/a.txt".into(), 5), ("b.txt".into(), 7)]);
        assert_eq!((t.size, t.trackers.len(), t.made, t.piece), (12, 2, Some(1_700_000_000), 16384));
        let hash: String = sha1::Sha1::digest(info.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(t.magnet, format!("magnet:?xt=urn:btih:{hash}&dn=My%20%C3%A9&tr=udp%3A%2F&tr=http%3A%2F"));
        let new = parse(b"d4:infod9:file treed1:ad5:b.txtd0:d6:lengthi3eeeee12:meta versioni2e4:name1:xee").unwrap();
        assert_eq!((new.files.as_slice(), new.magnet.starts_with("magnet:?xt=urn:btmh:1220")), (&[(PathBuf::from("a/b.txt"), 3)][..], true));
        for cut in 0..text.len() {
            parse(&text.as_bytes()[..cut]);
        }
        for bad in ["", "d", "i-e", "99999999999999999999:", "-1:a", "d4:infod6:pieces0:4:name1:aee"] {
            parse(bad.as_bytes());
        }
        assert!(parse("l".repeat(1_000_000).as_bytes()).is_none());
    }
}
