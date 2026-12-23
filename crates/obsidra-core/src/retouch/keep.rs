//! What a picture file holds besides its pixels, and goes into the changed one: colours, camera, dates, place, names.
//! Small pictures of the old state do not: they would still show what was cut away or hidden.

use crate::picture::segments;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// More than this for one part is no description of anything.
const LONG: usize = 32 << 20;

#[derive(Default)]
pub struct Head {
    /// EXIF's orientation, 1 to 8.
    pub lies: u16,
    /// Of the JPEG before.
    pub quality: Option<u8>,
    /// The JPEG before had its colours as fine as its light.
    pub fine: bool,
    /// The parts of a JPEG with their markers, or of a PNG with their names.
    jfif: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
    xmp: Option<Vec<u8>>,
    icc: Option<Vec<u8>>,
    /// Names and captions the way newspapers note them.
    captions: Option<Vec<u8>>,
    comments: Vec<Vec<u8>>,
    chunks: Vec<([u8; 4], Vec<u8>)>,
}

const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ICC: &[u8] = b"ICC_PROFILE\0";
const PHOTOSHOP: &[u8] = b"Photoshop 3.0\0";

/// XMP may hold small pictures, depths and second exposures of the photo as text.
fn without_pictures(xmp: &[u8]) -> bool {
    [&b"Thumbnail"[..], b"GImage", b"GDepth", b"Container:Directory", b"hdrgm:"].iter().all(|mark| memchr::memmem::find(xmp, mark).is_none())
}

/// A profile for grey or ink does not fit pixels of red, green and blue.
fn is_rgb(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"RGB ")
}

impl Head {
    pub fn of_jpeg(bytes: &[u8]) -> Self {
        let mut head = Head { lies: 1, ..Head::default() };
        let Some((parts, _)) = segments(bytes) else { return head };
        let mut icc: Vec<(u8, &[u8])> = vec![];
        for (marker, start, end) in parts {
            let body = &bytes[start + 4..end];
            match marker {
                0xe0 if body.starts_with(b"JFIF\0") && head.jfif.is_none() && body.len() >= 14 => {
                    // Without the small picture it may have.
                    let mut plain = body[..14].to_vec();
                    plain[12..14].fill(0);
                    head.jfif = Some(plain);
                }
                0xe1 if body.starts_with(b"Exif\0\0") && head.exif.is_none() => head.exif = Some(body[6..].to_vec()),
                0xe1 if body.starts_with(XMP) && without_pictures(body) => head.xmp = Some(body[XMP.len()..].to_vec()),
                0xe2 if body.starts_with(ICC) && body.len() > 14 => icc.push((body[12], &body[14..])),
                0xed if body.starts_with(PHOTOSHOP) => head.captions = captions(&body[PHOTOSHOP.len()..]),
                0xfe => head.comments.push(body.to_vec()),
                0xdb if head.quality.is_none() => head.quality = quality(body),
                0xc0..=0xc2 => head.fine = body.get(5) == Some(&1) || body.get(7) == Some(&0x11),
                _ => {}
            }
        }
        icc.sort_by_key(|p| p.0);
        let icc: Vec<u8> = icc.into_iter().flat_map(|p| p.1).copied().collect();
        head.icc = Some(icc).filter(|i| is_rgb(i));
        head.lies = head.exif.as_deref().and_then(lies).unwrap_or(1);
        head
    }

    /// Without what is about somebody.
    pub fn only_colours(self) -> Self {
        let chunks = self.chunks.into_iter().filter(|(name, _)| matches!(name, b"gAMA" | b"cHRM" | b"sRGB" | b"iCCP" | b"cICP" | b"mDCV" | b"cLLI" | b"pHYs")).collect();
        Head { icc: self.icc, jfif: self.jfif, chunks, ..Head::default() }
    }

