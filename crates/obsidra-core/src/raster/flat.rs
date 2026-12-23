//! The simple formats: rows of pixels with little around them.

use super::*;

/// The other origin, and rows that may be packed.
pub fn tga(file: &mut (impl Read + Seek), want: usize) -> Option<Raster> {
    let head: [u8; 18] = array(file)?;
    let (kind, bits) = (head[2], usize::from(head[16]));
    let (wide, high) = (le(&head, 12, 2)? as usize, le(&head, 14, 2)? as usize);
    let packed = kind & 8 != 0;
    let kind = kind & !8;
    let deep = bits.div_ceil(8);
    if !matches!((kind, bits), (1, 8) | (2, 15 | 16 | 24 | 32) | (3, 8 | 16)) || head[1] > 1 {
        return None;
    }
    skip(file, head[0].into())?;
    let (first, count, entry) = (le(&head, 3, 2)? as usize, le(&head, 5, 2)? as usize, usize::from(head[7]).div_ceil(8));
    let table = if head[1] == 1 { take(file, (count * entry) as u64)? } else { vec![] };
    let colour = |p: &[u8]| -> [u8; 4] {
        match p {
            [b, g, r, a] => [*r, *g, *b, *a],
            [b, g, r] => [*r, *g, *b, 255],
            [low, high] => {
                let v = u16::from_le_bytes([*low, *high]);
                [10, 5, 0].map(|s| ((v >> s & 31) * 255 / 31) as u8).into_iter().chain([255]).collect::<Vec<_>>().try_into().unwrap_or_default()
            }
            _ => [0, 0, 0, 255],
        }
    };
    let mut out = Shrink::new(wide, high, 4, want)?;
    let mut line = vec![0; wide * deep];
    let (mut row, mut run) = (vec![0; wide * 4], Run::default());
    // The fourth byte is only alpha when the file says so; else it often is 0 everywhere.
    let solid = head[17] & 15 == 0;
    let (from_right, from_above) = (head[17] & 16 != 0, head[17] & 32 != 0);
    for y in 0..high {
        // What is missing at the end stays empty.
        if !(if packed { run.fill(file, &mut line, deep) } else { file.read_exact(&mut line).is_ok() }) {
            if y == 0 {
                return None;
            }
            break;
        }
        for (p, o) in line.chunks_exact(deep).zip(row.as_chunks_mut::<4>().0) {
            *o = match (kind, p) {
                (1, [i]) => table.get((usize::from(*i)).wrapping_sub(first).wrapping_mul(entry)..).and_then(|t| t.get(..entry)).map_or([0, 0, 0, 255], colour),
                (3, [v]) => [*v, *v, *v, 255],
                (3, [v, a]) => [*v, *v, *v, *a],
                _ => colour(p),
            };
        }
        if solid {
            row.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        }
        if from_right {
            row.as_chunks_mut::<4>().0.reverse();
        }
        out.row(y, &row);
    }
    let made = out.done().plain();
    Some(if from_above { made } else { made.flipped() })
}

/// Repeats that may go on from one row into the next.
#[derive(Default)]
struct Run {
    left: usize,
    same: Option<[u8; 4]>,
}

impl Run {
    fn fill(&mut self, from: &mut impl Read, line: &mut [u8], deep: usize) -> bool {
        for p in line.chunks_exact_mut(deep) {
            if self.left == 0 {
                let Some([head]) = array(from) else { return false };
                self.left = usize::from(head & 127) + 1;
                self.same = None;
                if head & 128 != 0 {
                    let mut one = [0; 4];
                    if from.read_exact(&mut one[..deep]).is_err() {
                        return false;
                    }
                    self.same = Some(one);
                }
            }
            match self.same {
                Some(one) => p.copy_from_slice(&one[..deep]),
                None => if from.read_exact(p).is_err() { return false },
            }
            self.left -= 1;
        }
        true
    }
}

