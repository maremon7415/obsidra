//! Changing a picture and writing it again: cut, turned, straightened, lighter, with drawings on it. Always from the
//! full picture and a band of rows at a time, so that a photo of 48 million pixels needs little more than itself.

mod keep;

use crate::archive;
use crate::convert::Tools;
use crate::ops::Step;
use crate::{Cancel, picture, raster, t};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use std::cell::RefCell;
use std::f64::consts::PI;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

/// More pixels than this are not changed: they need half a gigabyte.
pub const MOST: u64 = 150_000_000;
/// Rows that are worked on together.
const BAND: usize = 64;
/// The quality of a JPEG, unless the one before was better.
const QUALITY: u8 = 92;

// ---- pixels

/// All of a picture. Its rows may lie on their side, as in the photos of a phone, and are read the right way up.
pub struct Pixels {
    bytes: Vec<u8>,
    /// 3 or 4 bytes for each.
    pub deep: usize,
    pub wide: usize,
    pub high: usize,
    start: isize,
    /// How far it is to the pixel on the right, and to the one below.
    right: isize,
    down: isize,
}

impl Pixels {
    /// `lies` is what EXIF calls the orientation, 1 to 8. None when there are not enough bytes.
    pub fn new(bytes: Vec<u8>, (w, h): (usize, usize), row: usize, deep: usize, lies: u16) -> Option<Self> {
        if w == 0 || h == 0 || !(3..=4).contains(&deep) || row < w * deep || bytes.len() < row * (h - 1) + w * deep {
            return None;
        }
        let (x, y) = (deep as isize, row as isize);
        let (last_x, last_y) = ((w as isize - 1) * x, (h as isize - 1) * y);
        let (start, right, down) = match lies {
            2 => (last_x, -x, y),
            3 => (last_x + last_y, -x, -y),
            4 => (last_y, x, -y),
            5 => (0, y, x),
            6 => (last_y, -y, x),
            7 => (last_x + last_y, -y, -x),
            8 => (last_x, y, -x),
            _ => (0, x, y),
        };
        let (wide, high) = if (5..=8).contains(&lies) { (h, w) } else { (w, h) };
        Some(Pixels { bytes, deep, wide, high, start, right, down })
    }

    /// All of a PNG, in the colours of a screen. `lies` is 0 when the file knows it itself.
    pub fn of_png(mut from: impl std::io::BufRead + std::io::Seek, lies: u16) -> Option<Self> {
        let lies = if lies == 0 { keep::Head::of_png(&mut from)?.lies } else { lies };
        from.rewind().ok()?;
        let (mut bytes, (w, h), deep, profile) = unpacked(from).ok()??;
        if let Some(change) = profile.as_deref().and_then(raster::icc::Change::to_screen) {
            change.apply(&mut bytes, w * deep, w * deep, deep);
        }
        Pixels::new(bytes, (w, h), w * deep, deep, lies)
    }

    fn at(&self, x: usize, y: usize) -> &[u8] {
        let at = (self.start + x as isize * self.right + y as isize * self.down) as usize;
        &self.bytes[at..at + self.deep]
    }

