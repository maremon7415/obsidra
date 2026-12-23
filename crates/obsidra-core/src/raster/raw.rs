//! The files of cameras. Nearly all carry a finished JPEG of the photo in its full size, made by the camera itself.

use super::*;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug)]
pub(super) struct Jpeg {
    at: u64,
    long: u64,
    pub wide: usize,
    pub high: usize,
}

/// The one that is large enough for `want`, or the largest.
pub fn read(file: &mut (impl Read + Seek), want: usize) -> Option<Found> {
    let mut lies = 0;
    let mut found = known(file, &mut lies);
    // Cameras are many and their notes secret, so whatever looks like a JPEG counts when the usual places have none.
    if found.iter().all(|j| j.wide.max(j.high) < 1000) {
        found.extend(search(file, want));
    }
    found.sort_by_key(|j| j.wide * j.high);
    let best = found.iter().find(|j| j.wide.max(j.high) >= want).or(found.last())?;
    let small = best.wide.max(best.high) < 1000;
    go(file, best.at)?;
    let bytes = take(file, best.long)?;
    // What the JPEG says about itself counts more.
    let own = crate::picture::says_how_it_lies(&bytes);
    Some(Found::File { bytes, lies: if own { 0 } else { lies.max(1) }, small })
}

/// Whether there is a JPEG that a screen can show, not the packed light of the sensor.
pub(super) fn look(file: &mut (impl Read + Seek), at: u64, long: u64) -> Option<Jpeg> {
    go(file, at)?;
    if array(file)? != *b"\xff\xd8\xff" {
        return None;
    }
    go(file, at + 2)?;
    for _ in 0..200 {
        let [ff, mark, a, b] = array(file)?;
        let size = u64::from(u16::from_be_bytes([a, b]));
        match mark {
            _ if ff != 0xff || size < 2 => return None,
            0xc0..=0xc2 => {
                let [_, h1, h2, w1, w2] = array(file)?;
                let (wide, high) = (usize::from(u16::from_be_bytes([w1, w2])), usize::from(u16::from_be_bytes([h1, h2])));
                return (wide > 0 && high > 0).then_some(Jpeg { at, long, wide, high });
            }
            0xc3 | 0xc5..=0xcb | 0xcd..=0xcf | 0xda => return None,
            _ => skip(file, size - 2)?,
        }
    }
    None
}

/// In the places where the kinds of files have them.
fn known(file: &mut (impl Read + Seek), lies: &mut u16) -> Vec<Jpeg> {
    let mut out = vec![];
    let _ = (|| -> Option<()> {
        file.rewind().ok()?;
        let head: [u8; 100] = array(file)?;
        if head.starts_with(b"FUJIFILMCCD-RAW ") {
            let (at, long) = (be(&head, 84, 4)?, be(&head, 88, 4)?);
            out.extend(look(file, at, long));
        } else if &head[4..12] == b"ftypcrx " {
            boxes(file, lies, &mut out)?;
        } else if matches!(&head[..2], b"II" | b"MM") {
            tiff(file, 0, lies, &mut out)?;
        }
        Some(())
    })();
    out
}

/// Goes through all lists of a TIFF and those that hang below them.
fn tiff(file: &mut (impl Read + Seek), base: u64, lies: &mut u16, out: &mut Vec<Jpeg>) -> Option<()> {
    go(file, base)?;
    let head: [u8; 8] = array(file)?;
    let big = &head[..2] == b"MM";
    let number = |b: &[u8], at, n| if big { be(b, at, n) } else { le(b, at, n) };
    let mut todo = vec![number(&head, 4, 4)?];
    let mut seen = HashSet::new();
    while let Some(at) = todo.pop() {
        if at == 0 || !seen.insert(at) || seen.len() > 60 || go(file, base + at).is_none() {
            continue;
        }
        let Some(count) = array::<2>(file).and_then(|b| number(&b, 0, 2)) else { continue };
        let Some(list) = take(file, count.min(2000) * 12) else { continue };
        let next = array::<4>(file).and_then(|b| number(&b, 0, 4)).unwrap_or(0);
        let (mut from, mut long, mut strip, mut size, mut packing) = (0, 0, 0, 0, 0);
        let mut below = vec![];
        for entry in list.chunks_exact(12) {
            let (tag, kind, n) = (number(entry, 0, 2)?, number(entry, 2, 2)?, number(entry, 4, 4)?);
            let value = if kind == 3 { number(entry, 8, 2)? } else { number(entry, 8, 4)? };
            match tag {
                0x112 if seen.len() == 1 && (1..=8).contains(&value) => *lies = value as u16,
                0x103 => packing = value,
                0x111 if n == 1 => strip = value,
                0x117 if n == 1 => size = value,
                0x201 => from = value,
                0x202 => long = value,
                // Panasonic.
                0x2e if n > 1000 => out.extend(look(file, base + value, n)),
                0x14a | 0x8769 if n == 1 => below.push(value),
                0x14a if n <= 16 && go(file, base + value).is_some() => below.extend(take(file, n * 4)?.chunks_exact(4).filter_map(|b| number(b, 0, 4))),
                _ => {}
            }
        }
        if from > 0 && long > 0 {
            out.extend(look(file, base + from, long));
        }
        if strip > 0 && size > 0 && matches!(packing, 6 | 7 | 99) {
            out.extend(look(file, base + strip, size));
        }
        todo.push(next);
        todo.extend(below);
    }
    Some(())
}

