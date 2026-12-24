//! OpenEXR: the light of rendered pictures. Lines and tiles, one or several parts, packed in the ways that keep every
//! number (RLE, ZIP, PIZ) and PXR24.
// shortcut: B44 and DWA, which lose a little, are left to ImageMagick.

use super::*;
use rayon::prelude::*;

#[derive(Clone, Copy)]
struct Channel {
    /// 0 whole numbers, 1 half, 2 float.
    kind: u32,
    step: (usize, usize),
}

impl Channel {
    fn bytes(self) -> usize {
        if self.kind == 1 { 2 } else { 4 }
    }
}

#[derive(Default)]
struct Part {
    channels: Vec<Channel>,
    names: Vec<String>,
    packing: u8,
    data: [i32; 4],
    display: [i32; 4],
    tile: Option<(usize, usize)>,
    kind: String,
    chunks: usize,
}

impl Part {
    fn size(&self) -> Option<(usize, usize)> {
        let side = |from: i32, to: i32| usize::try_from(i64::from(to) - i64::from(from) + 1).ok().filter(|n| (1..=SIDE).contains(n));
        Some((side(self.data[0], self.data[2])?, side(self.data[1], self.data[3])?))
    }

    fn lines(&self) -> usize {
        match self.packing { 0..=2 => 1, 3 | 5 => 16, 4 => 32, _ => 0 }
    }

    /// Red, green, blue and alpha, or one for all three.
    fn picture(&self) -> Option<[Option<usize>; 4]> {
        let find = |name: &str| self.names.iter().position(|n| n == name);
        let mut prefixes: Vec<&str> = self.names.iter().filter_map(|n| n.strip_suffix('R').filter(|p| p.is_empty() || p.ends_with('.'))).collect();
        // The finished picture before the parts it was made of.
        prefixes.sort_by_key(|p| (!p.is_empty(), !p.to_lowercase().contains("combined") && !p.to_lowercase().contains("beauty") && !p.to_lowercase().contains("rgba")));
        for p in prefixes {
            let all = ["R", "G", "B", "A"].map(|c| find(&format!("{p}{c}")));
            if all[1].is_some() && all[2].is_some() {
                return Some(all);
            }
        }
        let one = find("Y").or_else(|| self.names.iter().position(|n| n.ends_with(".Y"))).or_else(|| find("Z")).or(if self.names.is_empty() { None } else { Some(0) })?;
        Some([Some(one), Some(one), Some(one), find("A").filter(|a| *a != one)])
    }
}

fn word(file: &mut impl Read) -> Option<String> {
    let mut out = vec![];
    loop {
        match array(file)? {
            [0] => return Some(String::from_utf8_lossy(&out).into_owned()),
            [c] => out.push(c),
        }
        if out.len() > 255 {
            return None;
        }
    }
}

fn number(file: &mut impl Read) -> Option<u32> {
    array(file).map(u32::from_le_bytes)
}

/// None as a part when there are no more.
fn part(file: &mut (impl Read + Seek)) -> Option<Option<Part>> {
    let mut part = Part::default();
    let mut any = false;
    loop {
        let name = word(file)?;
        if name.is_empty() {
            return Some(any.then_some(part));
        }
        any = true;
        let _kind = word(file)?;
        let long = u64::from(number(file)?);
        let at = file.stream_position().ok()?;
        let area = |file: &mut _| -> Option<[i32; 4]> { Some([number(file)? as i32, number(file)? as i32, number(file)? as i32, number(file)? as i32]) };
        match name.as_str() {
            "channels" => loop {
                let name = word(file)?;
                if name.is_empty() || part.channels.len() > 1000 {
                    break;
                }
                let kind = number(file)?;
                number(file)?;
                let step = (number(file)? as usize, number(file)? as usize);
                if kind > 2 || step.0 == 0 || step.1 == 0 {
                    return None;
                }
                part.names.push(name);
                part.channels.push(Channel { kind, step });
            },
            "compression" => [part.packing] = array(file)?,
            "dataWindow" => part.data = area(file)?,
            "displayWindow" => part.display = area(file)?,
            "tiles" => part.tile = Some((number(file)? as usize, number(file)? as usize)),
            "type" => part.kind = String::from_utf8_lossy(&take(file, long.min(64))?).into_owned(),
            "chunkCount" => part.chunks = number(file)? as usize,
            _ => {}
        }
        go(file, at.checked_add(long)?)?;
    }
}