    /// A part as graphics cards want it: one pixel for each square of `step`, blue first, multiplied by its alpha.
    /// Gives the width, the height and four bytes for each pixel.
    pub fn for_screen(&self, (x, y): (usize, usize), (w, h): (usize, usize), step: usize) -> (usize, usize, Vec<u8>) {
        // So many rows at once that those of a photo on its side are read along, and not one pixel from each.
        const ROWS: usize = 16;
        let (x, y) = (x.min(self.wide), y.min(self.high));
        let (w, h) = (w.min(self.wide - x), h.min(self.high - y));
        let (cols, rows) = (w.div_ceil(step), h.div_ceil(step));
        let mut out = vec![0u8; cols * rows * 4];
        if out.is_empty() {
            return (0, 0, out);
        }
        let clear = self.deep == 4;
        // Most lie the right way up, and then whole rows go through at once, which is five times as fast.
        if self.right == self.deep as isize && self.down > 0 {
            out.par_chunks_mut(cols * 4).enumerate().for_each(|(row, out)| {
                let line = |y: usize| &self.bytes[(self.start + (x as isize * self.right) + y as isize * self.down) as usize..][..w * self.deep];
                let top = y + row * step;
                match (step, clear) {
                    (1, false) => shades::<3>(line(top), out),
                    (1, true) => shades::<4>(line(top), out),
                    (_, false) => squares::<3>((top..(top + step).min(y + h)).map(line), step, out),
                    (_, true) => squares::<4>((top..(top + step).min(y + h)).map(line), step, out),
                }
            });
            return (cols, rows, out);
        }
        out.par_chunks_mut(cols * 4 * ROWS).enumerate().for_each(|(band, out)| {
            let top = band * ROWS;
            let rows = out.len() / (cols * 4);
            let mut one = |col: usize, row: usize| {
                let o = &mut out[(row * cols + col) * 4..][..4];
                let (left, up) = (x + col * step, y + (top + row) * step);
                let c = if step == 1 {
                    let c = self.at(left, up);
                    [c[0], c[1], c[2], if clear { c[3] } else { 255 }]
                } else {
                    // Colours that can't be seen must not count.
                    let (mut sum, mut all, mut count) = ([0u32; 3], 0u32, 0u32);
                    for j in up..(up + step).min(y + h) {
                        for i in left..(left + step).min(x + w) {
                            let c = self.at(i, j);
                            let a = if clear { u32::from(c[3]) } else { 1 };
                            (0..3).for_each(|k| sum[k] += u32::from(c[k]) * a);
                            all += a;
                            count += 1;
                        }
                    }
                    let [r, g, b] = if all == 0 { [0; 3] } else { sum.map(|s| (s / all) as u8) };
                    [r, g, b, if clear { (all / count) as u8 } else { 255 }]
                };
                let by = |v: u8| if c[3] == 255 { v } else { (u32::from(v) * u32::from(c[3]) / 255) as u8 };
                o.copy_from_slice(&[by(c[2]), by(c[1]), by(c[0]), c[3]]);
            };
            if self.right.abs() > self.down.abs() {
                (0..cols).for_each(|col| (0..rows).for_each(|row| one(col, row)));
            } else {
                (0..rows).for_each(|row| (0..cols).for_each(|col| one(col, row)));
            }
        });
        (cols, rows, out)
    }

    /// Whether anything of it can be seen through.
    pub fn is_clear(&self) -> bool {
        self.deep == 4 && self.bytes.par_chunks(1 << 16).any(|c| c.as_chunks::<4>().0.iter().any(|p| p[3] != 255))
    }

    /// The colour of one pixel.
    pub fn colour(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        (x < self.wide && y < self.high).then(|| self.at(x, y)).map(|c| [c[0], c[1], c[2], if self.deep == 4 { c[3] } else { 255 }])
    }

    /// The colour around a point, from `count` by `count` places within `reach` on each side.
    pub fn average(&self, (x, y): (f64, f64), reach: f64) -> [f32; 4] {
        const COUNT: usize = 12;
        let (mut sum, mut all) = ([0f32; 4], 0f32);
        for i in 0..COUNT * COUNT {
            let step = |n: usize| ((n as f64 + 0.5) / COUNT as f64 * 2.0 - 1.0) * reach;
            let (x, y) = (x + step(i % COUNT), y + step(i / COUNT));
            if x >= 0.0 && y >= 0.0 && x < self.wide as f64 && y < self.high as f64 {
                let p = self.at(x as usize, y as usize);
                let alpha = if self.deep == 4 { f32::from(p[3]) } else { 255.0 };
                (0..3).for_each(|c| sum[c] += f32::from(p[c]) * alpha);
                sum[3] += alpha;
                all += 1.0;
            }
        }
        if sum[3] == 0.0 {
            return [0.0; 4];
        }
        [sum[0] / sum[3] / 255.0, sum[1] / sum[3] / 255.0, sum[2] / sum[3] / 255.0, sum[3] / all / 255.0]
    }
}

type Unpacked = (Vec<u8>, (usize, usize), usize, Option<Vec<u8>>);

/// The pixels of a PNG with 3 or 4 bytes each, its size, how many bytes, and its colour profile. None when it is too large.
fn unpacked(from: impl std::io::BufRead + std::io::Seek) -> Result<Option<Unpacked>> {
    let mut decoder = png::Decoder::new_with_limits(from, png::Limits { bytes: 256 << 20 });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (w, h) = (reader.info().width as usize, reader.info().height as usize);
    if w as u64 * h as u64 > MOST {
        return Ok(None);
    }
    let profile = reader.info().icc_profile.as_ref().map(|p| p.to_vec());
    let mut bytes = vec![0; reader.output_buffer_size().context("too large")?];
    let deep = reader.output_color_type().0.samples();
    reader.next_frame(&mut bytes)?;
    if deep < 3 {
        bytes = bytes.chunks_exact(deep).flat_map(|p| [p[0], p[0], p[0], p[deep - 1]].into_iter().take(deep + 2)).collect();
    }
    Ok(Some((bytes, (w, h), if deep < 3 { deep + 2 } else { deep }, profile)))
}

