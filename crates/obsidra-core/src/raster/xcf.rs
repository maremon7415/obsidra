//! GIMP's XCF: the layers laid over each other as GIMP does it, a tile at a time, so that no layer is ever held as a whole.

use super::*;
use std::time::{Duration, Instant};

const TILE: usize = 64;
/// No drawing of a person takes so long.
const LONGEST: Duration = Duration::from_secs(30);

struct Head {
    wide: usize,
    high: usize,
    version: u32,
    precision: u64,
    packing: u8,
    palette: Vec<u8>,
    layers: Vec<u64>,
}

struct Sheet {
    wide: usize,
    high: usize,
    kind: u64,
    name: String,
    x: i32,
    y: i32,
    shown: bool,
    opacity: f32,
    mode: u64,
    group: bool,
    /// Its place in each of the groups around it, itself last.
    path: Vec<u64>,
    masked: bool,
    tiles: u64,
    mask: u64,
}

fn head(file: &mut (impl Read + Seek)) -> Option<Head> {
    let start: [u8; 14] = array(file)?;
    let version = if &start[9..13] == b"file" { 0 } else { std::str::from_utf8(&start[10..13]).ok()?.parse().ok()? };
    let (wide, high) = (be32(file)? as usize, be32(file)? as usize);
    // Colours, grey or a palette: each layer says that again.
    skip(file, 4)?;
    let mut head = Head { wide, high, version, precision: 150, packing: 0, palette: vec![], layers: vec![] };
    if version >= 4 {
        let p = be32(file)?;
        // The first version with more than eight bits counted differently.
        head.precision = if version == 4 { *[150, 200, 300, 500, 600].get(p as usize)? } else { p };
    }
    properties(file, |file, kind, long| {
        match kind {
            1 => {
                let n = be32(file)?.min(256);
                head.palette = take(file, n * 3)?;
            }
            17 if long >= 1 => [head.packing] = array(file)?,
            _ => {}
        }
        Some(())
    })?;
    for _ in 0..10_000 {
        match place(file, version)? {
            0 => break,
            at => head.layers.push(at),
        }
    }
    Some(head)
}

/// Where something is in the file, in a number that grew with the versions.
fn place(file: &mut impl Read, version: u32) -> Option<u64> {
    if version >= 11 { array(file).map(u64::from_be_bytes) } else { be32(file) }
}

fn properties<F: Read + Seek>(file: &mut F, mut with: impl FnMut(&mut F, u64, u64) -> Option<()>) -> Option<()> {
    for _ in 0..1000 {
        let (kind, long) = (be32(file)?, be32(file)?);
        if kind == 0 {
            return Some(());
        }
        let at = file.stream_position().ok()?;
        with(file, kind, long)?;
        go(file, at.checked_add(long)?)?;
    }
    None
}

fn sheet(file: &mut (impl Read + Seek), at: u64, version: u32) -> Option<Sheet> {
    go(file, at)?;
    let (wide, high, kind) = (be32(file)? as usize, be32(file)? as usize, be32(file)?);
    let name = text(file)?;
    let mut s = Sheet { wide, high, kind, name, x: 0, y: 0, shown: true, opacity: 1.0, mode: 0, group: false, path: vec![], masked: false, tiles: 0, mask: 0 };
    properties(file, |file, kind, long| {
        match kind {
            6 => s.opacity = be32(file)?.min(255) as f32 / 255.0,
            33 => s.opacity = f32::from_bits(be32(file)? as u32).clamp(0.0, 1.0),
            7 => s.mode = be32(file)?,
            8 => s.shown = be32(file)? != 0,
            11 => s.masked = be32(file)? != 0,
            15 => (s.x, s.y) = (be32(file)? as u32 as i32, be32(file)? as u32 as i32),
            29 => s.group = true,
            30 => s.path = (0..(long / 4).min(64)).map_while(|_| be32(file)).collect(),
            _ => {}
        }
        Some(())
    })?;
    s.tiles = place(file, version)?;
    s.mask = place(file, version)?;
    Some(s)
}

fn text(file: &mut impl Read) -> Option<String> {
    let long = be32(file)?;
    if long > 1 << 16 {
        return None;
    }
    let bytes = take(file, long)?;
    Some(String::from_utf8_lossy(bytes.strip_suffix(b"\0").unwrap_or(&bytes)).into_owned())
}

/// Where the tiles are of the full size, and how many bytes a pixel has.
fn tiles(file: &mut (impl Read + Seek), at: u64, size: (usize, usize), version: u32) -> Option<(usize, Vec<u64>)> {
    go(file, at)?;
    let (_, _, deep) = (be32(file)?, be32(file)?, be32(file)? as usize);
    let level = place(file, version)?;
    go(file, level + 8)?;
    if !(1..=32).contains(&deep) {
        return None;
    }
    let count = size.0.div_ceil(TILE) * size.1.div_ceil(TILE);
    let mut out = vec![];
    for _ in 0..count {
        match place(file, version)? {
            0 => break,
            at => out.push(at),
        }
    }
    Some((deep, out))
}