/// A block of pixels that is still packed.
struct Block {
    x: usize,
    y: usize,
    wide: usize,
    high: usize,
    bytes: Vec<u8>,
}

pub fn read(file: &mut (impl Read + Seek), want: usize) -> Option<Raster> {
    let start: [u8; 8] = array(file)?;
    let flags = le(&start, 4, 4)?;
    let several = flags & 0x1000 != 0;
    let mut parts = vec![];
    while let Some(p) = part(file)? {
        parts.push(p);
        if !several || parts.len() > 200 {
            break;
        }
    }
    let good = |p: &Part| !p.kind.starts_with("deep") && p.lines() > 0 && p.size().is_some() && p.picture().is_some();
    let which = parts.iter().position(|p| good(p) && p.names.iter().any(|n| n == "R" || n.ends_with(".R"))).or_else(|| parts.iter().position(good))?;
    let count = |p: &Part| -> Option<usize> {
        let (w, h) = p.size()?;
        Some(match p.tile {
            Some((tw, th)) if tw > 0 && th > 0 => w.div_ceil(tw) * h.div_ceil(th),
            _ => h.div_ceil(p.lines().max(1)),
        })
    };
    let before: usize = if several { parts[..which].iter().map(|p| p.chunks).sum() } else { 0 };
    skip(file, before as u64 * 8)?;
    let part = &parts[which];
    let ((wide, high), tile) = (part.size()?, part.tile.filter(|_| several && part.kind.starts_with("tiled") || flags & 0x200 != 0));
    if tile.is_some_and(|t| t.0 == 0 || t.1 == 0) {
        return None;
    }
    let (across, lines) = tile.map_or((1, part.lines()), |(w, h)| (wide.div_ceil(w), h));
    let offsets: Vec<u64> = take(file, count(part)? as u64 * 8)?.as_chunks::<8>().0.iter().map(|b| u64::from_le_bytes(*b)).collect();
    let picture = part.picture()?;
    let light = Light::new();

    // What is to be seen may be larger or smaller than what is stored.
    let shown = Part { data: part.display, ..Part::default() }.size().unwrap_or((wide, high));
    let (left, top) = (i64::from(part.data[0]) - i64::from(part.display[0]), i64::from(part.data[1]) - i64::from(part.display[1]));
    let mut out = Shrink::new(shown.0, shown.1, 4, want)?;
    let mut row = vec![0u8; shown.0 * 4];
    let mut next = 0;
    let threads = rayon::current_num_threads().max(1);
    // So many rows of blocks at once that all processors have work.
    let batch = (threads * 2).div_ceil(across).max(1);
    // Several gigabytes are no picture. What is stored of each pixel, and what is made of it:
    let deep = part.channels.iter().map(|c| c.bytes()).sum::<usize>() + 4;
    let band = wide.checked_mul(lines.min(high)).filter(|b| *b <= MOST)? * deep;
    let batch = batch.min((1 << 30) / band.max(1)).max(1);
    let bands: Vec<usize> = (0..high.div_ceil(lines)).collect();
    let mut some = false;
    for bands in bands.chunks(batch) {
        let mut blocks = vec![];
        for band in bands {
            for i in 0..across {
                blocks.push(block(file, *offsets.get(band * across + i)?, several, tile, (wide, high), (lines, deep), (i, *band)).filter(|b| b.bytes.len() <= 256 << 20));
            }
        }
        let made: Vec<Option<Vec<u8>>> = blocks.par_iter().map(|b| b.as_ref().and_then(|b| colours(part, b, &picture, &light))).collect();
        some |= made.iter().any(Option::is_some);
        for (k, band) in bands.iter().enumerate() {
            for y in band * lines..((band + 1) * lines).min(high) {
                let to = top + y as i64;
                if to < 0 || to >= shown.1 as i64 {
                    continue;
                }
                row.fill(0);
                for i in 0..across {
                    let (Some(b), Some(pixels)) = (&blocks[k * across + i], &made[k * across + i]) else { continue };
                    let from = &pixels[(y - b.y) * b.wide * 4..][..b.wide * 4];
                    let x = left + b.x as i64;
                    let cut = usize::try_from(-x).unwrap_or(0).min(b.wide);
                    let at = usize::try_from(x).unwrap_or(0).min(shown.0);
                    let n = (b.wide - cut).min(shown.0 - at);
                    row[at * 4..(at + n) * 4].copy_from_slice(&from[cut * 4..(cut + n) * 4]);
                }
                // The rows above the stored ones are empty.
                let to = to as usize;
                if to > next {
                    out.blank(next, to);
                }
                out.row(to, &row);
                next = to + 1;
            }
        }
    }
    out.blank(next, shown.1);
    let made = out.done();
    some.then(|| if picture[3].is_some() { made.plain() } else { opaque(made) })
}