/// For each new pixel of a row or column: the first old one that counts, and how much each from there does.
fn shares(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f64 / to as f64;
    // Three waves of the curve named after Lanczos on each side, wider when several pixels become one.
    let wide = ratio.max(1.0);
    let curve = |x: f64| match x.abs() {
        x if x < 1e-6 => 1.0,
        x if x < 3.0 => 3.0 * (PI * x).sin() * (PI * x / 3.0).sin() / (PI * PI * x * x),
        _ => 0.0,
    };
    let one = |i: usize| {
        let middle = (i as f64 + 0.5) * ratio - 0.5;
        let first = (middle - 3.0 * wide).ceil().max(0.0) as usize;
        let last = ((middle + 3.0 * wide).floor() as usize).min(from - 1);
        let all: Vec<f64> = (first..=last).map(|at| curve((at as f64 - middle) / wide)).collect();
        let sum: f64 = all.iter().sum();
        (first, all.iter().map(|v| (v / sum) as f32).collect())
    };
    (0..to).map(one).collect()
}

impl Pixels {
    /// The same picture in another size, upright and without gaps between its rows.
    pub fn resized(&self, wide: usize, high: usize) -> Option<Self> {
        // So many new rows at once share the old ones they are made of.
        const ROWS: usize = 32;
        if wide == 0 || high == 0 || wide as u64 * high as u64 > MOST {
            return None;
        }
        let (across, down) = (shares(self.wide, wide), shares(self.high, high));
        let mut out = vec![0u8; wide * high * self.deep];
        out.par_chunks_mut(wide * self.deep * ROWS).enumerate().for_each(|(band, out)| {
            let down = &down[band * ROWS..][..out.len() / (wide * self.deep)];
            let first = down[0].0;
            let last = down.iter().map(|(at, all)| at + all.len()).max().unwrap_or(first);
            let mut line = vec![[0f32; 4]; self.wide];
            let lines: Vec<Vec<[f32; 4]>> = (first..last).map(|y| {
                for (x, l) in line.iter_mut().enumerate() {
                    let c = self.at(x, y);
                    // Colours that can't be seen must not count.
                    let a = if self.deep == 4 { f32::from(c[3]) / 255.0 } else { 1.0 };
                    *l = [f32::from(c[0]) * a, f32::from(c[1]) * a, f32::from(c[2]) * a, a];
                }
                across.iter().map(|(at, all)| line[*at..].iter().zip(all).fold([0f32; 4], |sum, (c, by)| std::array::from_fn(|i| sum[i] + c[i] * by))).collect()
            }).collect();
            for (out, (at, all)) in out.chunks_mut(wide * self.deep).zip(down) {
                let mut sums = vec![[0f32; 4]; wide];
                for (line, by) in lines[at - first..].iter().zip(all) {
                    sums.iter_mut().zip(line).for_each(|(s, c)| (0..4).for_each(|i| s[i] += c[i] * by));
                }
                for (o, s) in out.chunks_exact_mut(self.deep).zip(&sums) {
                    let a = if self.deep == 4 { s[3].clamp(0.0, 1.0) } else { 1.0 };
                    if a > 0.002 {
                        (0..3).for_each(|i| o[i] = (s[i] / a + 0.5).clamp(0.0, 255.0) as u8);
                    }
                    if self.deep == 4 {
                        o[3] = (a * 255.0 + 0.5) as u8;
                    }
                }
            }
        });
        Pixels::new(out, (wide, high), wide * self.deep, self.deep, 1)
    }
}

/// A row of pixels, blue first and multiplied by alpha.
fn shades<const D: usize>(from: &[u8], out: &mut [u8]) {
    for (p, o) in from.as_chunks::<D>().0.iter().zip(out.as_chunks_mut::<4>().0) {
        if D == 3 {
            *o = [p[2], p[1], p[0], 255];
        } else {
            let a = u32::from(p[3]);
            let by = |v: u8| (u32::from(v) * a / 255) as u8;
            *o = [by(p[2]), by(p[1]), by(p[0]), p[3]];
        }
    }
}

