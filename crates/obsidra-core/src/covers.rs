//! Pictures that files carry inside: album art, book covers, the first page of a comic, the small
//! picture office programs save, the icon of an AppImage. Files come from anywhere, so every length
//! in them is a claim to be checked, and nothing is read past `MOST`.

use crate::sort::natural;
use regex::bytes::Regex;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

mod squash;

/// The largest picture, and the most that is read to find one.
const MOST: u64 = 24 << 20;
const PICTURES: [&str; 8] = ["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif", "jxl"];

/// The bytes of a picture file, for a decoder that expects the worst as well.
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    let found = match ext.as_str() {
        "mp3" | "aac" | "aiff" | "aif" | "wav" => id3(&mut File::open(path).ok()?),
        "flac" => flac(&mut File::open(path).ok()?),
        "ogg" | "oga" | "opus" | "spx" => ogg(&mut File::open(path).ok()?),
        "m4a" | "m4b" | "mp4a" | "alac" => mp4(&mut File::open(path).ok()?),
        "epub" => epub(path),
        "cbz" => comic(path),
        "odt" | "ods" | "odp" | "odg" | "ott" | "ots" | "otp" => member(&mut open_zip(path)?, "Thumbnails/thumbnail.png"),
        "docx" | "xlsx" | "pptx" | "docm" | "xlsm" | "pptm" => {
            let mut zip = open_zip(path)?;
            ["jpeg", "jpg", "png"].iter().find_map(|e| member(&mut zip, &format!("docProps/thumbnail.{e}")))
        }
        "appimage" => squash::app_icon(path),
        _ => None,
    };
    found.filter(|b| b.len() > 16)
}

/// Whether `cover` knows this kind of file at all.
pub fn may_have(ext: &str) -> bool {
    matches!(ext, "mp3" | "aac" | "aiff" | "aif" | "wav" | "flac" | "ogg" | "oga" | "opus" | "spx" | "m4a" | "m4b" | "mp4a" | "alac" | "epub" | "cbz" | "odt" | "ods" | "odp" | "odg" | "ott" | "ots" | "otp" | "docx" | "xlsx" | "pptx" | "docm" | "xlsm" | "pptm" | "appimage")
}

fn exactly(from: &mut impl Read, n: u64) -> Option<Vec<u8>> {
    if n > MOST {
        return None;
    }
    // Grows with what is really there, not with what the file claims.
    let mut out = vec![];
    from.take(n).read_to_end(&mut out).ok()?;
    (out.len() as u64 == n).then_some(out)
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &b| n << 8 | b as u64)
}

/// Seven bits in each byte.
fn syncsafe(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &b| n << 7 | (b & 0x7F) as u64)
}

fn id3(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    let mut head = exactly(file, 10)?;
    if matches!(&head[..4], b"RIFF" | b"FORM") {
        // The tag is one chunk among others.
        let little = &head[..4] == b"RIFF";
        file.seek(SeekFrom::Start(12)).ok()?;
        for _ in 0..200 {
            let chunk = exactly(file, 8)?;
            let size = if little { u32::from_le_bytes(chunk[4..8].try_into().ok()?) as u64 } else { be(&chunk[4..8]) };
            if chunk[..4].eq_ignore_ascii_case(b"id3 ") {
                head = exactly(file, 10)?;
                break;
            }
            file.seek(SeekFrom::Current((size + (size & 1)) as i64)).ok()?;
        }
    }
    if &head[..3] != b"ID3" {
        return None;
    }
    let (version, flags) = (head[3], head[5]);
    let mut tag = exactly(file, syncsafe(&head[6..10]))?;
    if flags & 0x80 != 0 && version < 4 {
        tag = resync(&tag);
    }
    let mut at = 0;
    if flags & 0x40 != 0 && version > 2 {
        at = if version == 3 { 4 + be(tag.get(..4)?) as usize } else { syncsafe(tag.get(..4)?) as usize };
    }
    let mut any = None;
    loop {
        let short = version == 2;
        let head = tag.get(at..at + if short { 6 } else { 10 })?;
        let (name, size) = match version {
            2 => (&head[..3], be(&head[3..6])),
            3 => (&head[..4], be(&head[4..8])),
            _ => (&head[..4], syncsafe(&head[4..8])),
        };
        if name[0] == 0 {
            return any;
        }
        let from = at + head.len();
        let Some(body) = tag.get(from..from.checked_add(size as usize)?) else { return any };
        if name == b"APIC" || name == b"PIC" {
            let resynced;
            let body = if !short && version == 4 && head[9] & 2 != 0 { resynced = resync(body.get(if head[9] & 1 != 0 { 4 } else { 0 }..)?); &resynced } else { body };
            if let Some((kind, picture)) = apic(body, short) {
                // 3 is the front of the cover.
                if kind == 3 {
                    return Some(picture.into());
                }
                any.get_or_insert_with(|| picture.to_vec());
            }
        }
        at = from + size as usize;
        if at >= tag.len() {
            return any;
        }
    }
}

