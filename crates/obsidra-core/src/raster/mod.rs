//! Pictures that are read here, without a program that would have to be installed: those of painting and photo programs,
//! of cameras, games and films. Files come from anywhere: every number in them is a claim, nothing is reserved for
//! more than the file can hold, and at most `MOST` pixels ever are in memory.

mod dds;
mod exr;
mod facts;
mod flat;
pub mod icc;
mod inside;
pub mod preview;
mod psd;
mod raw;
mod xcf;

pub use facts::{facts, is_fine};
pub(crate) use inside::plain as unescaped;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// More pixels than this are made smaller while they are read.
pub const MOST: usize = 64_000_000;
/// No picture is longer than this on one side.
const SIDE: usize = 300_000;
/// The largest picture file inside another one.
const INSIDE: u64 = 512 << 20;

/// Rows from above, each pixel 3 or 4 bytes, colours not multiplied by alpha and in sRGB.
#[derive(Debug)]
pub struct Raster {
    pub wide: usize,
    pub high: usize,
    pub deep: usize,
    pub bytes: Vec<u8>,
    /// The size in the file, when this one was made smaller.
    pub full: (usize, usize),
}

/// What was found.
pub enum Found {
    Pixels(Raster),
    /// A JPEG or PNG that lies in the file, and which way up as cameras count it: 0 when it says so itself.
    File { bytes: Vec<u8>, lies: u16, small: bool },
}

/// One layer of a drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub name: String,
    /// How many groups it is in.
    pub depth: usize,
    pub group: bool,
    pub shown: bool,
}

const ENDS: &[&str] = &[
    "psd", "psb", "xcf", "kra", "krz", "ora", "procreate", "sketch", "afphoto", "afdesign", "afpub", "af", "cdr", "xd", "blend", "blend1", "ico", "cur", "tga", "icb", "vda", "vst", "dds", "icns", "qoi", "ff", "farbfeld", "pam", "pfm", "pnm",
    "ppm", "pgm", "pbm", "hdr", "rgbe", "pic", "exr",
];
pub const RAW: &[&str] = &["cr2", "cr3", "crw", "nef", "nrw", "arw", "sr2", "srf", "dng", "orf", "rw2", "raf", "pef", "srw", "3fr", "erf", "iiq", "kdc", "mrw", "rwl", "x3f", "gpr", "fff", "mos", "dcr"];

/// Whether there is a reader for files with this ending, in lower case.
pub fn knows(end: &str) -> bool {
    ENDS.contains(&end) || RAW.contains(&end)
}

