//! Checksums and the files that list them: "SHA256SUMS", "film.mkv.md5" and the like.

use crate::t;
use super::{Control, names, sys};
use rayon::prelude::*;
use sha2::Digest;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algo {
    Md5,
    Sha1,
    Sha256,
    Sha512,
    Blake3,
}

const ALL: [(Algo, &str, usize); 5] = [(Algo::Md5, "MD5", 32), (Algo::Sha1, "SHA-1", 40), (Algo::Sha256, "SHA-256", 64), (Algo::Sha512, "SHA-512", 128), (Algo::Blake3, "BLAKE3", 64)];

impl Algo {
    pub fn title(self) -> &'static str {
        ALL.iter().find(|a| a.0 == self).expect("all are listed").1
    }

    /// From "SHA256", "sha-256", "b3" or a name that ends in one of them.
    fn named(text: &str) -> Option<Algo> {
        let plain: String = text.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let plain = plain.strip_suffix("txt").unwrap_or(&plain);
        let plain = plain.strip_suffix("sums").or(plain.strip_suffix("sum")).unwrap_or(plain);
        [("md5", Algo::Md5), ("sha1", Algo::Sha1), ("sha256", Algo::Sha256), ("sha512", Algo::Sha512), ("blake3", Algo::Blake3), ("b3", Algo::Blake3)].into_iter().find(|(end, _)| plain.ends_with(end)).map(|(_, a)| a)
    }
}

enum Hasher {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
    Blake3(Box<blake3::Hasher>),
}

impl Hasher {
    fn new(algo: Algo) -> Self {
        match algo {
            Algo::Md5 => Hasher::Md5(Digest::new()),
            Algo::Sha1 => Hasher::Sha1(Digest::new()),
            Algo::Sha256 => Hasher::Sha256(Digest::new()),
            Algo::Sha512 => Hasher::Sha512(Digest::new()),
            Algo::Blake3 => Hasher::Blake3(Box::default()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Md5(h) => h.update(data),
            Hasher::Sha1(h) => h.update(data),
            Hasher::Sha256(h) => h.update(data),
            Hasher::Sha512(h) => h.update(data),
            Hasher::Blake3(h) => _ = h.update(data),
        }
    }

    fn finish(self) -> String {
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        match self {
            Hasher::Md5(h) => hex(&h.finalize()),
            Hasher::Sha1(h) => hex(&h.finalize()),
            Hasher::Sha256(h) => hex(&h.finalize()),
            Hasher::Sha512(h) => hex(&h.finalize()),
            Hasher::Blake3(h) => h.finalize().to_string(),
        }
    }
}

/// All of these in one read of the file.
pub fn digest(path: &Path, algos: &[Algo], ctl: &Control) -> io::Result<Vec<String>> {
    // Looked at first: opening a pipe would wait for its other end.
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::other(t!("Only files have checksums.")));
    }
    let mut file = std::fs::File::open(path)?;
    ctl.add_total(1, file.metadata()?.len());
    let mut hashers: Vec<Hasher> = algos.iter().map(|a| Hasher::new(*a)).collect();
    let mut buffer = vec![0; 1 << 20];
    loop {
        ctl.check()?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hashers.par_iter_mut().for_each(|h| h.update(&buffer[..n]));
        ctl.advance(0, n as u64);
    }
    Ok(hashers.into_iter().map(Hasher::finish).collect())
}

/// One checksum somebody gave, and the file it is for when that was said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub sum: String,
    pub name: Option<PathBuf>,
    /// Kinds it can be, going by its length and what the list says.
    pub kinds: Vec<Algo>,
}

/// By name only: whether a file lists checksums.
pub fn is_list(name: &str) -> bool {
    let lower = name.to_lowercase();
    let base = lower.strip_suffix(".txt").unwrap_or(&lower);
    ["sums", "sum"].iter().any(|e| base.ends_with(e)) || base.rsplit_once('.').is_some_and(|(_, e)| ["md5", "sha1", "sha256", "sha512", "b3", "blake3"].contains(&e))
}