fn resync(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        if !(b == 0 && i > 0 && bytes[i - 1] == 0xFF) {
            out.push(b);
        }
    }
    out
}

fn apic(body: &[u8], short: bool) -> Option<(u8, &[u8])> {
    let encoding = *body.first()?;
    let rest = body.get(1..)?;
    let rest = if short { rest.get(3..)? } else { &rest[rest.iter().position(|&b| b == 0)? + 1..] };
    let (&kind, rest) = rest.split_first()?;
    let skip = if matches!(encoding, 1 | 2) { rest.chunks(2).position(|c| c == [0, 0])? * 2 + 2 } else { rest.iter().position(|&b| b == 0)? + 1 };
    Some((kind, rest.get(skip..)?))
}

fn flac(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    if exactly(file, 4)? != b"fLaC" {
        return None;
    }
    let mut any = None;
    for _ in 0..128 {
        let Some(head) = exactly(file, 4) else { break };
        let size = be(&head[1..4]);
        if head[0] & 0x7F == 6 {
            let (kind, picture) = flac_picture(&exactly(file, size)?)?;
            if kind == 3 {
                return Some(picture);
            }
            any.get_or_insert(picture);
        } else {
            file.seek(SeekFrom::Current(size as i64)).ok()?;
        }
        if head[0] & 0x80 != 0 {
            break;
        }
    }
    any
}

fn flac_picture(block: &[u8]) -> Option<(u64, Vec<u8>)> {
    let number = |at: usize| Some(be(block.get(at..at.checked_add(4)?)?) as usize);
    let kind = number(0)?;
    let text = 8usize.checked_add(number(4)?)?;
    let at = text.checked_add(4)?.checked_add(number(text)?)?.checked_add(16)?;
    let size = number(at)?;
    Some((kind as u64, block.get(at + 4..(at + 4).checked_add(size)?)?.to_vec()))
}

fn ogg(file: &mut impl Read) -> Option<Vec<u8>> {
    let mut packets = vec![];
    // The notes are in the second packet, spread over as many pages as they need.
    let mut ended = 0;
    while ended < 2 && (packets.len() as u64) < MOST {
        let head = exactly(file, 27)?;
        if &head[..4] != b"OggS" {
            return None;
        }
        let sizes = exactly(file, head[26] as u64)?;
        packets.extend(exactly(file, sizes.iter().map(|&s| s as u64).sum())?);
        ended += sizes.iter().filter(|&&s| s < 255).count();
    }
    const KEY: &[u8] = b"METADATA_BLOCK_PICTURE=";
    let at = packets.windows(KEY.len()).position(|w| w.eq_ignore_ascii_case(KEY))?;
    let size = u32::from_le_bytes(packets.get(at.checked_sub(4)?..at)?.try_into().ok()?) as usize;
    let text = packets.get(at + KEY.len()..at.checked_add(size)?)?;
    Some(flac_picture(&base64(text)?)?.1)
}