fn opaque(r: Raster) -> Raster {
    let bytes = r.bytes.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    Raster { bytes, deep: 3, ..r }
}

fn block(file: &mut (impl Read + Seek), at: u64, several: bool, tile: Option<(usize, usize)>, (wide, high): (usize, usize), (lines, deep): (usize, usize), (i, band): (usize, usize)) -> Option<Block> {
    go(file, at)?;
    skip(file, if several { 4 } else { 0 } + if tile.is_some() { 16 } else { 4 })?;
    let long = u64::from(number(file)?);
    let (x, y) = (tile.map_or(0, |t| i * t.0), band * lines);
    let (wide, high) = (tile.map_or(wide, |t| t.0.min(wide - x)), lines.min(high - y));
    // Packed is never much larger than plain, and many blocks can name the same bytes.
    let bytes = take(file, Some(long).filter(|l| *l <= (wide * high * deep * 2 + 4096) as u64)?)?;
    Some(Block { x, y, wide, high, bytes })
}

/// The pixels of a block as a screen shows them.
fn colours(part: &Part, b: &Block, picture: &[Option<usize>; 4], light: &Light) -> Option<Vec<u8>> {
    // How many numbers a channel has in a row: some have fewer than others.
    let across = |c: &Channel| b.wide.div_ceil(c.step.0);
    let has = |c: &Channel, y: usize| (y as i64 + i64::from(part.data[1])).rem_euclid(c.step.1 as i64) == 0;
    let whole: usize = (0..b.high).map(|y| part.channels.iter().filter(|c| has(c, b.y + y)).map(|c| across(c) * c.bytes()).sum::<usize>()).sum();
    if whole > 512 << 20 {
        return None;
    }
    let bytes = if b.bytes.len() >= whole {
        b.bytes.clone()
    } else {
        match part.packing {
            1 => sorted(runs(&b.bytes, whole)?),
            2 | 3 => sorted(inflate(&b.bytes, whole)?),
            4 => piz(&b.bytes, whole, &part.channels, b, &across)?,
            5 => pxr(&inflate(&b.bytes, whole)?, whole, part, b, &across, &has)?,
            _ => return None,
        }
    };
    if bytes.len() < whole {
        return None;
    }
    let mut out = vec![0u8; b.wide * b.high * 4];
    let mut lines = vec![vec![0f32; b.wide]; 4];
    let mut at = 0;
    for (y, to) in out.chunks_exact_mut(b.wide * 4).enumerate() {
        for (i, c) in part.channels.iter().enumerate() {
            if !has(c, b.y + y) {
                continue;
            }
            let long = across(c) * c.bytes();
            let from = &bytes[at..at + long];
            at += long;
            for (k, _) in picture.iter().enumerate().filter(|p| *p.1 == Some(i)) {
                let one = |x: usize| {
                    let p = &from[x / c.step.0 * c.bytes()..];
                    match c.kind {
                        1 => half(u16::from_le_bytes([p[0], p[1]])),
                        2 => f32::from_le_bytes([p[0], p[1], p[2], p[3]]),
                        _ => u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as f32,
                    }
                };
                lines[k].iter_mut().enumerate().for_each(|(x, v)| *v = one(x));
            }
        }
        for (x, o) in to.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let a = if picture[3].is_some() { lines[3][x].clamp(0.0, 1.0) } else { 1.0 };
            // The light is multiplied by alpha; where there is light without anything it stays.
            let by = if a > 0.0 && a < 1.0 { 1.0 / a } else { 1.0 };
            *o = [light.of(lines[0][x] * by), light.of(lines[1][x] * by), light.of(lines[2][x] * by), (a * 255.0 + 0.5) as u8];
        }
    }
    Some(out)
}

fn inflate(bytes: &[u8], whole: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(whole.min(bytes.len() * 8));
    flate2::read::ZlibDecoder::new(bytes).take(whole as u64).read_to_end(&mut out).ok()?;
    Some(out)
}

fn runs(bytes: &[u8], whole: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(whole.min(bytes.len() * 128));
    let mut at = 0;
    while at < bytes.len() && out.len() < whole {
        let n = bytes[at] as i8;
        at += 1;
        if n < 0 {
            let n = usize::from(n.unsigned_abs());
            out.extend_from_slice(bytes.get(at..at + n)?);
            at += n;
        } else {
            out.extend(std::iter::repeat_n(*bytes.get(at)?, n as usize + 1));
            at += 1;
        }
    }
    Some(out)
}