    /// None when it is no PNG after all.
    pub fn of_png(mut from: impl Read + Seek) -> Option<Self> {
        let mut head = Head { lies: 1, ..Head::default() };
        from.seek(SeekFrom::Start(8)).ok()?;
        let mut grey = false;
        loop {
            let mut start = [0; 8];
            from.read_exact(&mut start).ok()?;
            let length = u32::from_be_bytes(start[..4].try_into().ok()?);
            let name: [u8; 4] = start[4..].try_into().ok()?;
            let wanted = matches!(&name, b"IHDR" | b"gAMA" | b"cHRM" | b"sRGB" | b"iCCP" | b"cICP" | b"mDCV" | b"cLLI" | b"pHYs" | b"tEXt" | b"zTXt" | b"iTXt" | b"eXIf");
            if &name == b"IEND" {
                return Some(head);
            }
            if !wanted || length as usize > LONG {
                from.seek(SeekFrom::Current(i64::from(length) + 4)).ok()?;
                continue;
            }
            let mut data = vec![];
            (&mut from).take(u64::from(length)).read_to_end(&mut data).ok().filter(|n| *n == length as usize)?;
            from.seek(SeekFrom::Current(4)).ok()?;
            match &name {
                b"IHDR" => grey = matches!(data.get(9)?, 0 | 4),
                b"eXIf" => {
                    head.lies = lies(&data).unwrap_or(1);
                    head.exif = Some(data);
                }
                b"iCCP" if grey => {}
                // EXIF written as numbers in text, with its small picture; XMP that may have one.
                b"tEXt" | b"zTXt" | b"iTXt" if data.starts_with(b"Raw profile type ") || !without_pictures(&data) => {}
                _ => head.chunks.push((name, data)),
            }
        }
    }

    /// What comes before the picture data `made` by the encoder, and the data.
    pub fn jpeg_parts<'a>(&self, made: &'a [u8], size: (u32, u32)) -> (Vec<u8>, &'a [u8]) {
        let mut out = made[..2].to_vec();
        let mut rest = &made[2..];
        let mut add = |marker: u8, start: &[u8], body: &[u8]| {
            let length = start.len() + body.len() + 2;
            if let Ok(length) = u16::try_from(length) {
                out.extend([0xff, marker]);
                out.extend(length.to_be_bytes());
                out.extend(start);
                out.extend(body);
            }
        };
        // The encoder's own first part says nothing about dots to an inch.
        if let (Some(jfif), Some([0xff, 0xe0, a, b])) = (&self.jfif, rest.first_chunk()) {
            rest = &rest[(2 + usize::from(u16::from_be_bytes([*a, *b]))).min(rest.len())..];
            add(0xe0, b"", jfif);
        }
        if let Some(exif) = &self.exif {
            add(0xe1, b"Exif\0\0", &renewed(exif.clone(), size));
        }
        if let Some(xmp) = &self.xmp {
            add(0xe1, XMP, xmp);
        }
        if let Some(icc) = &self.icc {
            let pieces: Vec<_> = icc.chunks(65_000).collect();
            for (i, piece) in pieces.iter().enumerate() {
                add(0xe2, &[ICC, &[i as u8 + 1, pieces.len() as u8]].concat(), piece);
            }
        }
        if let Some(captions) = &self.captions {
            add(0xed, PHOTOSHOP, captions);
        }
        self.comments.iter().for_each(|c| add(0xfe, b"", c));
        (out, rest)
    }

    /// The parts of a PNG that come before its pixels. Also for a copy of a JPEG.
    pub fn png_parts(&self, size: (u32, u32)) -> Vec<([u8; 4], Vec<u8>)> {
        let mut out = self.chunks.clone();
        if let Some(icc) = &self.icc {
            use std::io::Write;
            let mut packed = flate2::write::ZlibEncoder::new(b"icc\0\0".to_vec(), flate2::Compression::default());
            if packed.write_all(icc).is_ok() && let Ok(data) = packed.finish() {
                out.push((*b"iCCP", data));
            }
        }
        if let Some(exif) = &self.exif {
            out.push((*b"eXIf", renewed(exif.clone(), size)));
        }
        if let Some(xmp) = &self.xmp {
            out.push((*b"iTXt", [b"XML:com.adobe.xmp\0\0\0\0\0", &xmp[..]].concat()));
        }
        out
    }
}

/// Photoshop's list of things, without its small pictures.
fn captions(mut from: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![];
    while from.starts_with(b"8BIM") {
        let id = u16::from_be_bytes([*from.get(4)?, *from.get(5)?]);
        // The name with its length, then the size, both filled up to pairs.
        let name = (usize::from(*from.get(6)?) + 1).next_multiple_of(2);
        let size = u32::from_be_bytes(from.get(6 + name..10 + name)?.try_into().ok()?) as usize;
        let end = (10 + name).checked_add(size.checked_next_multiple_of(2)?)?;
        let one = from.get(..end)?;
        if !matches!(id, 0x409 | 0x40c) {
            out.extend(one);
        }
        from = &from[end..];
    }
    (!out.is_empty()).then_some(out)
}

/// From the first table of a JPEG: how far it is from the usual one of quality 50.
fn quality(tables: &[u8]) -> Option<u8> {
    const USUAL: u32 = 3688;
    let table = tables.get(1..65).filter(|_| tables[0] == 0)?;
    let scale = table.iter().map(|&v| u32::from(v)).sum::<u32>() * 100 / USUAL;
    Some(if scale <= 100 { (200 - scale) / 2 } else { 5000 / scale }.clamp(1, 100) as u8)
}