fn end_of(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Reads the picture, or as much of it as makes the longer side at least `want` pixels.
pub fn read(path: &Path, want: Option<usize>) -> Option<Found> {
    let end = end_of(path);
    if !knows(&end) {
        return None;
    }
    let mut file = BufReader::with_capacity(1 << 17, File::open(path).ok()?);
    let mut head = [0; 32];
    let got = fill(&mut file, &mut head);
    file.rewind().ok()?;
    let head = &head[..got];
    let want = want.unwrap_or(usize::MAX);
    // A wrong ending is common, so what the file begins with counts more.
    let pixels = match head {
        [b'8', b'B', b'P', b'S', ..] => return psd::read(&mut file, want),
        [b'q', b'o', b'i', b'f', ..] => flat::qoi(&mut file, want),
        [b'f', b'a', b'r', b'b', b'f', b'e', b'l', b'd', ..] => flat::farbfeld(&mut file, want),
        [b'D', b'D', b'S', b' ', ..] => dds::read(&mut file, want),
        [0, 0, 1 | 2, 0, _, 0, ..] if matches!(end.as_str(), "ico" | "cur") => return flat::ico(&mut file),
        [b'i', b'c', b'n', b's', ..] => return flat::icns(&mut file),
        [0x76, 0x2f, 0x31, 0x01, ..] => exr::read(&mut file, want),
        [b'P', b'1'..=b'7' | b'F' | b'f', b, ..] if b.is_ascii_whitespace() || *b == b'#' => flat::pnm(&mut file, want),
        [b'#', b'?', ..] => flat::hdr(&mut file, want),
        _ if head.starts_with(b"gimp xcf ") => xcf::read(&mut file, want),
        _ if head.starts_with(b"PK\x03\x04") => return inside::zipped(path, want),
        _ if head.starts_with(b"BLENDER") || matches!(end.as_str(), "blend" | "blend1") => inside::blend(file),
        _ if matches!(end.as_str(), "afphoto" | "afdesign" | "afpub" | "af") => return inside::affinity(&mut file, want),
        _ if RAW.contains(&end.as_str()) => return raw::read(&mut file, want),
        _ if matches!(end.as_str(), "tga" | "icb" | "vda" | "vst") => flat::tga(&mut file, want),
        _ => None,
    };
    pixels.map(Found::Pixels)
}

/// A PNG made smaller while it is read, which takes neither the memory nor the time of all its pixels.
/// None for those that are not stored row by row.
pub fn png(path: &Path, want: usize) -> Option<Raster> {
    let mut decoder = png::Decoder::new(BufReader::with_capacity(1 << 17, File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.interlaced {
        return None;
    }
    let mut out = Shrink::new(info.width as usize, info.height as usize, 4, want)?;
    let change = info.icc_profile.as_ref().and_then(|p| icc::Change::to_screen(p));
    let (high, deep) = (info.height as usize, reader.output_color_type().0.samples());
    let mut row = vec![255; reader.info().width as usize * 4];
    for y in 0..high {
        let Ok(Some(line)) = reader.next_row() else {
            // What came until then is better than nothing.
            if y == 0 {
                return None;
            }
            break;
        };
        for (p, o) in line.data().chunks_exact(deep).zip(row.as_chunks_mut::<4>().0) {
            *o = match p {
                [v] => [*v, *v, *v, 255],
                [v, a] => [*v, *v, *v, *a],
                [r, g, b] => [*r, *g, *b, 255],
                _ => [p[0], p[1], p[2], p[3]],
            };
        }
        out.row(y, &row);
    }
    let mut made = out.done().plain();
    if let Some(change) = change {
        let row = made.wide * made.deep;
        change.apply(&mut made.bytes, row, row, made.deep);
    }
    Some(made)
}

/// The layers of a drawing from above, when the file names them.
pub fn layers(path: &Path) -> Vec<Layer> {
    let Ok(file) = File::open(path) else { return vec![] };
    let mut file = BufReader::with_capacity(1 << 16, file);
    match end_of(path).as_str() {
        "psd" | "psb" => psd::layers(&mut file),
        "xcf" => xcf::layers(&mut file),
        "kra" | "krz" | "ora" => inside::layers(path),
        _ => None,
    }
    .unwrap_or_default()
}

// ---- reading

/// As many bytes as there are, at most the length of `out`.
fn fill(from: &mut impl Read, out: &mut [u8]) -> usize {
    let mut at = 0;
    while at < out.len() {
        match from.read(&mut out[at..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => at += n,
        }
    }
    at
}

/// Grows with what is really there, not with what the file claims.
fn take(from: &mut impl Read, n: u64) -> Option<Vec<u8>> {
    if n > INSIDE {
        return None;
    }
    let mut out = Vec::with_capacity(n.min(1 << 20) as usize);
    from.take(n).read_to_end(&mut out).ok()?;
    (out.len() as u64 == n).then_some(out)
}

fn array<const N: usize>(from: &mut impl Read) -> Option<[u8; N]> {
    let mut out = [0; N];
    from.read_exact(&mut out).ok()?;
    Some(out)
}

fn be16(from: &mut impl Read) -> Option<usize> {
    array(from).map(|b| u16::from_be_bytes(b).into())
}

fn be32(from: &mut impl Read) -> Option<u64> {
    array(from).map(|b| u32::from_be_bytes(b).into())
}

fn skip(from: &mut impl Seek, n: u64) -> Option<()> {
    from.seek_relative(i64::try_from(n).ok()?).ok()
}

fn go(from: &mut impl Seek, to: u64) -> Option<()> {
    from.seek(SeekFrom::Start(to)).ok().map(|_| ())
}

fn le(bytes: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(bytes.get(at..at.checked_add(n)?)?.iter().rev().fold(0, |all, b| all << 8 | u64::from(*b)))
}

fn be(bytes: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(bytes.get(at..at.checked_add(n)?)?.iter().fold(0, |all, b| all << 8 | u64::from(*b)))
}

// ---- making it smaller on the way

/// Takes rows of one channel after the other, and keeps the average of each square of `step` pixels.
struct Shrink {
    full: (usize, usize),
    pub step: usize,
    wide: usize,
    high: usize,
    deep: usize,
    out: Vec<u8>,
    sums: Vec<u32>,
}

impl Shrink {
    /// None for a size no picture has.
    fn new(wide: usize, high: usize, deep: usize, want: usize) -> Option<Self> {
        if wide == 0 || high == 0 || wide > SIDE || high > SIDE || wide * high > 1 << 32 {
            return None;
        }
        let mut step = (wide.max(high) / want.max(1)).max(1);
        while wide.div_ceil(step) * high.div_ceil(step) > MOST {
            step += 1;
        }
        let (w, h) = (wide.div_ceil(step), high.div_ceil(step));
        Some(Shrink { full: (wide, high), step, wide: w, high: h, deep, out: vec![0; w * h * deep], sums: vec![0; if step > 1 { w * deep } else { 0 }] })
    }

    /// The next row of a channel. Each channel gets its rows from above, whatever the others do.
    fn channel(&mut self, y: usize, channel: usize, values: impl Iterator<Item = u8>) {
        if y >= self.full.1 {
            return;
        }
        let row = &mut self.out[y / self.step * self.wide * self.deep..][..self.wide * self.deep];
        let values = values.take(self.full.0);
        if self.step == 1 {
            row.iter_mut().skip(channel).step_by(self.deep).zip(values).for_each(|(o, v)| *o = v);
            return;
        }
        let mut sums = self.sums.iter_mut().skip(channel).step_by(self.deep);
        let (mut sum, mut left) = (0u32, self.step);
        for v in values {
            sum += u32::from(v);
            left -= 1;
            if left == 0 {
                if let Some(s) = sums.next() { *s += sum }
                (sum, left) = (0, self.step);
            }
        }
        if left < self.step && let Some(s) = sums.next() {
            *s += sum;
        }
        if (y + 1).is_multiple_of(self.step) || y + 1 == self.full.1 {
            let tall = y % self.step + 1;
            let (wide, step) = (self.full.0, self.step);
            for (i, (o, s)) in row.iter_mut().skip(channel).step_by(self.deep).zip(self.sums.iter_mut().skip(channel).step_by(self.deep)).enumerate() {
                *o = (std::mem::take(s) as usize / (tall * step.min(wide - i * step))) as u8;
            }
        }
    }

    /// The next row, all channels of a pixel together.
    fn row(&mut self, y: usize, row: &[u8]) {
        if self.step == 1 && y < self.high {
            let n = row.len().min(self.wide * self.deep);
            self.out[y * self.wide * self.deep..][..n].copy_from_slice(&row[..n]);
            return;
        }
        // All that is needed most often, in one go.
        if self.deep == 4 && y < self.full.1 && row.len() >= self.full.0 * 4 {
            for (square, sum) in row[..self.full.0 * 4].as_chunks::<4>().0.chunks(self.step).zip(self.sums.as_chunks_mut::<4>().0) {
                square.iter().for_each(|p| (0..4).for_each(|i| sum[i] += u32::from(p[i])));
            }
            return (0..4).for_each(|channel| self.channel(y, channel, std::iter::empty()));
        }
        for channel in 0..self.deep {
            self.channel(y, channel, row.iter().skip(channel).step_by(self.deep).copied());
        }
    }

    /// Rows without anything in them. Those of squares that have nothing else are nothing already.
    fn blank(&mut self, from: usize, to: usize) {
        let (first, last) = (from.next_multiple_of(self.step).min(to), if to < self.full.1 { to - to % self.step } else { to });
        (from..first).chain(last.max(first)..to).for_each(|y| self.row(y, &[]));
    }

    fn done(self) -> Raster {
        Raster { wide: self.wide, high: self.high, deep: self.deep, bytes: self.out, full: self.full }
    }
}

impl Raster {
    /// Turns what is stored from below the right way up.
    fn flipped(mut self) -> Self {
        let row = self.wide * self.deep;
        let (above, below) = self.bytes.split_at_mut(self.high / 2 * row);
        above.chunks_exact_mut(row).zip(below.chunks_exact_mut(row).rev()).for_each(|(a, b)| a.swap_with_slice(b));
        self
    }

    /// Drops an alpha channel that hides nothing, and one that hides everything: games keep other things in it.
    fn plain(mut self) -> Self {
        let mut alphas = self.bytes.iter().skip(3).step_by(4);
        if self.deep == 4 && alphas.next().is_some_and(|first| matches!(first, 0 | 255) && alphas.all(|a| a == first)) {
            self.bytes = self.bytes.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
            self.deep = 3;
        }
        self
    }
}

// ---- light

/// Light as it is measured, 1 for white, as sRGB counts it.
pub(crate) fn from_light(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    // Not a number: nothing.
    let v = if v.is_nan() { 0.0 } else { v };
    let curve = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (curve * 255.0 + 0.5) as u8
}

/// The same from a table, which is good enough for eight bits and ten times as fast.
struct Light(Vec<u8>);

impl Light {
    fn new() -> Self {
        // By the bits of the number: sign, exponent and seven bits of the rest.
        Light((0..=u16::MAX).map(|bits| from_light(f32::from_bits(u32::from(bits) << 16 | 0x8000))).collect())
    }

    fn of(&self, v: f32) -> u8 {
        self.0[(v.to_bits() >> 16) as usize]
    }
}

fn half(bits: u16) -> f32 {
    let (sign, exponent, rest) = (u32::from(bits >> 15) << 31, u32::from(bits >> 10 & 31), u32::from(bits & 1023));
    match exponent {
        0 => f32::from_bits(sign | (rest as f32 / 16_777_216.0).to_bits()),
        31 => f32::from_bits(sign | 0x7f80_0000 | rest << 13),
        _ => f32::from_bits(sign | (exponent + 112) << 23 | rest << 13),
    }
}

/// Lightness up to 100 and two colours around 0, in the light of a printing house.
pub(crate) fn from_lab(l: f32, a: f32, b: f32) -> [u8; 3] {
    let y = (l + 16.0) / 116.0;
    let back = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { (t - 4.0 / 29.0) * 108.0 / 841.0 };
    let (x, y, z) = (back(y + a / 500.0) * 0.9642, back(y), back(y - b / 200.0) * 0.8249);
    [3.1339 * x - 1.6169 * y - 0.4906 * z, -0.9785 * x + 1.9160 * y + 0.0333 * z, 0.0720 * x - 0.2290 * y + 1.4057 * z].map(from_light)
}

/// The inks of a printer as a screen shows them, for files that do not say which printer: the curves that Adobe's usual
/// profile comes to, the ones PDF readers use. Each from 0 to 1, 1 is all of the ink.
pub(crate) fn from_inks([c, m, y, k]: [f32; 4]) -> [u8; 3] {
    let r = 255.0 + c * (-4.387_332_4 * c + 54.486_15 * m + 18.822_905 * y + 212.256_62 * k - 285.233_1) + m * (1.714_976_3 * m - 5.609_673_7 * y - 17.873_87 * k - 5.497_006_4) + y * (-2.521_734 * y - 21.248_923 * k + 17.511_927) + k * (-21.861_221 * k - 189.481_8);
    let g = 255.0 + c * (8.841_04 * c + 60.118_03 * m + 6.871_426 * y + 31.159_1 * k - 79.297_08) + m * (-15.310_361 * m + 17.575_25 * y + 131.352_5 * k - 190.945_33) + y * (4.444_339 * y + 9.863_286 * k - 24.867_416) + k * (-20.737_325 * k - 187.804_54);
    let b = 255.0 + c * (0.884_252 * c + 8.078_678 * m + 30.899_78 * y - 0.238_832_4 * k - 14.183_577) + m * (10.495_933 * m + 63.023_785 * y + 50.606_957 * k - 112.238_84) + y * (0.032_960_41 * y + 115.603_84 * k - 193.582_09) + k * (-22.338_168 * k - 180.126_14);
    [r, g, b].map(|v| v.clamp(0.0, 255.0) as u8)
}

#[cfg(test)]
mod tests;