/// One pixel for each square of several rows. Colours count as much as they can be seen, which is what is wanted here.
fn squares<'a, const D: usize>(rows: impl ExactSizeIterator<Item = &'a [u8]>, step: usize, out: &mut [u8]) {
    let tall = rows.len() as u32;
    let mut sums = vec![[0u32; 4]; out.len() / 4];
    let mut wide = 0;
    for line in rows {
        let pixels = line.as_chunks::<D>().0;
        wide = pixels.len();
        for (square, sum) in pixels.chunks(step).zip(&mut sums) {
            for p in square {
                let a = if D == 3 { 1 } else { u32::from(p[3]) };
                (0..3).for_each(|i| sum[i] += u32::from(p[i]) * a);
                sum[3] += a;
            }
        }
    }
    for (i, (s, o)) in sums.iter().zip(out.as_chunks_mut::<4>().0).enumerate() {
        let count = tall * step.min(wide - i * step) as u32;
        let by = if D == 3 { count } else { count * 255 };
        *o = [(s[2] / by) as u8, (s[1] / by) as u8, (s[0] / by) as u8, if D == 3 { 255 } else { (s[3] / count) as u8 }];
    }
}

/// What a file looks like inside, as far as writing it again needs to know.
pub struct Source {
    pub pixels: Pixels,
    /// The parts of the file that are kept: colours, camera, place, names.
    head: keep::Head,
    /// Of a JPEG that is written, when somebody chose it.
    quality: Option<u8>,
}

/// Reads the whole picture with its own colours: what GTK reads has been turned into sRGB on some systems, which would
/// not fit the profile that stays in the file. `other` reads the formats that are neither JPEG nor PNG.
pub fn read(file: &Path, other: fn(&Path) -> Result<Pixels>) -> Result<Source> {
    let damaged = t!("This picture is damaged, so it was left alone");
    let large = t!("This picture is too large to be changed here");
    let mut start = [0; 8];
    std::io::Read::read_exact(&mut std::fs::File::open(file)?, &mut start).context(damaged)?;
    if start.starts_with(b"\xff\xd8") {
        let bytes = std::fs::read(file)?;
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB).set_max_width(65_535).set_max_height(65_535);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(&bytes[..]), options);
        decoder.decode_headers().ok().context(damaged)?;
        let (w, h) = decoder.dimensions().context(damaged)?;
        if w as u64 * h as u64 > MOST {
            bail!(large);
        }
        let pixels = decoder.decode().ok().context(damaged)?;
        let head = keep::Head::of_jpeg(&bytes);
        let pixels = Pixels::new(pixels, (w, h), w * 3, 3, head.lies).context(damaged)?;
        return Ok(Source { pixels, head, quality: None });
    }
    if &start == b"\x89PNG\r\n\x1a\n" {
        let head = keep::Head::of_png(BufReader::new(std::fs::File::open(file)?)).context(damaged)?;
        let Some((bytes, (w, h), deep, _)) = unpacked(BufReader::with_capacity(1 << 18, std::fs::File::open(file)?)).ok().context(damaged)? else { bail!(large) };
        let pixels = Pixels::new(bytes, (w, h), w * deep, deep, head.lies).context(damaged)?;
        return Ok(Source { pixels, head, quality: None });
    }
    Ok(Source { pixels: other(file)?, head: keep::Head::default(), quality: None })
}

// ---- the look

/// A part of the picture as it lies now, in pixels from its middle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// How the picture is laid: turned by quarters, then mirrored, then by the small angle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub quarters: i32,
    pub mirrored: bool,
    /// Degrees, clockwise.
    pub angle: f64,
    /// None: all that the angle leaves.
    pub crop: Option<Area>,
    /// Each from -1 to 1.
    pub light: f64,
    pub contrast: f64,
    pub colour: f64,
}

impl Look {
    /// The size when nothing is cut and the angle is not counted.
    pub fn whole(&self, (w, h): (f64, f64)) -> (f64, f64) {
        if self.quarters % 2 == 0 { (w, h) } else { (h, w) }
    }

    pub fn turn(&mut self, clockwise: bool) {
        let by = if clockwise { 1 } else { -1 };
        self.quarters = (self.quarters + if self.mirrored { -by } else { by }).rem_euclid(4);
        self.crop = self.crop.map(|a| if clockwise { Area { x: -a.y - a.h, y: a.x, w: a.h, h: a.w } } else { Area { x: a.y, y: -a.x - a.w, w: a.h, h: a.w } });
    }

    pub fn mirror(&mut self) {
        self.mirrored = !self.mirrored;
        self.angle = -self.angle;
        self.crop = self.crop.map(|a| Area { x: -a.x - a.w, ..a });
    }

