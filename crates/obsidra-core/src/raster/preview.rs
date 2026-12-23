//! The small versions that cameras put into their JPEGs: one of 160 pixels, and in most a second one as large as a screen.
//! Reading them takes a few milliseconds where the photo itself takes a hundred.

use super::*;
use crate::picture::says_how_it_lies;

/// A small version of a photo.
pub struct Small {
    pub bytes: Vec<u8>,
    /// Which way up, as cameras count it, unless it says so itself: then 0.
    pub lies: u16,
    /// Of the photo as it lies in the file.
    pub full: (usize, usize),
    pub size: (usize, usize),
    /// Programs that change a photo leave these out, so it shows what the photo shows. The smallest one may be older.
    pub sure: bool,
}

/// The smallest with `want` pixels on its longer side, or the largest there is.
pub fn of(path: &Path, want: usize) -> Option<Small> {
    let mut file = BufReader::with_capacity(1 << 16, File::open(path).ok()?);
    let (mut full, mut lies, mut found) = (None, 1, vec![]);
    if array(&mut file)? != *b"\xff\xd8" {
        return None;
    }
    let mut at = 2;
    for _ in 0..100 {
        go(&mut file, at)?;
        let [ff, mark, a, b] = array(&mut file)?;
        let long = u64::from(u16::from_be_bytes([a, b]));
        match mark {
            _ if ff != 0xff || long < 2 => return None,
            0xda => break,
            0xe1 | 0xe2 => {
                let body = take(&mut file, long - 2)?;
                if let Some(tiff) = body.strip_prefix(b"Exif\0\0") {
                    if let Some((own, small)) = exif(tiff) {
                        lies = own;
                        found.extend(small.map(|(from, n)| (at + 10 + from, n, false)));
                    }
                } else if let Some(list) = body.strip_prefix(b"MPF\0") {
                    // Counted from the beginning of the list itself.
                    found.extend(several(list).into_iter().map(|(from, n)| (at + 8 + from, n, true)));
                }
            }
            0xc0..=0xc2 => {
                let [_, h1, h2, w1, w2] = array(&mut file)?;
                full = Some((usize::from(u16::from_be_bytes([w1, w2])), usize::from(u16::from_be_bytes([h1, h2]))));
            }
            _ => {}
        }
        at += 2 + long;
    }
    let full = full.filter(|f| f.0 > 0 && f.1 > 0)?;
    let mut known: Vec<_> = found.into_iter().filter_map(|(at, long, sure)| Some((size_of(&mut file, at)?, at, long, sure))).filter(|(s, ..)| s.0.max(s.1) < full.0.max(full.1)).collect();
    known.sort();
    let (size, at, long, sure) = *known.iter().find(|k| k.0.0.max(k.0.1) >= want).or(known.last())?;
    go(&mut file, at)?;
    let bytes = take(&mut file, long.min(32 << 20))?;
    let lies = if says_how_it_lies(&bytes) { 0 } else { lies };
    Some(Small { bytes, lies, full, size, sure })
}

fn size_of(file: &mut (impl Read + Seek), at: u64) -> Option<(usize, usize)> {
    raw::look(file, at, 0).map(|j| (j.wide, j.high))
}

type Place = (u64, u64);

/// Which way up, and where the small picture is in the second list.
fn exif(tiff: &[u8]) -> Option<(u16, Option<Place>)> {
    let big = tiff.starts_with(b"MM");
    let number = |at: usize, n| if big { be(tiff, at, n) } else { le(tiff, at, n) };
    let list = |at: usize| -> Option<(Vec<(u64, u64)>, usize)> {
        let n = number(at, 2)? as usize;
        let entries = (0..n.min(500)).map_while(|i| {
            let e = at + 2 + i * 12;
            Some((number(e, 2)?, number(e + 8, if number(e + 2, 2)? == 3 { 2 } else { 4 })?))
        });
        Some((entries.collect(), number(at + 2 + n * 12, 4).unwrap_or(0) as usize))
    };
    let (first, next) = list(number(4, 4)? as usize)?;
    let get = |all: &[(u64, u64)], tag| all.iter().find(|e| e.0 == tag).map(|e| e.1);
    let lies = get(&first, 0x112).filter(|v| (1..=8).contains(v)).unwrap_or(1) as u16;
    let small = (next > 0).then(|| list(next)).flatten().and_then(|(second, _)| Some((get(&second, 0x201)?, get(&second, 0x202)?)));
    Some((lies, small.filter(|s| s.1 > 100)))
}

impl Small {
    /// The part of it that is the photo, as left, top, width and height: small pictures all have the same shape, with
    /// black around photos of another.
    pub fn inside(&self) -> (usize, usize, usize, usize) {
        let ((w, h), (wide, high)) = (self.size, self.full);
        let (cw, ch) = if w * high * 50 > h * wide * 51 { ((h * wide + high / 2) / high, h) } else if w * high * 51 < h * wide * 50 { (w, (w * high + wide / 2) / wide) } else { (w, h) };
        // On its side it is another picture altogether.
        if cw < w / 2 || ch < h / 2 { (0, 0, w, h) } else { ((w - cw) / 2, (h - ch) / 2, cw.max(1), ch.max(1)) }
    }
}

/// The list of further pictures behind the first one.
fn several(list: &[u8]) -> Vec<Place> {
    let big = list.starts_with(b"MM");
    let number = |at: usize, n| if big { be(list, at, n) } else { le(list, at, n) };
    let read = || -> Option<Vec<Place>> {
        let at = number(4, 4)? as usize;
        let entries = (0..number(at, 2)?.min(100) as usize).find_map(|i| {
            let e = at + 2 + i * 12;
            (number(e, 2)? == 0xb002).then(|| Some((number(e + 4, 4)?, number(e + 8, 4)?))).flatten()
        })?;
        let (long, from) = (entries.0.min(16 * 20), entries.1 as usize);
        // The first one is the photo itself. Only previews count: others are the second eye or another moment.
        Some((1..long as usize / 16).filter_map(|i| {
            let e = from + i * 16;
            let kind = number(e, 4)? & 0xff_ffff;
            matches!(kind, 0x01_0001 | 0x01_0002).then_some((number(e + 8, 4)?, number(e + 4, 4)?))
        }).filter(|p| p.0 > 0 && p.1 > 1000).collect())
    };
    read().unwrap_or_default()
}