// ---- EXIF, which is built like a TIFF

struct Tiff<'a> {
    bytes: &'a mut Vec<u8>,
    big: bool,
}

/// Where the value of a field is, its type, and how many there are.
#[derive(Clone, Copy)]
struct Field {
    tag: u16,
    kind: u16,
    count: usize,
    at: usize,
}

impl Tiff<'_> {
    fn short(&self, at: usize) -> Option<u16> {
        let b = self.bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    }

    fn long(&self, at: usize) -> Option<u32> {
        let b = self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    fn number(&self, f: Field) -> Option<u32> {
        if f.kind == 3 { self.short(f.at).map(u32::from) } else { self.long(f.at) }
    }

    fn set(&mut self, f: Field, value: u32) {
        let (big, long) = (self.big, f.kind == 4);
        let Some(room) = self.bytes.get_mut(f.at..f.at + if long { 4 } else { 2 }) else { return };
        match (big, long) {
            (true, true) => room.copy_from_slice(&value.to_be_bytes()),
            (false, true) => room.copy_from_slice(&value.to_le_bytes()),
            (true, false) => room.copy_from_slice(&(value as u16).to_be_bytes()),
            (false, false) => room.copy_from_slice(&(value as u16).to_le_bytes()),
        }
    }

    /// The fields of one list, and where the place of the next list is noted.
    fn list(&self, at: usize) -> Option<(Vec<Field>, usize)> {
        let count = usize::from(self.short(at)?);
        let fields = (0..count).map_while(|i| {
            let from = at + 2 + i * 12;
            Some(Field { tag: self.short(from)?, kind: self.short(from + 2)?, count: self.long(from + 4)? as usize, at: from + 8 })
        });
        Some((fields.collect(), at + 2 + count * 12))
    }

    fn blank(&mut self, from: usize, length: usize) {
        let end = from.saturating_add(length).min(self.bytes.len());
        if let Some(part) = self.bytes.get_mut(from..end) {
            part.fill(0);
        }
    }
}

fn is_tiff(bytes: &[u8]) -> Option<bool> {
    match bytes.get(..4)? {
        b"MM\0*" => Some(true),
        b"II*\0" => Some(false),
        _ => None,
    }
}

fn lies(exif: &[u8]) -> Option<u16> {
    let big = is_tiff(exif)?;
    let tiff = Tiff { bytes: &mut exif.to_vec(), big };
    let (fields, _) = tiff.list(tiff.long(4)? as usize)?;
    let f = fields.into_iter().find(|f| f.tag == 0x112 && f.kind == 3)?;
    tiff.short(f.at).filter(|v| (1..=8).contains(v))
}

/// The same notes for the changed picture: it stands upright, has its new size, and no small picture of what it was.
fn renewed(mut bytes: Vec<u8>, (w, h): (u32, u32)) -> Vec<u8> {
    let Some(big) = is_tiff(&bytes) else { return vec![] };
    let mut tiff = Tiff { bytes: &mut bytes, big };
    let mut work = || -> Option<()> {
        let (fields, next) = tiff.list(tiff.long(4)? as usize)?;
        let mut all = fields.clone();
        if let Some(inner) = fields.iter().find(|f| f.tag == 0x8769) {
            all.extend(tiff.list(tiff.long(inner.at)? as usize).map(|l| l.0).unwrap_or_default());
        }
        for f in all {
            match f.tag {
                0x112 => tiff.set(f, 1),
                0x100 | 0xa002 => tiff.set(f, w),
                0x101 | 0xa003 => tiff.set(f, h),
                // What the maker of the camera notes, often with a picture inside.
                0x927c if f.count > 4 => {
                    let from = tiff.long(f.at)? as usize;
                    let end = from.saturating_add(f.count).min(tiff.bytes.len());
                    if let Some(note) = tiff.bytes.get(from..end)
                        && let (Some(first), Some(last)) = (memchr::memmem::find(note, b"\xff\xd8\xff"), memchr::memmem::rfind(note, b"\xff\xd9"))
                    {
                        tiff.blank(from + first, (last + 2).saturating_sub(first));
                    }
                }
                _ => {}
            }
        }
        // The second list is the small picture.
        let second = tiff.long(next)? as usize;
        if second != 0 && let Some((fields, end)) = tiff.list(second) {
            for (place, length) in [(0x201, 0x202), (0x111, 0x117)] {
                let find = |tag| fields.iter().find(|f| f.tag == tag).copied();
                if let (Some(place), Some(length)) = (find(place), find(length)) {
                    // In strips the places are a list of their own; they follow each other.
                    let first = |t: &Tiff, f: Field| if f.count > 1 && f.kind == 4 { t.long(t.long(f.at)? as usize) } else { t.number(f) };
                    if let (Some(at), Some(one)) = (first(&tiff, place), first(&tiff, length)) {
                        tiff.blank(at as usize, (one as usize).saturating_mul(place.count.max(1)));
                    }
                }
            }
            tiff.blank(second, end + 4 - second);
        }
        tiff.blank(next, 4);
        Some(())
    };
    let _ = work();
    // Whatever else looks like a whole picture.
    let mut at = 0;
    while let Some(found) = memchr::memmem::find(&bytes[at..], b"\xff\xd8\xff") {
        let from = at + found;
        let end = memchr::memmem::find(&bytes[from..], b"\xff\xd9").map_or(bytes.len(), |e| from + e + 2);
        bytes[from..end].fill(0);
        at = end;
    }
    bytes
}