/// Canon's newer files are boxes in boxes.
fn boxes(file: &mut (impl Read + Seek), lies: &mut u16, out: &mut Vec<Jpeg>) -> Option<()> {
    let end = file.seek(SeekFrom::End(0)).ok()?;
    let mut at = 0;
    let mut inside = vec![];
    for _ in 0..200 {
        while inside.last().is_some_and(|e| at >= *e) {
            inside.pop();
        }
        if at + 16 > end {
            break;
        }
        go(file, at)?;
        let head: [u8; 16] = array(file)?;
        let (mut long, mut gap) = (be(&head, 0, 4)?, 8);
        if long == 1 {
            (long, gap) = (be(&head, 8, 8)?, 16);
        }
        if long == 0 {
            long = end - at;
        }
        if long < gap || at.checked_add(long)? > end {
            break;
        }
        match &head[4..8] {
            // The large one is the first thing in the data.
            b"mdat" => {
                let from = at + gap;
                go(file, from)?;
                let start = take(file, (long - gap).min(1 << 16))?;
                if let Some(first) = memchr::memmem::find(&start, b"\xff\xd8\xff") {
                    let at = from + first as u64;
                    let found = look(file, at, long - gap - first as u64);
                    out.extend(found.map(|j| Jpeg { long: end_of(file, j.at, j.long), ..j }));
                }
                at += long;
            }
            b"moov" | b"trak" => {
                inside.push(at + long);
                at += gap;
            }
            b"uuid" => {
                inside.push(at + long);
                at += gap + 16;
                go(file, at)?;
                // The one with the preview counts its boxes first.
                if array::<8>(file).is_some_and(|b| b == [0, 0, 0, 0, 0, 0, 0, 1]) {
                    at += 8;
                }
            }
            b"CMT1" => {
                let _ = tiff(file, at + 8, lies, out);
                at += long;
            }
            b"PRVW" | b"THMB" => {
                go(file, at + 8)?;
                let start = take(file, long.min(64) - 8)?;
                if let Some(first) = memchr::memmem::find(&start, b"\xff\xd8\xff") {
                    let gap = 8 + first as u64;
                    out.extend(look(file, at + gap, long - gap));
                }
                at += long;
            }
            _ => at += long,
        }
    }
    Some(())
}

/// How long a JPEG is when nobody says it: up to its end mark.
fn end_of(file: &mut (impl Read + Seek), at: u64, most: u64) -> u64 {
    let most = most.min(INSIDE);
    let mut piece = vec![0; 1 << 18];
    let (mut done, mut last) = (0, 0u8);
    // After the lists at its beginning, which may hold a small JPEG with an end of its own.
    let start = data_of(file, at).unwrap_or(0);
    if go(file, at + start).is_none() {
        return most;
    }
    done += start;
    while done < most {
        let got = fill(file, &mut piece);
        if got == 0 {
            break;
        }
        if last == 0xff && piece[0] == 0xd9 {
            return done + 1;
        }
        if let Some(i) = memchr::memmem::find(&piece[..got], b"\xff\xd9") {
            return done + i as u64 + 2;
        }
        last = piece[got - 1];
        done += got as u64;
    }
    done.min(most)
}

/// How far the picture data is from the start.
fn data_of(file: &mut (impl Read + Seek), at: u64) -> Option<u64> {
    let mut on = 2;
    for _ in 0..500 {
        go(file, at + on)?;
        let [ff, mark, a, b] = array(file)?;
        let size = u64::from(u16::from_be_bytes([a, b]));
        if ff != 0xff || size < 2 {
            return None;
        }
        if mark == 0xda {
            return Some(on);
        }
        on += 2 + size;
    }
    None
}

/// Goes through the file for JPEGs, until one is large.
fn search(file: &mut (impl Read + Seek), want: usize) -> Vec<Jpeg> {
    const PIECE: usize = 1 << 20;
    /// Longer than any photo.
    const MOST: u64 = 400 << 20;
    let mut out: Vec<Jpeg> = vec![];
    let enough = want.clamp(1000, 3000);
    let mut at = 0;
    let mut piece = vec![0; PIECE + 2];
    while at < MOST && out.len() < 40 {
        if go(file, at).is_none() {
            break;
        }
        let got = fill(file, &mut piece);
        for i in memchr::memmem::find_iter(&piece[..got], b"\xff\xd8\xff") {
            let from = at + i as u64;
            if out.last().is_some_and(|j| from < j.at + j.long) {
                continue;
            }
            if let Some(j) = look(file, from, u64::MAX) {
                let long = end_of(file, from, INSIDE);
                out.push(Jpeg { long, ..j });
                if j.wide.max(j.high) >= enough {
                    return out;
                }
            }
        }
        if got < piece.len() {
            break;
        }
        at += PIECE as u64;
    }
    out
}