/// One tile, unpacked: the bytes of its pixels.
fn tile(file: &mut (impl Read + Seek), at: u64, pixels: usize, deep: usize, packing: u8) -> Option<Vec<u8>> {
    go(file, at)?;
    let long = pixels * deep;
    let mut out = vec![0; long];
    match packing {
        0 => _ = fill(file, &mut out),
        1 => {
            for channel in 0..deep {
                let mut to = 0;
                while to < pixels {
                    let [head] = array(file)?;
                    let same = head < 128;
                    let mut n = if same { usize::from(head) + 1 } else { 256 - usize::from(head) };
                    if n == 128 {
                        n = be16(file)?;
                    }
                    let n = n.min(pixels - to);
                    if same {
                        let [one] = array(file)?;
                        (to..to + n).for_each(|i| out[i * deep + channel] = one);
                    } else {
                        for i in to..to + n {
                            [out[i * deep + channel]] = array(file)?;
                        }
                    }
                    if n == 0 {
                        return None;
                    }
                    to += n;
                }
            }
        }
        2 => _ = fill(&mut flate2::read::ZlibDecoder::new(file.take(long as u64 * 2 + 1024)), &mut out),
        _ => return None,
    }
    Some(out)
}

/// How the numbers of a file become eight bits.
struct Numbers {
    bytes: usize,
    precision: u64,
    big: bool,
    light: Light,
}

impl Numbers {
    fn new(head: &Head) -> Option<Self> {
        let bytes = match head.precision { 100..=199 => 1, 200..=299 | 500..=599 => 2, 300..=399 | 600..=699 => 4, _ => return None };
        Some(Numbers { bytes, precision: head.precision, big: head.version >= 12, light: Light::new() })
    }