pub fn qoi(file: &mut impl Read, want: usize) -> Option<Raster> {
    let head: [u8; 14] = array(file)?;
    let (wide, high) = (be(&head, 4, 4)? as usize, be(&head, 8, 4)? as usize);
    let mut out = Shrink::new(wide, high, 4, want)?;
    let mut seen = [[0u8; 4]; 64];
    let mut now = [0, 0, 0, 255u8];
    let mut run = 0;
    let mut row = vec![0; wide * 4];
    'rows: for y in 0..high {
        for p in row.as_chunks_mut::<4>().0 {
            if run > 0 {
                run -= 1;
                *p = now;
                continue;
            }
            let Some([op]) = array(file) else { break 'rows };
            match op {
                0xfe => now[..3].copy_from_slice(&array::<3>(file)?),
                0xff => now = array(file)?,
                0..=0x3f => now = seen[usize::from(op)],
                0x40..=0x7f => [4, 2, 0].iter().zip(&mut now).for_each(|(s, v)| *v = v.wrapping_add(op >> s & 3).wrapping_sub(2)),
                0x80..=0xbf => {
                    let [more] = array(file)?;
                    let green = (op & 63).wrapping_sub(32);
                    now[1] = now[1].wrapping_add(green);
                    now[0] = now[0].wrapping_add(green).wrapping_add(more >> 4).wrapping_sub(8);
                    now[2] = now[2].wrapping_add(green).wrapping_add(more & 15).wrapping_sub(8);
                }
                _ => run = op & 63,
            }
            let [r, g, b, a] = now.map(usize::from);
            seen[(r * 3 + g * 5 + b * 7 + a * 11) % 64] = now;
            *p = now;
        }
        out.row(y, &row);
    }
    Some(if head[12] == 3 { out.done().plain() } else { out.done() })
}

pub fn farbfeld(file: &mut impl Read, want: usize) -> Option<Raster> {
    let head: [u8; 16] = array(file)?;
    let (wide, high) = (be(&head, 8, 4)? as usize, be(&head, 12, 4)? as usize);
    let mut out = Shrink::new(wide, high, 4, want)?;
    let mut line = vec![0; wide * 8];
    for y in 0..high {
        if fill(file, &mut line) < line.len() {
            break;
        }
        // The high half of each number is the eight bits a screen shows.
        let row: Vec<u8> = line.iter().step_by(2).copied().collect();
        out.row(y, &row);
    }
    Some(out.done())
}