/// Reads what `sha256sum` and friends write, the BSD form "SHA256 (name) = …", and bare sums.
pub fn parse(text: &[u8], list: &str) -> Vec<Line> {
    let said = Algo::named(list);
    let make = |sum: &[u8], name: Option<PathBuf>, kind: Option<Algo>| {
        let sum = std::str::from_utf8(sum).ok()?.trim().to_lowercase();
        let (word, sum) = sum.split_once(':').map_or((None, sum.as_str()), |(w, s)| (Algo::named(w), s.trim()));
        let hex = !sum.is_empty() && sum.bytes().all(|b| b.is_ascii_hexdigit());
        let kind = kind.or(word).or(said);
        let fits: Vec<Algo> = ALL.iter().filter(|a| hex && a.2 == sum.len()).map(|a| a.0).collect();
        // A name that does not go with the length is a wrong name.
        let kinds = kind.filter(|k| fits.contains(k)).map_or(fits, |k| vec![k]);
        (!kinds.is_empty()).then(|| Line { sum: sum.into(), name, kinds })
    };
    let path = |name: &[u8]| (!name.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(name)));
    text.split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l).trim_ascii_start())
        .filter(|l| !l.is_empty() && !l.starts_with(b"#") && !l.starts_with(b";"))
        .filter_map(|line| {
            if let Some(open) = line.windows(2).position(|w| w == b" (")
                && let Some(close) = line.windows(4).rposition(|w| w == b") = ")
                && open < close
            {
                return make(&line[close + 4..], path(&line[open + 2..close]), Algo::named(&String::from_utf8_lossy(&line[..open])));
            }
            // A backslash in front says that the name has escapes in it.
            let (line, escaped) = line.strip_prefix(b"\\").map_or((line, false), |l| (l, true));
            let Some(gap) = line.iter().position(|b| b.is_ascii_whitespace()) else { return make(line, None, None) };
            let name = line[gap..].trim_ascii_start();
            let name = name.strip_prefix(b"*").unwrap_or(name);
            let name = if escaped { unescape(name) } else { name.to_vec() };
            make(&line[..gap], path(&name), None)
        })
        .collect()
}

fn unescape(name: &[u8]) -> Vec<u8> {
    let (mut out, mut rest) = (vec![], name.iter());
    while let Some(&b) = rest.next() {
        out.push(match b {
            b'\\' => match rest.next() {
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                Some(&other) => other,
                None => b,
            },
            b => b,
        });
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Good(Algo),
    Bad,
    Missing,
    /// It could not be read, and why.
    Failed(String),
}

pub fn check(path: &Path, line: &Line, ctl: &Control) -> Verdict {
    ctl.set_current(path);
    match digest(path, &line.kinds, ctl) {
        Ok(found) => found.iter().position(|f| *f == line.sum).map_or(Verdict::Bad, |at| Verdict::Good(line.kinds[at])),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Verdict::Missing,
        Err(e) => Verdict::Failed(super::explain(&e)),
    }
}

const LIST_MAX: u64 = 16 << 20;

/// The files a list names, in the folder of the list. Names that lead out of it are left out and counted.
pub fn read_list(list: &Path) -> io::Result<(Vec<(PathBuf, Line)>, usize)> {
    let mut text = vec![];
    std::fs::File::open(list)?.take(LIST_MAX).read_to_end(&mut text)?;
    let name = sys::name(list).to_string_lossy().into_owned();
    let dir = list.parent().unwrap_or(Path::new("/"));
    let mut outside = 0;
    let mut found = vec![];
    for line in parse(&text, &name) {
        // "film.mkv.md5" with nothing but a sum is about film.mkv.
        let about = line.name.clone().or_else(|| Path::new(&name).file_stem().map(PathBuf::from));
        match about {
            Some(about) if about.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) => found.push((dir.join(about), line)),
            _ => outside += 1,
        }
    }
    if found.is_empty() {
        return Err(io::Error::other(if outside > 0 { t!("Everything in this list is outside its own folder.") } else { t!("There are no checksums in this file.") }));
    }
    Ok((found, outside))
}

/// The lists beside `file` that name it, with its line.
pub fn lists_for(file: &Path) -> Vec<(PathBuf, Line)> {
    let Some(entries) = file.parent().and_then(|d| std::fs::read_dir(d).ok()) else { return vec![] };
    let lists = entries.flatten().map(|e| e.path()).filter(|p| *p != file && p.file_name().is_some_and(|n| is_list(&n.to_string_lossy())));
    let mut found: Vec<_> = lists.filter_map(|l| Some((l.clone(), read_list(&l).ok()?.0.into_iter().find(|(p, _)| p.components().eq(file.components()))?.1))).collect();
    // The strongest first.
    found.sort_by_key(|(_, line)| std::cmp::Reverse(line.sum.len()));
    found
}