    /// One number. Alpha is never light.
    fn of(&self, b: &[u8], alpha: bool) -> u8 {
        let wide = |b: &[u8]| if self.big { be(b, 0, b.len()) } else { le(b, 0, b.len()) }.unwrap_or(0);
        let value = match self.precision {
            100..=199 => return if self.precision == 100 && !alpha { self.light.of(f32::from(b[0]) / 255.0) } else { b[0] },
            200..=299 => wide(b) as f32 / 65535.0,
            300..=399 => (wide(b) as f64 / f64::from(u32::MAX)) as f32,
            500..=599 => half(wide(b) as u16),
            _ => f32::from_bits(wide(b) as u32),
        };
        if alpha || !self.precision.is_multiple_of(100) { (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8 } else { self.light.of(value) }
    }
}

pub fn read(file: &mut (impl Read + Seek), want: usize) -> Option<Raster> {
    let head = head(file)?;
    let (wide, high) = (head.wide, head.high);
    // All layers meet in the full size, so there is no way around holding it.
    if wide == 0 || high == 0 || wide.checked_mul(high)? > MOST {
        return None;
    }
    let numbers = Numbers::new(&head)?;
    let mut sheets = vec![];
    for at in &head.layers {
        sheets.push(sheet(file, *at, head.version)?);
    }
    let groups: Vec<(Vec<u64>, bool, f32)> = sheets.iter().filter(|s| s.group).map(|s| (s.path.clone(), s.shown, s.opacity)).collect();
    let mut paper = vec![0u8; wide * high * 4];
    // A small file can name the same large layer thousands of times.
    let until = Instant::now() + LONGEST;
    // From below.
    for s in sheets.iter().rev().filter(|s| s.shown && !s.group && s.opacity > 0.0) {
        let around: Vec<_> = groups.iter().filter(|g| s.path.len() > g.0.len() && s.path.starts_with(&g.0)).collect();
        if around.iter().all(|g| g.1) {
            let opacity = around.iter().map(|g| g.2).product::<f32>() * s.opacity;
            // What is damaged is left out.
            let _ = lay(file, &head, &numbers, s, opacity, &mut paper, until);
            if Instant::now() > until {
                return None;
            }
        }
    }
    let mut out = Shrink::new(wide, high, 4, want)?;
    paper.chunks_exact(wide * 4).enumerate().for_each(|(y, row)| out.row(y, row));
    Some(out.done().plain())
}

fn lay(file: &mut (impl Read + Seek), head: &Head, numbers: &Numbers, s: &Sheet, opacity: f32, paper: &mut [u8], until: Instant) -> Option<()> {
    if s.wide == 0 || s.high == 0 || s.wide > SIDE || s.high > SIDE {
        return None;
    }
    let (deep, places) = tiles(file, s.tiles, (s.wide, s.high), head.version)?;
    let colours = match s.kind { 0 | 1 => 3, _ => 1 };
    let clear = s.kind % 2 == 1;
    if deep != (colours + usize::from(clear)) * numbers.bytes {
        return None;
    }
    let masks = if s.mask > 0 && s.masked {
        go(file, s.mask + 8)?;
        text(file)?;
        properties(file, |_, _, _| Some(()))?;
        let at = place(file, head.version)?;
        tiles(file, at, (s.wide, s.high), head.version).filter(|t| t.0 == numbers.bytes).map(|t| t.1)
    } else {
        None
    };
    let across = s.wide.div_ceil(TILE);
    for (i, at) in places.iter().enumerate() {
        if Instant::now() > until {
            return None;
        }
        let (left, top) = (i % across * TILE, i / across * TILE);
        let (w, h) = (TILE.min(s.wide - left), TILE.min(s.high.checked_sub(top)?));
        let (x, y) = (i64::from(s.x) + left as i64, i64::from(s.y) + top as i64);
        if x >= head.wide as i64 || y >= head.high as i64 || x + (w as i64) <= 0 || y + (h as i64) <= 0 {
            continue;
        }
        let bytes = tile(file, *at, w * h, deep, head.packing)?;
        let mask = masks.as_ref().and_then(|m| tile(file, *m.get(i)?, w * h, numbers.bytes, head.packing));
        for (k, p) in bytes.chunks_exact(deep).enumerate() {
            let (x, y) = (x + (k % w) as i64, y + (k / w) as i64);
            if x < 0 || y < 0 || x >= head.wide as i64 || y >= head.high as i64 {
                continue;
            }
            let one = |c: usize, alpha| numbers.of(&p[c * numbers.bytes..][..numbers.bytes], alpha);
            let c = match s.kind {
                0 | 1 => [one(0, false), one(1, false), one(2, false)],
                2 | 3 => [one(0, false); 3],
                _ => head.palette.get(usize::from(p[0]) * 3..).and_then(|c| c.first_chunk().copied()).unwrap_or_default(),
            };
            let mut a = if clear { f32::from(one(colours, true)) / 255.0 } else { 1.0 } * opacity;
            if let Some(mask) = &mask {
                a *= f32::from(numbers.of(&mask[k * numbers.bytes..][..numbers.bytes], true)) / 255.0;
            }
            if a > 0.0 {
                let at = (y as usize * head.wide + x as usize) * 4;
                blend(paper[at..].first_chunk_mut().expect("four bytes"), c, a, s.mode);
            }
        }
    }
    Some(())
}

/// Lays a colour over another one. The numbers of the ways are GIMP's, old and new.
fn blend(under: &mut [u8; 4], c: [u8; 3], a: f32, mode: u64) {
    let below = f32::from(under[3]) / 255.0;
    if (mode == 0 || mode == 28 || below == 0.0) && a >= 1.0 {
        *under = [c[0], c[1], c[2], 255];
        return;
    }
    let all = a + below - a * below;
    for (u, c) in under[..3].iter_mut().zip(c) {
        let (b, s) = (f32::from(*u) / 255.0, f32::from(c) / 255.0);
        let mixed = match mode {
            3 | 30 => b * s,
            4 | 31 => 1.0 - (1.0 - b) * (1.0 - s),
            5 | 23 => if b < 0.5 { 2.0 * b * s } else { 1.0 - 2.0 * (1.0 - b) * (1.0 - s) },
            6 | 32 => (b - s).abs(),
            7 | 33 => b + s,
            8 | 34 => b - s,
            9 | 35 => b.min(s),
            10 | 36 => b.max(s),
            15 | 41 => if s <= 0.0 { 1.0 } else { b / s },
            16 | 42 => if s >= 1.0 { 1.0 } else { b / (1.0 - s) },
            17 | 43 => if s <= 0.0 { 0.0 } else { 1.0 - (1.0 - b) / s },
            18 | 44 => if s < 0.5 { 2.0 * b * s } else { 1.0 - 2.0 * (1.0 - b) * (1.0 - s) },
            19 | 45 => (1.0 - 2.0 * s) * b * b + 2.0 * s * b,
            20 | 46 => b + s - 0.5,
            21 | 47 => b - s + 0.5,
            // shortcut: hue, saturation and the rare ones are laid over as they are.
            _ => s,
        }
        .clamp(0.0, 1.0);
        // Where there is nothing below, the colour stays what it is.
        let own = mixed * below + s * (1.0 - below);
        *u = (((own * a + b * below * (1.0 - a)) / all).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    }
    under[3] = (all * 255.0 + 0.5) as u8;
}

pub fn layers(file: &mut (impl Read + Seek)) -> Option<Vec<Layer>> {
    let head = head(file)?;
    let mut out = vec![];
    for at in &head.layers {
        let Some(s) = sheet(file, *at, head.version) else { break };
        out.push(Layer { depth: s.path.len().saturating_sub(1), group: s.group, shown: s.shown, name: s.name });
    }
    Some(out)
}