pub(crate) fn base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut have) = (0u32, 0);
    for &c in text.iter().take_while(|&&c| c != b'=').filter(|c| !c.is_ascii_whitespace()) {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | v as u32;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

fn mp4(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    let mut end = file.seek(SeekFrom::End(0)).ok()?;
    let mut at = 0;
    for name in [b"moov", b"udta", b"meta", b"ilst", b"covr", b"data"] {
        let (from, size) = atom(file, at, end, name)?;
        // "meta" has four bytes of its own first.
        at = from + if name == b"meta" { 4 } else { 0 };
        end = from + size;
    }
    file.seek(SeekFrom::Start(at.checked_add(8)?)).ok()?;
    exactly(file, end.checked_sub(at + 8)?)
}

fn atom(file: &mut (impl Read + Seek), mut at: u64, end: u64, wanted: &[u8; 4]) -> Option<(u64, u64)> {
    for _ in 0..4096 {
        if at.checked_add(8)? > end {
            return None;
        }
        file.seek(SeekFrom::Start(at)).ok()?;
        let head = exactly(file, 8)?;
        let (mut size, mut skip) = (be(&head[..4]), 8);
        match size {
            0 => size = end - at,
            1 => (size, skip) = (be(&exactly(file, 8)?), 16),
            _ => {}
        }
        if size < skip || size > end - at {
            return None;
        }
        if &head[4..] == wanted {
            return Some((at + skip, size - skip));
        }
        at += size;
    }
    None
}

// ---- things in a zip

pub type Zip = zip::ZipArchive<std::io::BufReader<File>>;

pub fn open_zip(path: &Path) -> Option<Zip> {
    zip::ZipArchive::new(std::io::BufReader::new(File::open(path).ok()?)).ok()
}

/// One file out of a zip, if it is not unreasonably large.
pub fn member(zip: &mut Zip, name: &str) -> Option<Vec<u8>> {
    let file = zip.by_name(name).ok()?;
    let mut out = vec![];
    file.take(MOST + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MOST).then_some(out)
}

fn comic(path: &Path) -> Option<Vec<u8>> {
    let mut zip = open_zip(path)?;
    let mut names: Vec<String> = zip.file_names().take(20_000).filter_map(|n| Some(n.ok()?.into_owned())).filter(|n| !n.starts_with("__MACOSX") && is_picture(n)).collect();
    names.sort_by(|a, b| natural(a.as_bytes(), b.as_bytes()));
    member(&mut zip, names.first()?)
}

fn is_picture(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| PICTURES.contains(&e.to_lowercase().as_str()))
}

/// The parts of a book: the folder its paths start from, its list of files by id, and their order.
pub struct Book {
    pub title: Option<String>,
    /// id, path in the zip, kind, properties
    pub items: Vec<(String, String, String, String)>,
    pub order: Vec<String>,
    cover_id: Option<String>,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The value of an attribute inside one tag.
fn attribute(tag: &[u8], name: &str) -> Option<String> {
    static ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([\w:.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("valid"));
    let found = ANY.captures_iter(tag).find(|c| &c[1] == name.as_bytes())?;
    Some(unescape(&text(found.get(2).or_else(|| found.get(3))?.as_bytes())))
}

pub fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let made = end.and_then(|end| {
            let name = &rest[1..end];
            let number = name.strip_prefix('#').and_then(|n| n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok()));
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => '\u{a0}',
                "mdash" => '\u{2014}',
                "ndash" => '\u{2013}',
                "hellip" => '\u{2026}',
                "lsquo" => '\u{2018}',
                "rsquo" => '\u{2019}',
                "ldquo" => '\u{201c}',
                "rdquo" => '\u{201d}',
                _ => char::from_u32(number?)?,
            };
            Some((c, end + 1))
        });
        let (c, used) = made.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[used..];
    }
    out + rest
}

/// `%20` and "../" in the links between the files of a book.
fn resolve(base: &str, link: &str) -> String {
    let link = text(&crate::wire::decode(link.split('#').next().unwrap_or_default().as_bytes()));
    let mut parts: Vec<&str> = if link.starts_with('/') { vec![] } else { base.split('/').collect() };
    parts.pop();
    for part in link.split('/') {
        match part {
            "" | "." => {}
            ".." => _ = parts.pop(),
            part => parts.push(part),
        }
    }
    parts.join("/")
}

pub fn book(zip: &mut Zip) -> Option<Book> {
    static ROOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(?:\w+:)?rootfile\b[^>]*>").expect("valid"));
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(?:\w+:)?(item|itemref|meta)\b[^>]*>").expect("valid"));
    static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<dc:title[^>]*>(.*?)</dc:title>").expect("valid"));
    let container = member(zip, "META-INF/container.xml")?;
    let base = attribute(ROOT.find(&container)?.as_bytes(), "full-path")?;
    let opf = member(zip, &base)?;
    let mut book = Book { title: TITLE.captures(&opf).map(|c| unescape(text(&c[1]).trim())).filter(|t| !t.is_empty()), items: vec![], order: vec![], cover_id: None };
    for tag in TAG.captures_iter(&opf).take(20_000) {
        let whole = tag.get(0).expect("the match").as_bytes();
        let get = |name| attribute(whole, name);
        match &tag[1] {
            b"item" => if let (Some(id), Some(href)) = (get("id"), get("href")) {
                book.items.push((id, resolve(&base, &href), get("media-type").unwrap_or_default(), get("properties").unwrap_or_default()));
            }
            b"itemref" => book.order.extend(get("idref")),
            _ => if get("name").as_deref() == Some("cover") {
                book.cover_id = get("content");
            }
        }
    }
    Some(book)
}