/// PBM, PGM, PPM, PAM and the light of PFM.
pub fn pnm(file: &mut impl Read, want: usize) -> Option<Raster> {
    let [_, kind] = array(file)?;
    // One blank ends each word, and a comment ends its line.
    let mut word = || -> Option<String> {
        let mut out = String::new();
        loop {
            let [c] = array(file)?;
            match c {
                b'#' if out.is_empty() => while array::<1>(file)? != *b"\n" {},
                c if c.is_ascii_whitespace() => if !out.is_empty() { return Some(out) },
                c => out.push(c.into()),
            }
            if out.len() > 40 {
                return None;
            }
        }
    };
    let (mut wide, mut high, mut most) = (0, 0, 1f32);
    let mut deep: usize = if matches!(kind, b'3' | b'6' | b'F') { 3 } else { 1 };
    if kind == b'7' {
        loop {
            let name = word()?;
            match name.as_str() {
                "ENDHDR" => break,
                "WIDTH" => wide = word()?.parse().ok()?,
                "HEIGHT" => high = word()?.parse().ok()?,
                "DEPTH" => deep = word()?.parse().ok()?,
                "MAXVAL" => most = word()?.parse().ok()?,
                "TUPLTYPE" => _ = word()?,
                _ => return None,
            }
        }
    } else {
        (wide, high) = (word()?.parse().ok()?, word()?.parse().ok()?);
        if !matches!(kind, b'1' | b'4') {
            most = word()?.parse().ok()?;
        }
    }
    let float = matches!(kind, b'F' | b'f');
    if !(1..=4).contains(&deep) || !float && !(1.0..=65535.0).contains(&most) {
        return None;
    }
    let mut out = Shrink::new(wide, high, if deep.is_multiple_of(2) { 4 } else { 3 }, want)?;
    let light = float.then(Light::new);
    let wide_number = most > 255.0;
    let text = matches!(kind, b'1'..=b'3');
    let mut line = vec![0; match kind { b'4' => wide.div_ceil(8), _ if float => wide * deep * 4, _ => wide * deep * if wide_number { 2 } else { 1 } }];
    let mut values = vec![0u8; wide * deep];
    for y in 0..high {
        let fit = |v: f32| (v * 255.0 / most + 0.5).min(255.0) as u8;
        if text {
            let mut all = values.iter_mut();
            if !all.by_ref().all(|v| number(file, kind == b'1').map(|n| *v = if kind == b'1' { if n == 0 { 255 } else { 0 } } else { fit(n as f32) }).is_some()) {
                break;
            }
        } else {
            if fill(file, &mut line) < line.len() {
                break;
            }
            match &light {
                Some(light) => values.iter_mut().zip(line.as_chunks::<4>().0).for_each(|(v, b)| *v = light.of(if most < 0.0 { f32::from_le_bytes(*b) } else { f32::from_be_bytes(*b) })),
                None if kind == b'4' => values.iter_mut().enumerate().for_each(|(i, v)| *v = if line[i / 8] >> (7 - i % 8) & 1 == 0 { 255 } else { 0 }),
                None if wide_number => values.iter_mut().zip(line.as_chunks::<2>().0).for_each(|(v, b)| *v = fit(u16::from_be_bytes(*b).into())),
                None if most == 255.0 => values.copy_from_slice(&line),
                None => values.iter_mut().zip(&line).for_each(|(v, b)| *v = fit((*b).into())),
            }
        }
        let row: Vec<u8> = match deep {
            3 | 4 => values.clone(),
            1 => values.iter().flat_map(|v| [*v; 3]).collect(),
            _ => values.as_chunks::<2>().0.iter().flat_map(|[v, a]| [*v, *v, *v, *a]).collect(),
        };
        out.row(y, &row);
    }
    let made = out.done();
    // The one with light is stored from below.
    Some(if float { made.flipped() } else { made })
}

/// The next number written as text. In black and white each digit is one of its own.
fn number(from: &mut impl Read, single: bool) -> Option<u32> {
    let mut n = None;
    loop {
        match array(from) {
            Some([b'#']) => while array::<1>(from)? != *b"\n" {},
            Some([d @ b'0'..=b'9']) => {
                n = Some(n.unwrap_or(0u32).saturating_mul(10).saturating_add((d - b'0').into()));
                if single {
                    return n;
                }
            }
            Some(_) => if n.is_some() { return n },
            None => return n,
        }
    }
}

