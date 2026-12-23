//! Photoshop's PSD and the larger PSB: the finished picture that is saved beside the layers, and the names of those.

use super::*;

struct Head {
    /// PSB counts in larger numbers.
    big: bool,
    channels: usize,
    wide: usize,
    high: usize,
    bits: usize,
    mode: usize,
    palette: Vec<u8>,
    icc: Option<Vec<u8>>,
    /// Where a small JPEG is, and how long.
    small: Option<(u64, u64)>,
    /// The program did not save the finished picture.
    empty: bool,
    layers: u64,
    /// How long the part with the layers is.
    long: u64,
}

fn head(file: &mut (impl Read + Seek)) -> Option<Head> {
    let head: [u8; 26] = array(file)?;
    let version = be(&head, 4, 2)?;
    if &head[..4] != b"8BPS" || !matches!(version, 1 | 2) {
        return None;
    }
    let number = |at, n| be(&head, at, n).map(|v| v as usize);
    let palette = be32(file)?;
    let palette = if palette == 768 { take(file, palette)? } else { skip(file, palette).map(|_| vec![])? };
    let resources = be32(file)?;
    let end = file.stream_position().ok()?.checked_add(resources)?;
    let (mut icc, mut small, mut empty) = (None, None, false);
    while file.stream_position().ok()? + 12 <= end {
        let start: [u8; 6] = array(file)?;
        let [name] = array(file)?;
        // A name and its length together fill pairs of bytes, and so do the contents.
        skip(file, u64::from(name) + u64::from(name & 1 == 0))?;
        let long = be32(file)?;
        let at = file.stream_position().ok()?;
        if at.checked_add(long)? > end {
            break;
        }
        match be(&start, 4, 2)? {
            1036 if long > 28 => small = Some((at + 28, long - 28)),
            1039 if long < 8 << 20 => icc = Some(take(file, long)?),
            1057 if long > 4 => empty = array::<5>(file)?[4] == 0,
            _ => {}
        }
        go(file, at + long + (long & 1))?;
    }
    go(file, end)?;
    let big = version == 2;
    let long = if big { u64::from_be_bytes(array(file)?) } else { be32(file)? };
    Some(Head { big, channels: number(12, 2)?, high: number(14, 4)?, wide: number(18, 4)?, bits: number(22, 2)?, mode: number(24, 2)?, palette, icc, small, empty, layers: file.stream_position().ok()?, long })
}

pub fn read(file: &mut (impl Read + Seek), want: usize) -> Option<Found> {
    let head = head(file)?;
    let whole = file.seek(SeekFrom::End(0)).ok()?;
    let small = |file: &mut _| -> Option<Found> {
        let (at, long) = head.small?;
        go(file, at)?;
        Some(Found::File { bytes: take(file, long)?, lies: 1, small: true })
    };
    // A small one is enough for a small picture.
    if want <= 160 || head.empty {
        let found = small(file);
        if found.is_some() {
            return found;
        }
    }
    pixels(file, &head, want, whole).map(Found::Pixels).or_else(|| small(file))
}