fn epub(path: &Path) -> Option<Vec<u8>> {
    static SRC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(?:img|image)\b[^>]*>").expect("valid"));
    let mut zip = open_zip(path)?;
    let book = book(&mut zip)?;
    let picture = |i: &&(String, String, String, String)| i.2.starts_with("image/") || is_picture(&i.1);
    let named = book.items.iter().filter(picture).find(|i| i.3.split(' ').any(|p| p == "cover-image"));
    let named = named.or_else(|| book.items.iter().filter(picture).find(|i| Some(&i.0) == book.cover_id.as_ref()));
    let named = named.or_else(|| book.items.iter().filter(picture).find(|i| i.0.to_lowercase().contains("cover") || i.1.to_lowercase().contains("cover")));
    if let Some(found) = named.and_then(|i| member(&mut zip, &i.1)) {
        return Some(found);
    }
    // Then the first picture on the first page.
    let first = &book.items.iter().find(|i| Some(&i.0) == book.order.first())?.1;
    let page = member(&mut zip, first)?;
    let tag = SRC.find(&page)?.as_bytes();
    let link = ["src", "xlink:href", "href"].iter().find_map(|n| attribute(tag, n))?;
    member(&mut zip, &resolve(first, &link))
}

// ---- launchers

/// The picture file for the icon a launcher names.
pub fn launcher_icon(file: &Path, data_dirs: &[PathBuf]) -> Option<PathBuf> {
    let mut start = vec![];
    File::open(file).ok()?.take(64 << 10).read_to_end(&mut start).ok()?;
    let start = text(&start);
    let mut inside = false;
    let name = start.lines().find_map(|l| {
        if l.starts_with('[') {
            inside = l.trim() == "[Desktop Entry]";
        }
        l.strip_prefix("Icon").filter(|_| inside)?.trim_start().strip_prefix('=').map(str::trim)
    })?;
    find_icon(name, data_dirs)
}