    /// From a pixel of the picture to its place from the middle: x' = m0 x + m2 y + m4, y' = m1 x + m3 y + m5.
    pub fn matrix(&self, (w, h): (f64, f64)) -> [f64; 6] {
        let (qx, qy) = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)][self.quarters.rem_euclid(4) as usize];
        let flip = if self.mirrored { -1.0 } else { 1.0 };
        // Exact when there is no angle, so that pixels stay pixels.
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let put = |x: f64, y: f64| (cos * x * flip - sin * y, sin * x * flip + cos * y);
        let (a, b) = put(qx, qy);
        let (c, d) = put(-qy, qx);
        [a, b, c, d, -(a * w + c * h) / 2.0, -(b * w + d * h) / 2.0]
    }

    /// How much smaller an area must be, around its middle, to lie within the turned picture.
    fn room(&self, size: (f64, f64), a: Area) -> f64 {
        let (w, h) = self.whole(size);
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let (x, y) = (a.x + a.w / 2.0, a.y + a.h / 2.0);
        let (x, y) = ((x * cos + y * sin).abs(), (y * cos - x * sin).abs());
        let (rw, rh) = ((cos.abs() * a.w + sin.abs() * a.h) / 2.0, (sin.abs() * a.w + cos.abs() * a.h) / 2.0);
        ((w / 2.0 - x) / rw).min((h / 2.0 - y) / rh)
    }

    pub fn holds(&self, size: (f64, f64), a: Area) -> bool {
        a.w >= 1.0 && a.h >= 1.0 && self.room(size, a) >= 1.0 - 1e-9
    }

    /// What is left of the picture, in whole pixels.
    pub fn area(&self, size: (f64, f64)) -> Area {
        let (w, h) = self.whole(size);
        let mut a = self.crop.unwrap_or(Area { x: -w / 2.0, y: -h / 2.0, w, h });
        let by = self.room(size, a).clamp(0.0, 1.0);
        if by < 1.0 {
            a = Area { x: a.x + a.w * (1.0 - by) / 2.0, y: a.y + a.h * (1.0 - by) / 2.0, w: a.w * by, h: a.h * by };
        }
        // Whole pixels, counted from the corner. Both sides lose the same, so that a square stays one.
        let (left, top) = (a.x + w / 2.0, a.y + h / 2.0);
        let (mut wide, mut high) = ((a.w + 1e-6).floor().max(1.0), (a.h + 1e-6).floor().max(1.0));
        let whole = |n: f64| (n - n.round()).abs() < 1e-6;
        let (x, y) = if self.angle == 0.0 {
            (left.round().clamp(0.0, (w - wide).max(0.0)), top.round().clamp(0.0, (h - high).max(0.0)))
        } else {
            // Inwards, or a corner would leave the picture.
            if !whole(left) || !whole(top) {
                (wide, high) = ((wide - 1.0).max(1.0), (high - 1.0).max(1.0));
            }
            ((left - 1e-6).ceil(), (top - 1e-6).ceil())
        };
        Area { x: x - w / 2.0, y: y - h / 2.0, w: wide, h: high }
    }

    /// Three rows for red, green and blue, and what is added. The same sums are done by the graphics card for the screen.
    pub fn tone(&self) -> Option<([[f32; 3]; 3], [f32; 3])> {
        if self.light == 0.0 && self.contrast == 0.0 && self.colour == 0.0 {
            return None;
        }
        let bright = (self.light * 0.9).exp2() as f32;
        let steep = if self.contrast >= 0.0 { 1.0 + self.contrast * 0.9 } else { 1.0 + self.contrast * 0.6 } as f32;
        let strong = if self.colour >= 0.0 { 1.0 + self.colour * 1.2 } else { 1.0 + self.colour } as f32;
        let grey = [0.2126f32, 0.7152, 0.0722];
        let row = |r: usize| std::array::from_fn(|c| (grey[c] * (1.0 - strong) + if r == c { strong } else { 0.0 }) * steep * bright);
        // The middle that contrast turns around is a little below half, where photos have theirs.
        Some((std::array::from_fn(row), [0.46 * (1.0 - steep); 3]))
    }

    /// Whether only quarter turns are asked for, which a JPEG can have without loss.
    fn only_turned(&self) -> bool {
        self.quarters != 0 && Look { quarters: 0, ..*self } == Look::default()
    }
}

pub fn toned(tone: &([[f32; 3]; 3], [f32; 3]), c: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|r| (tone.0[r][0] * c[0] + tone.0[r][1] * c[1] + tone.0[r][2] * c[2] + tone.1[r]).clamp(0.0, 1.0))
}

// ---- drawing it