fn pixels(file: &mut (impl Read + Seek), head: &Head, want: usize, whole: u64) -> Option<Raster> {
    // Fewer layers than none: the first channel after the colours is what shows through.
    go(file, head.layers)?;
    let mut clear = false;
    if head.long > if head.big { 10 } else { 6 } {
        skip(file, if head.big { 8 } else { 4 })?;
        clear = i16::from_be_bytes(array(file)?) < 0;
    }
    go(file, head.layers.checked_add(head.long)?)?;
    let way = be16(file)?;
    let own = match head.mode { 0 | 1 | 2 | 8 => 1, 3 | 9 => 3, 4 => 4, _ => 1 };
    if head.channels < own || head.channels > 60 || head.high > SIDE || head.wide > SIDE || !matches!(head.bits, 1 | 8 | 16 | 32) {
        return None;
    }
    let clear = clear && head.channels > own;
    let used = own + usize::from(clear);
    let bytes = head.bits.div_ceil(8);
    let row = if head.bits == 1 { head.wide.div_ceil(8) } else { head.wide * bytes };
    // The table of a packed file, or all of a plain one, has to fit into it.
    let least = if way == 0 { row } else { 2 } as u64 * head.high as u64 * head.channels as u64;
    if way < 2 && least > whole {
        return None;
    }
    let mut out = Shrink::new(head.wide, head.high, used, want)?;
    let light = (head.bits == 32).then(Light::new);
    let mut lengths = vec![];
    if way == 1 {
        let one = if head.big { 4 } else { 2 };
        lengths = take(file, (head.high * head.channels * one) as u64)?.chunks_exact(one).map(|c| be(c, 0, one).unwrap_or(0) as usize).collect();
    }
    let mut packed: Box<dyn Read> = match way {
        2 | 3 => Box::new(flate2::read::ZlibDecoder::new(&mut *file)),
        _ => Box::new(&mut *file),
    };
    let (mut line, mut squeezed) = (vec![0u8; row], vec![]);
    'all: for channel in 0..used {
        for y in 0..head.high {
            if way == 1 {
                let long = lengths[channel * head.high + y];
                // The worst that this way of packing can do is a little longer than the row.
                if long > row * 2 + 16 {
                    return None;
                }
                squeezed.resize(long, 0);
                let got = fill(&mut packed, &mut squeezed);
                unpack(&squeezed[..got], &mut line);
                if got < long {
                    break 'all;
                }
            } else {
                if fill(&mut packed, &mut line) < row {
                    if channel == 0 && y == 0 {
                        return None;
                    }
                    break 'all;
                }
                if way == 3 {
                    differences(&mut line, head.bits, head.wide);
                }
            }
            match (head.bits, &light) {
                (1, _) => out.channel(y, channel, (0..head.wide).map(|x| if line[x / 8] >> (7 - x % 8) & 1 == 0 { 255 } else { 0 })),
                (32, Some(light)) => out.channel(y, channel, line.as_chunks::<4>().0.iter().map(|b| {
                    let v = f32::from_be_bytes(*b);
                    if channel >= own { (v.clamp(0.0, 1.0) * 255.0) as u8 } else { light.of(v) }
                })),
                _ => out.channel(y, channel, line.iter().step_by(bytes).copied()),
            }
        }
    }
    drop(packed);
    let raster = out.done();
    Some(coloured(raster, head, own, clear))
}

/// From the channels of the file to red, green, blue and what shows through.
fn coloured(raster: Raster, head: &Head, own: usize, clear: bool) -> Raster {
    use rayon::prelude::*;
    let deep = if clear { 4 } else { 3 };
    let profile = head.icc.as_deref();
    let inks = (head.mode == 4).then(|| profile.and_then(icc::Change::from_inks)).flatten();
    let row = raster.wide * raster.deep;
    let mut bytes = vec![0; raster.wide * raster.high * deep];
    bytes.par_chunks_exact_mut(raster.wide * deep).zip(raster.bytes.par_chunks_exact(row)).for_each(|(to, from)| {
        let mut printed = vec![];
        if let Some(inks) = &inks {
            // Ink is stored as what is left of the paper.
            let ink: Vec<u8> = from.chunks_exact(raster.deep).flat_map(|p| [255 - p[0], 255 - p[1], 255 - p[2], 255 - p[3]]).collect();
            printed = inks.inks(&ink);
        }
        for (i, (o, p)) in to.chunks_exact_mut(deep).zip(from.chunks_exact(raster.deep)).enumerate() {
            let mut c = match head.mode {
                2 if head.palette.len() == 768 => [0, 256, 512].map(|k| head.palette[k + usize::from(p[0])]),
                3 => [p[0], p[1], p[2]],
                4 if !printed.is_empty() => [printed[i * 3], printed[i * 3 + 1], printed[i * 3 + 2]],
                4 => from_inks([p[0], p[1], p[2], p[3]].map(|v| 1.0 - f32::from(v) / 255.0)),
                9 => from_lab(p[0], p[1], p[2]),
                _ => [p[0]; 3],
            };
            if clear {
                let a = p[own];
                // It lies on white already, which would shine through a second time.
                if a > 0 && a < 255 {
                    let share = f32::from(a) / 255.0;
                    c = c.map(|v| ((f32::from(v) - 255.0 * (1.0 - share)) / share).clamp(0.0, 255.0) as u8);
                }
                o[3] = a;
            }
            o[..3].copy_from_slice(&c);
        }
    });
    let mut made = Raster { bytes, deep, ..raster };
    if head.mode == 3 && let Some(change) = profile.and_then(icc::Change::to_screen) {
        change.apply(&mut made.bytes, made.wide * deep, made.wide * deep, deep);
    }
    made
}

/// Lightness and two colours around the light of a printing house.
fn from_lab(l: u8, a: u8, b: u8) -> [u8; 3] {
    let y = (f32::from(l) * 100.0 / 255.0 + 16.0) / 116.0;
    let (x, z) = (y + (f32::from(a) - 128.0) / 500.0, y - (f32::from(b) - 128.0) / 200.0);
    let back = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { (t - 4.0 / 29.0) * 108.0 / 841.0 };
    let (x, y, z) = (back(x) * 0.9642, back(y), back(z) * 0.8249);
    [3.1339 * x - 1.6169 * y - 0.4906 * z, -0.9785 * x + 1.9160 * y + 0.0333 * z, 0.0720 * x - 0.2290 * y + 1.4057 * z].map(from_light)
}

