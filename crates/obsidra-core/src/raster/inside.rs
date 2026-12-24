//! Files that carry a finished picture of themselves: Krita, OpenRaster, Procreate, Sketch, Affinity, CorelDRAW, Blender.

use super::*;
use regex::Regex;
use std::sync::LazyLock;

type Zip = zip::ZipArchive<BufReader<File>>;

/// The largest first, and whether it is only a small version.
const NAMES: [(&str, bool); 12] = [
    ("mergedimage.png", false),
    ("QuickLook/Preview.png", true),
    ("QuickLook/Thumbnail.png", true),
    ("previews/preview.png", true),
    ("preview.png", true),
    ("Thumbnails/thumbnail.png", true),
    ("thumbnail.png", true),
    ("previews/thumbnail.png", true),
    ("previews/page1.png", true),
    ("metadata/thumbnails/page1.png", true),
    ("metadata/thumbnails/thumbnail.png", true),
    ("metadata/thumbnails/thumbnail.bmp", true),
];

fn member(zip: &mut Zip, name: &str, most: u64) -> Option<Vec<u8>> {
    let file = zip.by_name(name).ok()?;
    let mut out = vec![];
    // By what comes out, not by what it says.
    file.take(most + 1).read_to_end(&mut out).ok()?;
    (!out.is_empty() && out.len() as u64 <= most).then_some(out)
}

fn open(path: &Path) -> Option<Zip> {
    zip::ZipArchive::new(BufReader::new(File::open(path).ok()?)).ok()
}

pub fn zipped(path: &Path, want: usize) -> Option<Found> {
    let mut zip = open(path)?;
    // For a small picture the small one inside is enough, and a hundred times as fast to read.
    let first = if want <= 256 { &["preview.png", "Thumbnails/thumbnail.png"][..] } else { &[] };
    let all = first.iter().map(|n| (*n, true)).chain(NAMES);
    for (name, small) in all {
        if let Some(bytes) = member(&mut zip, name, INSIDE) {
            return Some(Found::File { bytes, lies: 1, small });
        }
    }
    None
}

/// Krita and OpenRaster write a list of them, from above, one tag inside another.
pub fn layers(path: &Path) -> Option<Vec<Layer>> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<(/?)(layer|stack|mask)\b((?:[^>"']|"[^"]*"|'[^']*')*?)(/?)>"#).expect("a valid expression"));
    static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\b(name|visible|visibility|nodetype)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("a valid expression"));
    let mut zip = open(path)?;
    let text = member(&mut zip, "maindoc.xml", 16 << 20).or_else(|| member(&mut zip, "stack.xml", 16 << 20))?;
    let text = String::from_utf8_lossy(&text);
    let (mut out, mut open, mut depth) = (vec![], vec![], 0);
    for tag in TAG.captures_iter(&text) {
        if &tag[2] == "mask" {
            continue;
        }
        if !tag[1].is_empty() {
            depth -= usize::from(open.pop() == Some(true));
            continue;
        }
        let part = |name: &str| PART.captures_iter(&tag[3]).find(|p| &p[1] == name).map(|p| p.get(2).or(p.get(3)).map_or("", |m| m.as_str()).to_owned());
        let group = &tag[2] == "stack" || part("nodetype").as_deref() == Some("grouplayer");
        // The outermost stack is the drawing itself.
        let listed = !(&tag[2] == "stack" && open.is_empty());
        if listed && out.len() < 10_000 {
            let shown = part("visible").is_none_or(|v| v != "0") && part("visibility").is_none_or(|v| v != "hidden");
            out.push(Layer { name: plain(&part("name").unwrap_or_default()), depth, group, shown });
        }
        if tag[4].is_empty() {
            open.push(listed);
            depth += usize::from(listed);
        }
    }
    Some(out)
}

pub fn plain(text: &str) -> String {
    [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")].iter().fold(text.to_owned(), |t, (from, to)| t.replace(from, to))
}

/// Affinity keeps a PNG of the page near the end.
pub fn affinity(file: &mut (impl Read + Seek), want: usize) -> Option<Found> {
    const LOOK: u64 = 24 << 20;
    const MARK: &[u8] = b"\x89PNG\r\n\x1a\n";
    let end = file.seek(SeekFrom::End(0)).ok()?;
    let mut best: Option<(u64, Vec<u8>)> = None;
    for from in [end.saturating_sub(LOOK), 0] {
        go(file, from)?;
        let mut bytes = vec![];
        file.take(LOOK).read_to_end(&mut bytes).ok()?;
        for at in memchr::memmem::find_iter(&bytes, MARK) {
            let side = be(&bytes, at + 16, 4)?.max(be(&bytes, at + 20, 4)?);
            let long = memchr::memmem::find(&bytes[at..], b"IEND").map_or(bytes.len() - at, |e| (e + 8).min(bytes.len() - at));
            let better = best.as_ref().is_none_or(|b| side > b.0 && b.0 < want as u64);
            if better && side < 1 << 15 {
                best = Some((side, bytes[at..at + long].to_vec()));
            }
        }
        if best.is_some() {
            break;
        }
    }
    best.map(|(_, bytes)| Found::File { bytes, lies: 1, small: true })
}

/// Blender's own small picture of the scene, in the first blocks of the file.
pub fn blend(mut file: impl Read + Seek) -> Option<Raster> {
    let head: [u8; 4] = array(&mut file)?;
    file.rewind().ok()?;
    let mut from: Box<dyn Read> = match head {
        [0x1f, 0x8b, ..] => Box::new(flate2::read::GzDecoder::new(file)),
        [0x28, 0xb5, 0x2f, 0xfd] => Box::new(zstd::stream::read::Decoder::new(file).ok()?),
        _ => Box::new(file),
    };
    let start: [u8; 12] = array(&mut from)?;
    if &start[..7] != b"BLENDER" {
        return None;
    }
    // Since version 5 the head says how long it is and the blocks count in larger numbers.
    let new = start[7..9] == *b"17";
    let (long, little) = match (new, start[7]) {
        (true, _) => {
            array::<5>(&mut from)?;
            (32, true)
        }
        (_, b'_') => (20, start[8] == b'v'),
        (_, b'-') => (24, start[8] == b'v'),
        _ => return None,
    };
    let number = |b: &[u8], at, n| if little { le(b, at, n) } else { be(b, at, n) };
    for _ in 0..16 {
        let mut block = [0; 32];
        from.read_exact(&mut block[..long]).ok()?;
        let size = if new { number(&block, 16, 8)? } else { number(&block, 4, 4)? };
        if &block[..4] == b"TEST" {
            let about: [u8; 8] = array(&mut from)?;
            let (w, h) = (number(&about, 0, 4)? as usize, number(&about, 4, 4)? as usize);
            if w == 0 || h == 0 || w > 4096 || h > 4096 || (w * h * 4 + 8) as u64 > size {
                return None;
            }
            let bytes = take(&mut from, (w * h * 4) as u64)?;
            return Some(Raster { wide: w, high: h, deep: 4, bytes, full: (w, h) }.flipped().plain());
        }
        if size > 64 << 20 {
            return None;
        }
        std::io::copy(&mut (&mut from).take(size), &mut std::io::sink()).ok()?;
    }
    None
}