/// How many pages a TIFF has, as far as two.
pub fn pages(file: &Path) -> usize {
    let count = || -> Option<usize> {
        let mut file = std::fs::File::open(file).ok()?;
        let mut head = [0; 8];
        file.read_exact(&mut head).ok()?;
        let big = is_tiff(&head)?;
        let long = |b: [u8; 4]| if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) };
        let first = u64::from(long(head[4..].try_into().ok()?));
        file.seek(SeekFrom::Start(first)).ok()?;
        let mut count = [0; 2];
        file.read_exact(&mut count).ok()?;
        let count = u64::from(if big { u16::from_be_bytes(count) } else { u16::from_le_bytes(count) });
        file.seek(SeekFrom::Start(first + 2 + count * 12)).ok()?;
        let mut next = [0; 4];
        file.read_exact(&mut next).ok()?;
        Some(if long(next) == 0 { 1 } else { 2 })
    };
    count().unwrap_or(1)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// EXIF with an orientation, a note of the maker that hides a picture, and a small picture.
    pub fn exif() -> Vec<u8> {
        let mut b = b"MM\0*\0\0\0\x08".to_vec();
        let field = |tag: u16, kind: u16, count: u32, value: u32| [&tag.to_be_bytes()[..], &kind.to_be_bytes(), &count.to_be_bytes(), &value.to_be_bytes()].concat();
        // 8: two fields, 34: the next list is at 80.
        b.extend(2u16.to_be_bytes());
        b.extend(field(0x112, 3, 1, 6 << 16));
        b.extend(field(0x8769, 4, 1, 38));
        b.extend(80u32.to_be_bytes());
        // 38: the inner list, 56 its end.
        b.extend(1u16.to_be_bytes());
        b.extend(field(0x927c, 7, 20, 56));
        b.extend([0; 4]);
        b.extend(b"note\xff\xd8\xffsecret one\xff\xd9.");
        b.resize(80, 0);
        // 80: the list of the small picture, which is at 110.
        b.extend(2u16.to_be_bytes());
        b.extend(field(0x201, 4, 1, 110));
        b.extend(field(0x202, 4, 1, 17));
        b.extend([0; 4]);
        b.extend(b"\xff\xd8\xffsecret two!\xff\xd9.");
        b
    }

    #[test]
    fn notes_without_the_old_picture() {
        let old = exif();
        assert_eq!(lies(&old), Some(6));
        let new = renewed(old.clone(), (7, 9));
        assert_eq!((new.len(), lies(&new)), (old.len(), Some(1)));
        assert!(old.windows(6).any(|w| w == b"secret") && !new.windows(6).any(|w| w == b"secret"));
        assert!(new.windows(4).any(|w| w == b"note"), "the rest of the note stays");
        for cut in 0..old.len() {
            renewed(old[..cut].to_vec(), (7, 9));
            // Every number can lie.
            let mut bad = old.clone();
            bad[cut] = 0xff;
            renewed(bad, (7, 9));
        }
    }

    #[test]
    fn captions_stay_without_their_picture() {
        let one = |id: u16, data: &[u8]| {
            let mut out = [&b"8BIM"[..], &id.to_be_bytes(), &[0, 0], &(data.len() as u32).to_be_bytes(), data].concat();
            out.resize(out.len().next_multiple_of(2), 0);
            out
        };
        let all = [one(0x404, b"by me"), one(0x40c, b"secret")].concat();
        assert_eq!(captions(&all), Some(one(0x404, b"by me")));
        for cut in 0..all.len() {
            captions(&all[..cut]);
        }
    }
}