/// Radiance: light with one exponent for three colours.
pub fn hdr(file: &mut impl Read, want: usize) -> Option<Raster> {
    let mut line = || -> Option<String> {
        let mut out = vec![];
        loop {
            match array(file)? {
                [b'\n'] => return Some(String::from_utf8_lossy(&out).into_owned()),
                [c] => out.push(c),
            }
            if out.len() > 4096 {
                return None;
            }
        }
    };
    let mut known = 0;
    while !line()?.trim().is_empty() {
        known += 1;
        if known > 200 {
            return None;
        }
    }
    let size = line()?;
    let words: Vec<&str> = size.split_whitespace().collect();
    // Others lie on their side, and nobody writes them.
    let [down @ ("-Y" | "+Y"), high, across @ ("+X" | "-X"), wide] = words[..] else { return None };
    let (wide, high): (usize, usize) = (wide.parse().ok()?, high.parse().ok()?);
    let mut out = Shrink::new(wide, high, 3, want)?;
    let light = Light::new();
    let mut row = vec![[0u8; 4]; wide];
    let mut planes = vec![0u8; wide * 4];
    for y in 0..high {
        let Some(first) = array::<4>(file) else { break };
        if first[0] == 2 && first[1] == 2 && usize::from(first[2]) << 8 | usize::from(first[3]) == wide {
            // The new way: one channel after the other, each in runs.
            let mut at = 0;
            while at < planes.len() {
                let Some([n]) = array(file) else { return (y > 0).then(|| out.done()) };
                let (n, same) = if n > 128 { (usize::from(n - 128), true) } else { (usize::from(n), false) };
                let end = at + n;
                if n == 0 || end > planes.len() {
                    return None;
                }
                if same { planes[at..end].fill(array::<1>(file)?[0]) } else { file.read_exact(&mut planes[at..end]).ok()? }
                at = end;
            }
            row.iter_mut().enumerate().for_each(|(i, p)| *p = std::array::from_fn(|c| planes[c * wide + i]));
        } else {
            let (mut at, mut shift, mut next) = (0, 0, Some(first));
            while at < wide {
                let p = match next.take() { Some(p) => p, None => array(file)? };
                if p[..3] == [1, 1, 1] && at > 0 {
                    // The old way: the pixel before, so many times.
                    let n = usize::from(p[3]).checked_shl(shift)?.min(wide - at);
                    let last = row[at - 1];
                    row[at..at + n].fill(last);
                    at += n;
                    shift = (shift + 8).min(24);
                } else {
                    row[at] = p;
                    at += 1;
                    shift = 0;
                }
            }
        }
        if across == "-X" {
            row.reverse();
        }
        let line: Vec<u8> = row.iter().flat_map(|[r, g, b, e]| {
            let scale = if *e == 0 { 0.0 } else { (f32::from(*e) - 136.0).exp2() };
            [r, g, b].map(|v| light.of((f32::from(*v) + 0.5) * scale))
        }).collect();
        out.row(y, &line);
    }
    let made = out.done();
    Some(if down == "+Y" { made.flipped() } else { made })
}

/// The icons of a Mac: the largest one is a picture file of its own in all that were made since 2007.
pub fn icns(file: &mut (impl Read + Seek)) -> Option<Found> {
    let head: [u8; 8] = array(file)?;
    let end = be(&head, 4, 4)?;
    let (mut at, mut best, mut old) = (8, None::<(u64, u64, u64)>, None::<(usize, u64, u64)>);
    let mut masks = vec![];
    for _ in 0..200 {
        if at + 8 > end || go(file, at).is_none() {
            break;
        }
        let mut head = [0; 28];
        if fill(file, &mut head) < 8 {
            break;
        }
        let long = be(&head, 4, 4)?;
        if long < 8 {
            break;
        }
        if &head[8..16] == b"\x89PNG\r\n\x1a\n" {
            let side = be(&head, 24, 4)?;
            if best.is_none_or(|b| side > b.0) {
                best = Some((side, at + 8, long - 8));
            }
        }
        let side = match &head[..4] { b"is32" => 16, b"il32" => 32, b"ih32" => 48, b"it32" => 128, _ => 0 };
        if side > 0 && old.is_none_or(|o| side > o.0) {
            // The largest has four empty bytes first.
            let gap = if side == 128 { 4 } else { 0 };
            old = Some((side, at + 8 + gap, long.checked_sub(8 + gap)?));
        }
        let side = match &head[..4] { b"s8mk" => 16, b"l8mk" => 32, b"h8mk" => 48, b"t8mk" => 128, _ => 0 };
        if side > 0 {
            masks.push((side, at + 8));
        }
        at += long;
    }
    if let Some((_, from, long)) = best {
        go(file, from)?;
        return Some(Found::File { bytes: take(file, long)?, lies: 1, small: false });
    }
    let (side, from, long) = old?;
    go(file, from)?;
    let packed = take(file, long)?;
    let mut bytes = vec![255; side * side * 4];
    let mut at = 0;
    for channel in 0..3 {
        let mut to = 0;
        while to < side * side {
            let head = *packed.get(at)?;
            at += 1;
            let n = if head & 128 != 0 { usize::from(head) - 125 } else { usize::from(head) + 1 };
            for _ in 0..n.min(side * side - to) {
                bytes[to * 4 + channel] = *packed.get(at)?;
                to += 1;
                at += usize::from(head & 128 == 0);
            }
            at += usize::from(head & 128 != 0);
        }
    }
    if let Some((_, from)) = masks.iter().find(|m| m.0 == side) {
        go(file, *from)?;
        let mask = take(file, (side * side) as u64)?;
        bytes.iter_mut().skip(3).step_by(4).zip(mask).for_each(|(a, m)| *a = m);
    }
    Some(Found::Pixels(Raster { wide: side, high: side, deep: 4, bytes, full: (side, side) }))
}