/// Draws on finished rows: the pixels, four bytes each and not multiplied by alpha, and which row is the first.
pub type Paint<'a> = Box<dyn Fn(&mut [u8], usize) + 'a>;
/// Makes that for the full picture, whose pixels it may look at.
pub type Painter = Box<dyn Fn(&Pixels) -> Paint<'_> + Send>;

/// Rows of the finished picture, four bytes for each pixel.
struct Made<'a> {
    from: &'a Pixels,
    look: Look,
    area: Area,
    paint: Option<Paint<'a>>,
}

impl<'a> Made<'a> {
    fn new(from: &'a Pixels, look: &Look, painter: Option<&'a Painter>) -> Self {
        let area = look.area((from.wide as f64, from.high as f64));
        Made { from, look: *look, area, paint: painter.map(|p| p(from)) }
    }

    fn size(&self) -> (usize, usize) {
        (self.area.w as usize, self.area.h as usize)
    }

    fn rows(&self, first: usize, out: &mut [u8]) {
        let (p, a) = (self.from, self.area);
        let size = (p.wide as f64, p.high as f64);
        let [ma, mb, mc, md, me, mf] = self.look.matrix(size);
        let det = ma * md - mb * mc;
        // Back from the finished picture to the one it comes from.
        let back = |x: f64, y: f64| {
            let (x, y) = (x - me, y - mf);
            ((md * x - mc * y) / det, (ma * y - mb * x) / det)
        };
        let tone = self.look.tone();
        let exact = self.look.angle == 0.0;
        out.par_chunks_exact_mut(a.w as usize * 4).enumerate().for_each(|(row, line)| {
            let y = a.y + (first + row) as f64 + 0.5;
            let (from, to) = (back(a.x + 0.5, y), back(a.x + 1.5, y));
            let step = (to.0 - from.0, to.1 - from.1);
            for (i, o) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (from.0 + step.0 * i as f64, from.1 + step.1 * i as f64);
                if exact {
                    let c = p.at((x.max(0.0) as usize).min(p.wide - 1), (y.max(0.0) as usize).min(p.high - 1));
                    *o = [c[0], c[1], c[2], if p.deep == 4 { c[3] } else { 255 }];
                } else {
                    *o = smooth(p, x - 0.5, y - 0.5);
                }
                if let Some(tone) = &tone {
                    let c = toned(tone, [o[0], o[1], o[2]].map(|v| f32::from(v) / 255.0));
                    (0..3).for_each(|n| o[n] = (c[n] * 255.0 + 0.5) as u8);
                }
            }
        });
        if let Some(paint) = &self.paint {
            paint(out, first);
        }
    }
}

/// Between the pixels, by the curve through four of them each way, which stays sharper than a straight line.
fn smooth(p: &Pixels, x: f64, y: f64) -> [u8; 4] {
    let weights = |t: f32| {
        let (a, b) = (t * t, t * t * t);
        [(-t + 2.0 * a - b) / 2.0, (2.0 - 5.0 * a + 3.0 * b) / 2.0, (t + 4.0 * a - 3.0 * b) / 2.0, (b - a) / 2.0]
    };
    let (left, top) = (x.floor(), y.floor());
    let (wx, wy) = (weights((x - left) as f32), weights((y - top) as f32));
    let place = |from: f64, i: usize, all: usize| (from + i as f64 - 1.0).clamp(0.0, all as f64 - 1.0) as usize;
    let columns: [usize; 4] = std::array::from_fn(|i| place(left, i, p.wide));
    let mut sum = [0f32; 4];
    for (j, wy) in wy.iter().enumerate() {
        let row = place(top, j, p.high);
        for (column, wx) in columns.iter().zip(&wx) {
            let c = p.at(*column, row);
            let alpha = if p.deep == 4 { f32::from(c[3]) / 255.0 } else { 1.0 };
            let w = wx * wy * alpha;
            (0..3).for_each(|n| sum[n] += f32::from(c[n]) * w);
            sum[3] += w;
        }
    }
    if sum[3] <= 0.002 {
        return [0; 4];
    }
    let one = |v: f32| (v / sum[3] + 0.5).clamp(0.0, 255.0) as u8;
    [one(sum[0]), one(sum[1]), one(sum[2]), (sum[3] * 255.0 + 0.5).min(255.0) as u8]
}

/// All of the finished picture in memory, for the clipboard: width, height and four bytes for each pixel.
pub fn whole(source: &Source, look: &Look, painter: Option<&Painter>) -> (usize, usize, Vec<u8>) {
    let made = Made::new(&source.pixels, look, painter);
    let (w, h) = made.size();
    let mut out = vec![0; w * h * 4];
    made.rows(0, &mut out);
    (w, h, out)
}