/// Writes "name.sha256" for one file and "SHA256SUMS" for several, as `sha256sum` would. Never replaces.
pub fn write_list(files: &[PathBuf], ctl: &Control) -> io::Result<PathBuf> {
    let first = files.first().ok_or(io::ErrorKind::InvalidInput)?;
    let dir = first.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut text = vec![];
    for file in files {
        ctl.set_current(file);
        let sum = digest(file, &[Algo::Sha256], ctl)?.remove(0);
        // Files found by a search can be anywhere.
        let name = file.strip_prefix(dir).unwrap_or(file).as_os_str().as_bytes();
        let escape = name.iter().any(|b| b"\\\n\r".contains(b));
        if escape {
            text.push(b'\\');
        }
        text.extend(sum.bytes().chain(*b"  "));
        for &b in name {
            match b {
                b'\\' => text.extend(b"\\\\"),
                b'\n' => text.extend(b"\\n"),
                b'\r' => text.extend(b"\\r"),
                b => text.push(b),
            }
        }
        text.push(b'\n');
    }
    let mut to = dir.join("SHA256SUMS");
    if files.len() == 1 {
        let mut name = sys::name(first).to_owned();
        name.push(".sha256");
        to = dir.join(name);
    }
    if sys::exists(&to) {
        to = names::free(&to, false, false, |_| false);
    }
    std::fs::File::create_new(&to)?.write_all(&text)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn every_way_to_write_a_list() {
        let md5 = "900150983cd24fb0d6963f7d28e17f72";
        let text = format!("# made by hand\n{ABC}  a b.txt\r\n{ABC} *bin\nSHA256 (c (1).txt) = {ABC}\n\\{ABC}  new\\nline\\\\\nnot a sum\nsha256:{}\n{md5}  old\n", ABC.to_uppercase());
        let lines = parse(text.as_bytes(), "SHA256SUMS");
        let names: Vec<_> = lines.iter().map(|l| l.name.as_ref().map(|n| n.to_str().unwrap())).collect();
        assert_eq!(names, [Some("a b.txt"), Some("bin"), Some("c (1).txt"), Some("new\nline\\"), None, Some("old")]);
        assert!(lines[..5].iter().all(|l| l.sum == ABC && l.kinds == [Algo::Sha256]));
        assert_eq!(lines[5].kinds, [Algo::Md5]);
        assert_eq!(parse(ABC.as_bytes(), "")[0].kinds, [Algo::Sha256, Algo::Blake3]);
        for (name, yes) in [("SHA256SUMS", true), ("sha256sum.txt", true), ("a.iso.md5", true), ("a.b3", true), ("a.iso", false), ("notes.txt", false), ("md5", false)] {
            assert_eq!(is_list(name), yes, "{name}");
        }
    }

    #[test]
    fn written_lists_check_out() {
        let t = tempfile::tempdir().unwrap();
        let ctl = Control::default();
        let files: Vec<PathBuf> = ["a", "odd\n\\name"].iter().map(|n| t.path().join(n)).collect();
        files.iter().for_each(|f| std::fs::write(f, "abc").unwrap());
        let list = write_list(&files, &ctl).unwrap();
        assert_eq!(list, t.path().join("SHA256SUMS"));
        let (lines, _) = read_list(&list).unwrap();
        assert_eq!(lines.iter().map(|l| l.0.clone()).collect::<Vec<_>>(), files);
        assert!(lines.iter().all(|(p, l)| check(p, l, &ctl) == Verdict::Good(Algo::Sha256)));
        assert_eq!(lists_for(&files[1])[0].0, list);
        assert_eq!(write_list(&files, &ctl).unwrap(), t.path().join("SHA256SUMS (2)"));
        std::fs::write(&files[0], "abd").unwrap();
        std::fs::remove_file(&files[1]).unwrap();
        assert_eq!([check(&lines[0].0, &lines[0].1, &ctl), check(&lines[1].0, &lines[1].1, &ctl)], [Verdict::Bad, Verdict::Missing]);
        // A list can't point at files elsewhere.
        std::fs::write(&list, format!("{ABC}  ../x\n{ABC}  /etc/passwd\n")).unwrap();
        assert!(read_list(&list).is_err());
        std::fs::write(t.path().join("a.sha512"), "nothing").unwrap();
        assert!(read_list(&t.path().join("a.sha512")).is_err());
    }
}