/// Windows' icons and pointers: the largest of those inside, a PNG or rows of pixels from below with a mask behind them.
pub fn ico(file: &mut (impl Read + Seek)) -> Option<Found> {
    let head: [u8; 6] = array(file)?;
    let list = take(file, le(&head, 4, 2)?.min(256) * 16)?;
    // 0 stands for 256. Of the same size the one with more colours.
    let side = |e: &[u8]| (e[0].wrapping_sub(1), if head[2] == 1 { e[6] } else { 0 });
    let best = list.chunks_exact(16).max_by_key(|e| side(e))?;
    let (long, at) = (le(best, 8, 4)?, le(best, 12, 4)?);
    go(file, at)?;
    let bytes = take(file, long.min(4 << 20))?;
    if bytes.starts_with(b"\x89PNG") {
        return Some(Found::File { bytes, lies: 1, small: false });
    }
    let (start, wide, high, bits) = (le(&bytes, 0, 4)? as usize, le(&bytes, 4, 4)? as usize, le(&bytes, 8, 4)? as usize / 2, le(&bytes, 14, 2)? as usize);
    if !(1..=1024).contains(&wide) || !(1..=1024).contains(&high) || !matches!(bits, 1 | 4 | 8 | 24 | 32) || start > 1 << 16 || le(&bytes, 16, 4)? != 0 {
        return None;
    }
    let colours = if bits > 8 { 0 } else { Some(le(&bytes, 32, 4)? as usize).filter(|n| (1..=256).contains(n)).unwrap_or(1 << bits) };
    let (table, row, mask_row) = (bytes.get(start..start + colours * 4)?, (wide * bits).div_ceil(32) * 4, wide.div_ceil(32) * 4);
    let data = bytes.get(start + colours * 4..)?;
    let mask = data.get(row * high..);
    let mut out = vec![255; wide * high * 4];
    for (y, to) in out.chunks_exact_mut(wide * 4).rev().enumerate() {
        let line = data.get(y * row..(y + 1) * row)?;
        for (x, o) in to.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let p = if bits > 8 {
                &line[x * bits / 8..][..bits / 8]
            } else {
                let i = usize::from(line[x * bits / 8] >> (8 - bits - x * bits % 8)) & ((1 << bits) - 1);
                table.get(i * 4..i * 4 + 3)?
            };
            o[..3].copy_from_slice(&[p[2], p[1], p[0]]);
            let hidden = || mask.and_then(|m| m.get(y * mask_row + x / 8)).is_some_and(|b| b >> (7 - x % 8) & 1 == 1);
            o[3] = if bits == 32 { p[3] } else if hidden() { 0 } else { 255 };
        }
    }
    Some(Found::Pixels(Raster { wide, high, deep: 4, bytes: out, full: (wide, high) }.plain()))
}