pub fn find_icon(name: &str, data_dirs: &[PathBuf]) -> Option<PathBuf> {
    if name.starts_with('/') {
        return Some(PathBuf::from(name)).filter(|p| p.is_file());
    }
    let bare = ["png", "svg", "xpm"].iter().find_map(|e| name.strip_suffix(&format!(".{e}"))).unwrap_or(name);
    if bare.is_empty() || bare.contains('/') {
        return None;
    }
    let sizes = ["scalable", "512x512", "256x256", "128x128", "96x96", "64x64", "48x48"];
    let themed = data_dirs.iter().flat_map(|d| sizes.iter().map(move |s| (d, s))).flat_map(|(d, s)| ["svg", "png"].map(|e| d.join(format!("icons/hicolor/{s}/apps/{bare}.{e}"))));
    let plain = data_dirs.iter().flat_map(|d| ["svg", "png", "xpm"].map(|e| d.join(format!("pixmaps/{bare}.{e}"))));
    themed.chain(plain).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n and then the rest of it";

    fn pack(files: &[(&str, &[u8])]) -> tempfile::NamedTempFile {
        use std::io::Write;
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut zip = zip::ZipWriter::new(file.reopen().unwrap());
        for (name, body) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
        file
    }

    fn id3_tag(version: u8, frames: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut body = vec![];
        for (name, data) in frames {
            body.extend(*name);
            let n = data.len() as u32;
            body.extend(if version == 4 { [(n >> 21) as u8 & 127, (n >> 14) as u8 & 127, (n >> 7) as u8 & 127, n as u8 & 127] } else { n.to_be_bytes() });
            body.extend([0, 0]);
            body.extend(*data);
        }
        body.extend([0; 20]);
        let n = body.len();
        let mut out = vec![b'I', b'D', b'3', version, 0, 0, (n >> 21) as u8 & 127, (n >> 14) as u8 & 127, (n >> 7) as u8 & 127, n as u8 & 127];
        out.extend(body);
        out
    }

    #[test]
    fn sound() {
        let back = [b"\0image/png\0\x04back\0", PNG].concat();
        let front = [b"\x01image/png\0\x03\xFF\xFEa\0\0\0".as_slice(), PNG].concat();
        for version in [3, 4] {
            let tag = id3_tag(version, &[(b"TIT2", b"\0name"), (b"APIC", &back), (b"APIC", &front)]);
            assert_eq!(id3(&mut Cursor::new(tag)).unwrap(), PNG, "the front wins");
        }
        let mut block = vec![0, 0, 0, 3, 0, 0, 0, 9];
        block.extend(b"image/png\0\0\0\0");
        block.extend([0; 16]);
        block.extend((PNG.len() as u32).to_be_bytes());
        block.extend(PNG);
        let mut file = b"fLaC\0\0\0\x02xx\x86".to_vec();
        file.extend(&(block.len() as u32).to_be_bytes()[1..]);
        file.extend(&block);
        assert_eq!(flac(&mut Cursor::new(file)).unwrap(), PNG);
        let boxed = |name: &[u8], inner: &[u8]| [&(inner.len() as u32 + 8).to_be_bytes(), name, inner].concat();
        let data = boxed(b"data", &[&[0, 0, 0, 14, 0, 0, 0, 0], PNG].concat());
        let meta = boxed(b"meta", &[&[0; 4][..], &boxed(b"hdlr", &[1]), &boxed(b"ilst", &boxed(b"covr", &data))].concat());
        let film = [boxed(b"ftyp", b"M4A "), boxed(b"moov", &boxed(b"udta", &meta))].concat();
        assert_eq!(mp4(&mut Cursor::new(film)).unwrap(), PNG);
        assert_eq!(base64(b"aGk+/w==").unwrap(), b"hi>\xff");
    }

    #[test]
    fn books_and_documents() {
        let container = br#"<container><rootfiles><rootfile media-type="x" full-path="OEBPS/a.opf"/></rootfiles></container>"#;
        let opf = br#"<package><metadata><dc:title>Tea &amp; Time</dc:title><meta name="cover" content="c1"/></metadata><manifest>
            <item id="p" href="one%20page.xhtml" media-type="application/xhtml+xml"/><item id="c1" href='../img/x.png' media-type="image/png"/></manifest>
            <spine><itemref idref="p"/></spine></package>"#;
        let file = pack(&[("META-INF/container.xml", container), ("OEBPS/a.opf", opf), ("img/x.png", PNG), ("OEBPS/one page.xhtml", b"")]);
        assert_eq!(epub(file.path()).unwrap(), PNG);
        let book = book(&mut open_zip(file.path()).unwrap()).unwrap();
        assert_eq!((book.title.as_deref(), book.items[0].1.as_str()), (Some("Tea & Time"), "OEBPS/one page.xhtml"));
        let file = pack(&[("p10.jpg", b"no"), ("p2.jpg", PNG), ("readme.txt", b"")]);
        assert_eq!(comic(file.path()).unwrap(), PNG, "2 comes before 10");
        assert_eq!(unescape("a &lt; b &#x41;&unknown; &"), "a < b A&unknown; &");
    }

    /// Any cut and any changed byte may lose the picture, and nothing else.
    #[test]
    fn damaged_files_do_no_harm() {
        let front = [b"\x01image/png\0\x03\xFF\xFEa\0\0\0".as_slice(), PNG].concat();
        let tag = id3_tag(3, &[(b"APIC", &front)]);
        for (seed, i) in (0..tag.len()).enumerate() {
            let mut hurt = tag.clone();
            hurt[i] ^= [0xFF, 0x80, 0x01][seed % 3];
            for bytes in [&hurt[..], &tag[..i]] {
                id3(&mut Cursor::new(bytes));
                flac(&mut Cursor::new([b"fLaC", bytes].concat()));
                mp4(&mut Cursor::new(bytes));
                ogg(&mut Cursor::new([b"OggS", bytes].concat()));
            }
        }
        flac_picture(&[0xFF; 64]);
        apic(&[1], false);
    }

    #[test]
    fn launchers() {
        let t = tempfile::tempdir().unwrap();
        let icon = t.path().join("icons/hicolor/48x48/apps/tea.png");
        std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
        std::fs::write(&icon, PNG).unwrap();
        let file = t.path().join("tea.desktop");
        std::fs::write(&file, "[Desktop Action x]\nIcon=wrong\n[Desktop Entry]\nName=Tea\nIcon = tea\n").unwrap();
        assert_eq!(launcher_icon(&file, &[t.path().into()]), Some(icon));
        assert_eq!(find_icon("../../etc/passwd", &[t.path().into()]), None);
    }
}