// ---- writing it

fn ending(file: &Path) -> String {
    file.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Whether a picture with this name can be written, by its ending. Takes a moment the first time.
pub fn writes(file: &Path) -> bool {
    match ending(file).as_str() {
        "jpg" | "jpeg" | "jpe" | "png" => true,
        end @ ("webp" | "bmp" | "tif" | "tiff") => Tools::get().paints(if end == "tif" { "tiff" } else { end }),
        _ => false,
    }
}

/// Whether the file is one picture of a kind that can be written. Several frames would become one.
pub fn may_replace(file: &Path) -> bool {
    writes(file) && !moves(file)
}

/// Whether there is more than one frame or page in it.
fn moves(file: &Path) -> bool {
    use std::io::Read;
    let mut head = vec![];
    if std::fs::File::open(file).and_then(|f| f.take(256 << 10).read_to_end(&mut head)).is_err() {
        return false;
    }
    let has = |mark: &[u8]| memchr::memmem::find(&head, mark).is_some();
    match () {
        _ if head.starts_with(b"\x89PNG") => has(b"acTL"),
        _ if head.starts_with(b"RIFF") => has(b"ANIM"),
        _ if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") => keep::pages(file) > 1,
        _ => false,
    }
}

/// Writes the finished picture to `to`, in the format its ending says.
fn write(source: &Source, look: &Look, painter: Option<&Painter>, to: &Path, cancel: &Cancel) -> Result<()> {
    let made = Made::new(&source.pixels, look, painter);
    let (w, h) = made.size();
    let head = &source.head;
    match ending(to).as_str() {
        "jpg" | "jpeg" | "jpe" => {
            if w > 65_535 || h > 65_535 {
                bail!(t!("A JPEG can’t have more than 65,535 pixels on a side. Save it as PNG."));
            }
            let mut out = vec![];
            let mut encoder = jpeg_encoder::Encoder::new(&mut out, source.quality.unwrap_or(head.quality.unwrap_or(0).max(QUALITY)));
            // Thin coloured lines need all of their colour.
            let fine = if source.quality.is_some() { painter.is_some() } else { painter.is_some() || head.fine };
            encoder.set_sampling_factor(if fine { jpeg_encoder::SamplingFactor::F_1_1 } else { jpeg_encoder::SamplingFactor::F_2_2 });
            encoder.encode_image(Rows { made: &made, band: RefCell::default(), size: (w, h), cancel }).context(t!("The picture could not be written"))?;
            if cancel.is_cancelled() {
                bail!(t!("Cancelled"));
            }
            let mut file = BufWriter::new(std::fs::File::create(to)?);
            let (first, rest) = head.jpeg_parts(&out, (w as u32, h as u32));
            file.write_all(&first)?;
            file.write_all(rest)?;
            file.flush()?;
            file.get_ref().sync_all()?;
        }
        "png" => {
            let mut file = BufWriter::with_capacity(1 << 18, std::fs::File::create(to)?);
            let mut encoder = png::Encoder::new(&mut file, w as u32, h as u32);
            let clear = source.pixels.deep == 4;
            encoder.set_color(if clear { png::ColorType::Rgba } else { png::ColorType::Rgb });
            encoder.set_compression(if w * h > 12_000_000 { png::Compression::Fast } else { png::Compression::Balanced });
            let mut writer = encoder.write_header()?;
            for (name, data) in head.png_parts((w as u32, h as u32)) {
                writer.write_chunk(png::chunk::ChunkType(name), &data)?;
            }
            let mut stream = writer.stream_writer_with_size(1 << 20)?;
            let mut band = vec![0; BAND * w * 4];
            for first in (0..h).step_by(BAND) {
                if cancel.is_cancelled() {
                    bail!(t!("Cancelled"));
                }
                let band = &mut band[..BAND.min(h - first) * w * 4];
                made.rows(first, band);
                if clear {
                    stream.write_all(band)?;
                } else {
                    stream.write_all(&band.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect::<Vec<_>>())?;
                }
            }
            stream.finish()?;
            drop(writer);
            file.flush()?;
            file.get_ref().sync_all()?;
        }
        end if writes(to) => {
            let magick = Tools::get().magick.as_ref().context(t!("Install ImageMagick to save this kind of picture"))?;
            let middle = to.with_file_name("middle.png");
            write(source, look, painter, &middle, cancel)?;
            let mut command = Command::new(magick);
            command.arg(&middle);
            if end == "webp" {
                command.args(["-quality", &QUALITY.to_string()]);
            } else if end != "bmp" {
                command.args(["-compress", "zip"]);
            }
            let done = command.arg(to).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
            if !done.success() || std::fs::metadata(to).map_or(0, |m| m.len()) == 0 {
                bail!(t!("ImageMagick could not write this kind of picture. Save it as PNG."));
            }
        }
        _ => bail!(t!("Pictures can be saved as PNG and JPEG. Choose a name that ends in .png or .jpg.")),
    }
    Ok(())
}

/// Hands the encoder one row after the other.
struct Rows<'a> {
    made: &'a Made<'a>,
    band: RefCell<(Option<usize>, Vec<u8>)>,
    size: (usize, usize),
    cancel: &'a Cancel,
}