/// Undoes the differences, and puts the two halves of the bytes between each other again.
fn sorted(mut bytes: Vec<u8>) -> Vec<u8> {
    for i in 1..bytes.len() {
        bytes[i] = bytes[i].wrapping_add(bytes[i - 1]).wrapping_sub(128);
    }
    let (first, second) = bytes.split_at(bytes.len().div_ceil(2));
    let mut out = Vec::with_capacity(bytes.len());
    for (i, a) in first.iter().enumerate() {
        out.push(*a);
        out.extend(second.get(i));
    }
    out
}

fn pxr(bytes: &[u8], whole: usize, part: &Part, b: &Block, across: &dyn Fn(&Channel) -> usize, has: &dyn Fn(&Channel, usize) -> bool) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(whole);
    let mut at = 0;
    for y in 0..b.high {
        for c in part.channels.iter().filter(|c| has(c, b.y + y)) {
            let n = across(c);
            let planes = [4, 2, 3][c.kind as usize];
            let from = bytes.get(at..at + n * planes)?;
            at += n * planes;
            let mut value = 0u32;
            for i in 0..n {
                let more = (0..planes).fold(0u32, |all, p| all << 8 | u32::from(from[p * n + i]));
                value = value.wrapping_add(if c.kind == 2 { more << 8 } else { more });
                if c.kind == 1 { out.extend((value as u16).to_le_bytes()) } else { out.extend(value.to_le_bytes()) }
            }
        }
    }
    Some(out)
}

// ---- PIZ: numbers that are used, waves of them, and Huffman's codes

fn piz(bytes: &[u8], whole: usize, channels: &[Channel], b: &Block, across: &dyn Fn(&Channel) -> usize) -> Option<Vec<u8>> {
    // All its files have as many numbers in every channel.
    if channels.iter().any(|c| c.step != (1, 1)) {
        return None;
    }
    let (least, most) = (le(bytes, 0, 2)? as usize, le(bytes, 2, 2)? as usize);
    let mut at = 4;
    let mut used = vec![0u8; 8192];
    if least <= most {
        let map = bytes.get(at..at + most - least + 1)?;
        used.get_mut(least..=most)?.copy_from_slice(map);
        at += map.len();
    }
    let table: Vec<u16> = (0..=u16::MAX).filter(|i| *i == 0 || used[usize::from(*i >> 3)] >> (i & 7) & 1 == 1).collect();
    let long = le(bytes, at, 4)? as usize;
    let mut all = codes(bytes.get(at + 4..(at + 4).checked_add(long)?)?, whole / 2)?;
    let mut from = 0;
    for c in channels {
        let (w, size) = (across(c), c.bytes() / 2);
        let end = from + w * size * b.high;
        let own = all.get_mut(from..end)?;
        (0..size).for_each(|j| waves(&mut own[j..], (w, b.high), (size, w * size), table.len() - 1));
        from = end;
    }
    all.iter_mut().for_each(|v| *v = table.get(usize::from(*v)).copied().unwrap_or(0));
    // One channel after the other becomes one row after the other.
    let mut out = Vec::with_capacity(whole);
    for y in 0..b.high {
        let mut from = 0;
        for c in channels {
            let row = across(c) * c.bytes() / 2;
            out.extend(all[from + y * row..][..row].iter().flat_map(|v| v.to_le_bytes()));
            from += row * b.high;
        }
    }
    Some(out)
}