/// PackBits: so many as they stand, or one so many times.
fn unpack(from: &[u8], out: &mut [u8]) {
    let (mut at, mut to) = (0, 0);
    while to < out.len() {
        let Some(&head) = from.get(at) else { break };
        at += 1;
        let n = if head < 128 { usize::from(head) + 1 } else if head > 128 { 257 - usize::from(head) } else { continue };
        let room = n.min(out.len() - to);
        if head < 128 {
            let Some(plain) = from.get(at..at + room) else { break };
            out[to..to + room].copy_from_slice(plain);
            at += n;
        } else {
            let Some(&one) = from.get(at) else { break };
            out[to..to + room].fill(one);
            at += 1;
        }
        to += room;
    }
    out[to..].fill(0);
}

/// Each number was stored as what it is more than the one before.
fn differences(line: &mut [u8], bits: usize, wide: usize) {
    match bits {
        16 => {
            let mut last = 0u16;
            for v in line.as_chunks_mut::<2>().0 {
                last = last.wrapping_add(u16::from_be_bytes(*v));
                *v = last.to_be_bytes();
            }
        }
        32 => {
            // The bytes of a row are sorted by their weight, and then stored as differences.
            for i in 1..line.len() {
                line[i] = line[i].wrapping_add(line[i - 1]);
            }
            let sorted = line.to_vec();
            line.as_chunks_mut::<4>().0.iter_mut().enumerate().for_each(|(i, v)| *v = std::array::from_fn(|k| sorted[k * wide + i]));
        }
        _ => for i in 1..line.len() {
            line[i] = line[i].wrapping_add(line[i - 1]);
        },
    }
}

/// From above. Groups come before what is in them.
pub fn layers(file: &mut (impl Read + Seek)) -> Option<Vec<Layer>> {
    let head = head(file)?;
    let end = head.layers.checked_add(head.long)?;
    skip(file, if head.big { 8 } else { 4 })?;
    let count = i16::from_be_bytes(array(file)?).unsigned_abs();
    let mut found = vec![];
    for _ in 0..count {
        if file.stream_position().ok()? >= end {
            break;
        }
        let Some(one) = layer(file, head.big) else { break };
        found.push(one);
    }
    // They are stored from below, where a group ends before it begins.
    let (mut out, mut depth) = (vec![], 0usize);
    for (name, shown, kind) in found.into_iter().rev() {
        match kind {
            3 => depth = depth.saturating_sub(1),
            _ => {
                let group = matches!(kind, 1 | 2);
                out.push(Layer { name, depth, group, shown });
                depth += usize::from(group);
            }
        }
    }
    Some(out)
}

/// Name, whether it is shown, and 1 or 2 for a group, 3 for the end of one.
fn layer(file: &mut (impl Read + Seek), big: bool) -> Option<(String, bool, u64)> {
    skip(file, 16)?;
    let channels = be16(file)?;
    skip(file, channels as u64 * if big { 10 } else { 6 })?;
    let about: [u8; 12] = array(file)?;
    if &about[..4] != b"8BIM" {
        return None;
    }
    let long = be32(file)?;
    let end = file.stream_position().ok()?.checked_add(long)?;
    for _ in 0..2 {
        let long = be32(file)?;
        skip(file, long)?;
    }
    let [long] = array(file)?;
    let mut name = String::from_utf8_lossy(&take(file, long.into())?).into_owned();
    skip(file, (4 - (u64::from(long) + 1) % 4) % 4)?;
    let mut kind = 0;
    while file.stream_position().ok()? + 12 <= end {
        let head: [u8; 8] = array(file)?;
        let wide = big && matches!(&head[4..], b"LMsk" | b"Lr16" | b"Lr32" | b"Layr" | b"Mt16" | b"Mt32" | b"Mtrn" | b"Alph" | b"FMsk" | b"lnk2" | b"FEid" | b"FXid" | b"PxSD");
        let long = if wide { u64::from_be_bytes(array(file)?) } else { be32(file)? };
        let at = file.stream_position().ok()?;
        match &head[4..] {
            b"luni" if (4..2048).contains(&long) => {
                let text = take(file, long)?;
                let units: Vec<u16> = text[4..].as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b)).take(be(&text, 0, 4)? as usize).take_while(|c| *c != 0).collect();
                name = String::from_utf16_lossy(&units);
            }
            b"lsct" | b"lsdk" if long >= 4 => kind = be32(file)?,
            _ => {}
        }
        go(file, at.checked_add(long)?)?;
    }
    go(file, end)?;
    // The second bit says that it is hidden.
    Some((name, about[10] & 2 == 0, kind))
}