impl jpeg_encoder::ImageBuffer for Rows<'_> {
    fn get_jpeg_color_type(&self) -> jpeg_encoder::JpegColorType {
        jpeg_encoder::JpegColorType::Ycbcr
    }

    fn width(&self) -> u16 {
        self.size.0 as u16
    }

    fn height(&self) -> u16 {
        self.size.1 as u16
    }

    fn fill_buffers(&self, y: u16, buffers: &mut [Vec<u8>; 4]) {
        let (w, h) = self.size;
        let (y, first) = (usize::from(y), usize::from(y) / BAND * BAND);
        let (have, band) = &mut *self.band.borrow_mut();
        if *have != Some(first) {
            *have = Some(first);
            band.resize(BAND.min(h - first) * w * 4, 0);
            // Nobody waits for the rest, so it may be anything.
            if !self.cancel.is_cancelled() {
                self.made.rows(first, band);
            }
        }
        for p in band[(y - first) * w * 4..][..w * 4].as_chunks::<4>().0 {
            // This format has no transparency: what shows through is white.
            let on = |v: u8| if p[3] == 255 { v } else { ((u32::from(v) * u32::from(p[3]) + 255 * (255 - u32::from(p[3])) + 127) / 255) as u8 };
            let (y, cb, cr) = jpeg_encoder::rgb_to_ycbcr(on(p[0]), on(p[1]), on(p[2]));
            buffers[0].push(y);
            buffers[1].push(cb);
            buffers[2].push(cr);
        }
    }
}

/// Puts the changed picture in the place of its file, which goes to the trash. Returns the steps that undo it.
pub fn save(file: &Path, look: &Look, painter: Option<&Painter>, other: fn(&Path) -> Result<Pixels>, cancel: &Cancel) -> Result<Vec<Step>> {
    let real = file.canonicalize()?;
    if painter.is_none() && look.only_turned() && look.quarters != 2 && picture::can_turn(&real.to_string_lossy()) {
        return picture::turn(&real, look.quarters == 1, cancel);
    }
    archive::rewrite(&real, |part| write(&read(&real, other)?, look, painter, part, cancel))
}

/// Writes it under another name. What is there already goes to the trash: the file dialog has asked.
pub fn save_as(file: &Path, to: &Path, look: &Look, painter: Option<&Painter>, other: fn(&Path) -> Result<Pixels>, cancel: &Cancel) -> Result<()> {
    if !writes(to) {
        bail!(t!("Pictures can be saved as PNG and JPEG. Choose a name that ends in .png or .jpg."));
    }
    archive::write_new(to, |part| write(&read(file, other)?, look, painter, part, cancel))
}

/// How a copy differs from its picture.
pub struct Copy<'a> {
    /// From the old size to the new one.
    pub size: &'a dyn Fn((usize, usize)) -> (usize, usize),
    pub quality: u8,
    /// Camera, place, date and names. The colours stay right in any case.
    pub keep: bool,
    /// Draws on it, once it has its new size.
    pub painter: Option<Painter>,
}

/// Writes a copy as JPEG or PNG to a file that is not there yet.
pub fn copy(file: &Path, to: &Path, how: &Copy, other: fn(&Path) -> Result<Pixels>, cancel: &Cancel) -> Result<()> {
    let mut source = read(file, other)?;
    let old = (source.pixels.wide, source.pixels.high);
    let new = (how.size)(old);
    if new != old {
        source.pixels = source.pixels.resized(new.0.max(1), new.1.max(1)).context(t!("This picture is too large to be changed here"))?;
    }
    if cancel.is_cancelled() {
        bail!(t!("Cancelled"));
    }
    source.quality = Some(how.quality);
    if !how.keep {
        source.head = source.head.only_colours();
    }
    write(&source, &Look::default(), how.painter.as_ref(), to, cancel)
}

#[cfg(test)]
mod tests;