fn waves(v: &mut [u16], (nx, ny): (usize, usize), (ox, oy): (usize, usize), most: usize) {
    let small = most < 1 << 14;
    let pair = |a: u16, b: u16| -> (u16, u16) {
        if small {
            let (low, high) = (i32::from(a as i16), i32::from(b as i16));
            let first = low + (high & 1) + (high >> 1);
            (first as u16, (first - high) as u16)
        } else {
            let second = a.wrapping_sub(b >> 1);
            (b.wrapping_add(second).wrapping_sub(0x8000), second)
        }
    };
    let least = nx.min(ny);
    if least < 2 {
        return;
    }
    let mut p2 = 1usize << least.ilog2();
    let mut p = p2 >> 1;
    while p >= 1 {
        let mut y = 0;
        while y + p2 <= ny {
            let mut x = 0;
            while x + p2 <= nx {
                let a = y * oy + x * ox;
                let (b, c, d) = (a + p * ox, a + p * oy, a + p * oy + p * ox);
                let (i00, i10) = pair(v[a], v[c]);
                let (i01, i11) = pair(v[b], v[d]);
                (v[a], v[b]) = pair(i00, i01);
                (v[c], v[d]) = pair(i10, i11);
                x += p2;
            }
            if nx & p != 0 {
                let a = y * oy + x * ox;
                (v[a], v[a + p * oy]) = pair(v[a], v[a + p * oy]);
            }
            y += p2;
        }
        if ny & p != 0 {
            let mut x = 0;
            while x + p2 <= nx {
                let a = y * oy + x * ox;
                (v[a], v[a + p * ox]) = pair(v[a], v[a + p * ox]);
                x += p2;
            }
        }
        p2 = p;
        p >>= 1;
    }
}

/// Bits from the left.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    held: u128,
    have: u32,
}

impl Bits<'_> {
    /// The next so many, without going on. Behind the end there are zeros.
    fn see(&mut self, n: u32) -> u64 {
        while self.have < n {
            self.held = self.held << 8 | u128::from(self.bytes.get(self.at).copied().unwrap_or(0));
            self.at += 1;
            self.have += 8;
        }
        (self.held >> (self.have - n)) as u64 & ((1 << n) - 1)
    }

    fn take(&mut self, n: u32) -> u64 {
        let v = self.see(n);
        self.have -= n;
        v
    }
}

fn codes(bytes: &[u8], count: usize) -> Option<Vec<u16>> {
    const SHORT: u32 = 12;
    let (first, last) = (le(bytes, 0, 4)? as usize, le(bytes, 4, 4)? as usize);
    if first > 65536 || last > 65536 || first > last {
        return if count == 0 { Some(vec![]) } else { None };
    }
    // How long the code of each number is.
    let mut bits = Bits { bytes: bytes.get(20..)?, at: 0, held: 0, have: 0 };
    let mut long = vec![0u8; 65537];
    let mut i = first;
    while i <= last {
        match bits.take(6) {
            63 => i += bits.take(8) as usize + 6,
            n @ 59.. => i += n as usize - 57,
            n => {
                long[i] = n as u8;
                i += 1;
            }
        }
        if bits.at > bits.bytes.len() + 16 {
            return None;
        }
    }
    let start = bits.at - (bits.have / 8) as usize;
    // The codes follow from their lengths, the longest first.
    let mut many = [0u64; 59];
    long.iter().for_each(|l| many[usize::from(*l)] += 1);
    let mut from = [0u64; 59];
    let mut code = 0u64;
    for l in (1..59).rev() {
        from[l] = code;
        code = (code + many[l]) >> 1;
    }
    let mut of: Vec<Vec<u32>> = vec![vec![]; 59];
    long.iter().enumerate().filter(|(_, l)| **l > 0).for_each(|(i, l)| of[usize::from(*l)].push(i as u32));
    let mut quick = vec![(0u32, 0u8); 1 << SHORT];
    for l in 1..=SHORT {
        for (k, symbol) in of[l as usize].iter().enumerate() {
            let code = (from[l as usize] + k as u64) << (SHORT - l);
            quick.get_mut(code as usize..(code + (1 << (SHORT - l))) as usize)?.fill((*symbol, l as u8));
        }
    }
    let data = bits.bytes.get(start..)?;
    let mut bits = Bits { bytes: data, at: 0, held: 0, have: 0 };
    let mut out: Vec<u16> = Vec::with_capacity(count.min(data.len() * 64));
    while out.len() < count {
        // Damaged: it goes on behind the end.
        if bits.at > data.len() + 16 {
            return None;
        }
        let (mut symbol, l) = quick[bits.see(SHORT) as usize];
        if l > 0 {
            bits.have -= u32::from(l);
        } else {
            let mut found = None;
            for l in SHORT + 1..59 {
                let code = bits.see(l);
                if let Some(s) = code.checked_sub(from[l as usize]).and_then(|k| of[l as usize].get(k as usize)) {
                    found = Some(*s);
                    bits.have -= l;
                    break;
                }
            }
            symbol = found?;
        }
        if symbol as usize == last {
            // The one before, so many times.
            let n = (bits.take(8) as usize).min(count - out.len());
            let one = *out.last()?;
            out.extend(std::iter::repeat_n(one, n));
        } else {
            out.push(symbol as u16);
        }
    }
    Some(out)
}
