//! Reads pictures, small first. However large one is, only so much of it is ever held:
//! a small version of all of it, and the part on the screen as sharp as the screen can show.

use anyhow::Context;
use obsidra_core::retouch::Pixels;
use obsidra_core::t;
use crate::thumbs;
use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use obsidra_core::Cancel;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

/// More pixels than this are never decoded at once: 256 MB of memory.
const FULL: i64 = 64_000_000;
/// The longer side of the small version, enough for a window on most screens.
const BASE: i32 = 2560;
/// The longest side of a part that is drawn or cut out for the screen.
const PART: f64 = 4096.0;
/// Text of a drawing; larger ones are drawn once and not again for every zoom.
const DRAWING: usize = 20 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum How {
    /// Can be read as a whole.
    Whole,
    /// A drawing, which has no pixels of its own.
    Drawn,
    /// Too large: read row by row, keeping only what is asked for.
    Rows,
    /// Nothing sharper than the small version can be had.
    Small,
}

#[derive(Clone)]
pub struct Loaded {
    pub base: gdk::Texture,
    /// As it stands on the screen, the right way up.
    pub size: (i32, i32),
    pub alpha: bool,
    pub how: How,
}

impl Loaded {
    /// A picture that is no file of its own, such as a cover.
    pub fn of(base: gdk::Texture) -> Self {
        Loaded { size: (base.width(), base.height()), base, alpha: false, how: How::Small }
    }
}

/// A part of the picture, in its own pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Part {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub fn texture(pixbuf: &gdk_pixbuf::Pixbuf) -> gdk::Texture {
    let format = if pixbuf.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    gdk::MemoryTexture::new(pixbuf.width(), pixbuf.height(), format, &pixbuf.read_pixel_bytes(), pixbuf.rowstride() as usize).upcast()
}

fn upright(p: gdk_pixbuf::Pixbuf) -> gdk_pixbuf::Pixbuf {
    p.apply_embedded_orientation().unwrap_or(p)
}

/// The package that reads a format, for people whose system lacks it.
fn package(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "heic" | "heif" | "hif" => "libheif",
        "avif" => "libavif",
        "jxl" => "libjxl",
        "webp" => "webp-pixbuf-loader",
        "svg" | "svgz" => "librsvg",
        "jp2" | "j2k" | "tif" | "tiff" => "ImageMagick",
        "psd" | "xcf" | "exr" | "dds" => "ImageMagick",
        "cr2" | "cr3" | "crw" | "nef" | "arw" | "dng" | "orf" | "rw2" | "raf" | "pef" | "srw" => "libopenraw",
        _ => return None,
    })
}

/// The format and the size in pixels, from the first bytes: the library may decode everything to tell.
fn measure(path: &Path) -> Option<(String, i32, i32)> {
    header(&mut std::io::BufReader::new(std::fs::File::open(path).ok()?)).or_else(|| {
        let (format, w, h) = gdk_pixbuf::Pixbuf::file_info(path)?;
        Some((format.name().unwrap_or_default().to_lowercase(), w, h))
    })
}

fn header(file: &mut (impl Read + Seek)) -> Option<(String, i32, i32)> {
    let mut head = [0; 24];
    file.read_exact(&mut head).ok()?;
    let sized = |name: &str, w: u32, h: u32| Some((name.to_owned(), i32::try_from(w).ok().filter(|w| *w > 0)?, i32::try_from(h).ok().filter(|h| *h > 0)?));
    if head.starts_with(b"\x89PNG\r\n\x1a\n") && &head[12..16] == b"IHDR" {
        let number = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        return sized("png", number(16), number(20));
    }
    if !head.starts_with(b"\xff\xd8\xff") {
        return None;
    }
    file.seek(SeekFrom::Start(2)).ok()?;
    // Each part says how long it is; one of the first few dozen has the size.
    for _ in 0..500 {
        let mut mark = [0; 4];
        file.read_exact(&mut mark).ok()?;
        let long = i64::from(u16::from_be_bytes([mark[2], mark[3]]));
        match mark[1] {
            _ if mark[0] != 0xff || long < 2 => return None,
            0xc0..=0xcf if !matches!(mark[1], 0xc4 | 0xc8 | 0xcc) => {
                let mut size = [0; 5];
                file.read_exact(&mut size).ok()?;
                return sized("jpeg", u32::from(u16::from_be_bytes([size[3], size[4]])), u32::from(u16::from_be_bytes([size[1], size[2]])));
            }
            _ => _ = file.seek(SeekFrom::Current(long - 2)).ok()?,
        }
    }
    None
}

pub fn base(path: &Path, cancel: &Cancel) -> Result<Loaded, String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if std::fs::File::open(path).is_err() {
        return Err(t!("This file can’t be read. It may be gone, or you may not have permission.").into());
    }
    let Some((name, w, h)) = measure(path) else {
        // Another program may know the format well enough for a small picture.
        if let Some(p) = thumbs::large(path) {
            return Ok(Loaded { size: (p.width(), p.height()), alpha: p.has_alpha(), base: texture(&p), how: How::Small });
        }
        return Err(match package(&ext) {
            Some(package) => t!("Your system can’t read this kind of picture yet. Install the package {package} and open it again. If you have it already, the file is damaged.", package),
            None => t!("This picture can’t be shown. The file may be damaged.").into(),
        });
    };
    let damaged = |_| t!("This picture can’t be shown. The file may be damaged.").to_owned();
    if name.contains("svg") {
        let (w, h) = if w > 0 && h > 0 { (w, h) } else { (512, 512) };
        let p = gdk_pixbuf::Pixbuf::from_file_at_scale(path, 1600, 1600, true).map_err(damaged)?;
        return Ok(Loaded { base: texture(&p), size: (w, h), alpha: true, how: How::Drawn });
    }
    if i64::from(w) * i64::from(h) > FULL {
        if let Some(rows) = Rows::open(path, Err(w.max(h) / BASE)) {
            let turned = obsidra_core::shot::upright(path);
            let step = rows.wide.max(rows.high).div_ceil(BASE as usize);
            let all = Part { x: 0.0, y: 0.0, w: rows.wide as f64, h: rows.high as f64 };
            let p = upright_by(rows.part(all, step, cancel).ok_or(t!("This picture can’t be shown. The file may be damaged."))?, turned);
            // shortcut: a very large photo that has to be turned stays as sharp as its small version; turn the parts too when somebody misses it.
            let how = if turned == 1 { How::Rows } else { How::Small };
            let size = if turned > 4 { (h, w) } else { (w, h) };
            return Ok(Loaded { base: texture(&p), size, alpha: p.has_alpha(), how });
        }
        if name != "jpeg" {
            return Err(t!("This picture is too large to show here: {w} × {h} pixels.", w, h));
        }
        // The reader of this format can skip pixels itself.
        let p = upright(gdk_pixbuf::Pixbuf::from_file_at_scale(path, BASE, BASE, true).map_err(damaged)?);
        let size = if (p.width() > p.height()) == (w > h) { (w, h) } else { (h, w) };
        return Ok(Loaded { base: texture(&p), size, alpha: p.has_alpha(), how: How::Small });
    }
    let small = w <= BASE && h <= BASE;
    let p = if small { gdk_pixbuf::Pixbuf::from_file(path) } else { gdk_pixbuf::Pixbuf::from_file_at_scale(path, BASE, BASE, true) }.map_err(damaged)?;
    let raw = (p.width() >= p.height(), w >= h);
    let p = upright(p);
    let turned = raw.0 != (p.width() >= p.height()) || (small && (p.width(), p.height()) == (h, w));
    Ok(Loaded { base: texture(&p), size: if turned { (h, w) } else { (w, h) }, alpha: p.has_alpha(), how: How::Whole })
}

fn upright_by(p: gdk_pixbuf::Pixbuf, turned: u32) -> gdk_pixbuf::Pixbuf {
    p.set_option("orientation", &turned.to_string());
    upright(p)
}

/// All pixels, when they are not too many.
pub fn whole(path: &Path) -> Option<gdk::Texture> {
    let (_, w, h) = measure(path)?;
    (i64::from(w) * i64::from(h) <= FULL).then(|| gdk_pixbuf::Pixbuf::from_file(path).ok().map(|p| texture(&upright(p)))).flatten()
}

/// A part, with at least `scale` pixels for each of its own. Says which part it really is.
pub fn part(path: &Path, how: How, size: (i32, i32), want: Part, scale: f64, cancel: &Cancel) -> Option<(Part, gdk::Texture)> {
    let all = Part { x: 0.0, y: 0.0, w: f64::from(size.0), h: f64::from(size.1) };
    match how {
        How::Whole => Some((all, whole(path)?)),
        How::Small => None,
        How::Rows => {
            let step = ((1.0 / scale).floor().max(1.0)).max((want.w.max(want.h) / PART).ceil());
            // Whole steps, so that the parts fit the pixels.
            let (x, y) = ((want.x / step).floor() * step, (want.y / step).floor() * step);
            let part = Part { x, y, w: (want.w / step).ceil().max(1.0) * step, h: (want.h / step).ceil().max(1.0) * step };
            let part = Part { w: part.w.min(all.w - x), h: part.h.min(all.h - y), ..part };
            let p = Rows::open(path, Ok(part))?.part(part, step as usize, cancel)?;
            Some((part, texture(&p)))
        }
        How::Drawn => {
            let text = drawing(path)?;
            let scale = scale.min(PART / want.w.max(want.h));
            let out = ((want.w * scale).ceil().max(1.0), (want.h * scale).ceil().max(1.0));
            let text = nested(&text, (all.w, all.h), want, out)?;
            let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(text.into_bytes()));
            let p = gdk_pixbuf::Pixbuf::from_stream(&stream, gio::Cancellable::NONE).ok()?;
            Some((want, texture(&p)))
        }
    }
}

fn drawing(path: &Path) -> Option<String> {
    let mut bytes = vec![];
    std::fs::File::open(path).ok()?.take(DRAWING as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let packed = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
        let open = gio::ConverterInputStream::new(&packed, &gio::ZlibDecompressor::new(gio::ZlibCompressorFormat::Gzip));
        bytes = vec![];
        // Read by the piece, as a small file can unpack to gigabytes.
        while bytes.len() <= DRAWING {
            let piece = open.read_bytes(1 << 20, gio::Cancellable::NONE).ok()?;
            if piece.is_empty() {
                break;
            }
            bytes.extend_from_slice(&piece);
        }
    }
    if bytes.len() > DRAWING { None } else { String::from_utf8(bytes).ok() }
}

/// Where the root tag of a drawing begins and ends.
fn root(svg: &str) -> Option<(usize, usize)> {
    let mut at = 0;
    loop {
        at += svg[at..].find('<')?;
        let rest = &svg[at..];
        let skip = if rest.starts_with("<!--") {
            rest.find("-->")? + 3
        } else if rest.starts_with("<?") {
            rest.find("?>")? + 2
        } else if rest.starts_with("<!") {
            let end = rest.find('>')?;
            match rest.find('[').filter(|b| *b < end) {
                Some(open) => open + rest[open..].find(']')? + 1,
                None => end + 1,
            }
        } else if rest.strip_prefix("<svg").is_some_and(|r| r.starts_with(|c: char| c.is_whitespace() || c == '>')) {
            let mut quote = None;
            let end = rest.char_indices().find(|(_, c)| {
                match quote {
                    Some(q) if q == *c => quote = None,
                    None if matches!(c, '"' | '\'') => quote = Some(*c),
                    None => return *c == '>',
                    _ => {}
                }
                false
            })?;
            return (!rest[..end.0].ends_with('/')).then_some((at, at + end.0));
        } else {
            return None;
        };
        at += skip;
    }
}

/// The drawing inside another one that shows only a part of it.
fn nested(svg: &str, (w, h): (f64, f64), part: Part, out: (f64, f64)) -> Option<String> {
    static SIZE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"\s(?:width|height|x|y)\s*=\s*(?:"[^"]*"|'[^']*')"#).expect("a valid expression"));
    let (start, end) = root(svg)?;
    let tag = SIZE.replace_all(&svg[start..end], "");
    let frame = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"{} {} {} {}\">", out.0, out.1, part.x, part.y, part.w, part.h);
    Some(format!("{}{frame}{tag} x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\"{}</svg>", &svg[..start], &svg[end..]))
}

// ---- row by row

static DJPEG: LazyLock<Option<std::path::PathBuf>> = LazyLock::new(|| glib::find_program_in_path("djpeg"));

type Next = Box<dyn FnMut(&mut Vec<u8>) -> Option<()>>;

/// A picture that comes one row of pixels after the other.
struct Rows {
    wide: usize,
    high: usize,
    /// Bytes for each pixel: 1 grey, 2 with alpha, 3 colours, 4 with alpha.
    deep: usize,
    /// How many columns and rows were left out on the left and above.
    from: (usize, usize),
    next: Next,
}

struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Rows {
    /// PNG here, JPEG through djpeg when that is installed. For all of a picture, says how many times smaller it may be.
    fn open(path: &Path, only: Result<Part, i32>) -> Option<Self> {
        let mut head = [0; 4];
        std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
        if head.starts_with(b"\xff\xd8") { Self::jpeg(path, only) } else { Self::png(path) }
    }

    fn png(path: &Path) -> Option<Self> {
        let mut decoder = png::Decoder::new(std::io::BufReader::with_capacity(1 << 18, std::fs::File::open(path).ok()?));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().ok()?;
        let info = reader.info();
        // Its rows come in several rounds, and only all of them together are the picture.
        if info.interlaced {
            return None;
        }
        let (wide, high) = (info.width as usize, info.height as usize);
        let deep = reader.output_color_type().0.samples();
        Some(Rows { wide, high, deep, from: (0, 0), next: Box::new(move |out| {
            let row = reader.next_row().ok()??;
            out.clear();
            out.extend_from_slice(row.data());
            Some(())
        }) })
    }

    fn jpeg(path: &Path, only: Result<Part, i32>) -> Option<Self> {
        let mut command = Command::new(DJPEG.as_ref()?);
        command.args(["-ppm", "-maxmemory", "200000"]);
        let mut from = (0, 0);
        match only {
            Ok(p) => {
                command.args(["-crop", &format!("{}x{}+{}+{}", p.w, p.h, p.x, p.y)]);
                from.1 = p.y as usize;
            }
            Err(smaller) => _ = command.args(["-scale", [(8, "1/8"), (4, "1/4"), (2, "1/2")].into_iter().find(|s| s.0 <= smaller).map_or("1/1", |s| s.1)]),
        }
        let mut program = Program(command.arg(path).stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped()).spawn().ok()?);
        let mut out = std::io::BufReader::with_capacity(1 << 18, program.0.stdout.take()?);
        // "P6", width, height and 255, each followed by one blank; "P5" is grey.
        let mut words = vec![];
        while words.len() < 4 {
            let mut word = vec![];
            let mut byte = [0];
            while out.read_exact(&mut byte).is_ok() && !byte[0].is_ascii_whitespace() && word.len() < 12 {
                word.push(byte[0]);
            }
            words.push(String::from_utf8(word).ok()?);
        }
        let deep = if words[0] == "P6" { 3 } else { 1 };
        let (wide, high): (usize, usize) = (words[1].parse().ok()?, words[2].parse().ok()?);
        if wide == 0 || wide > 70_000 {
            return None;
        }
        if let Ok(p) = only {
            // It cuts only between the blocks of the picture, so there may be some columns more on the left.
            from.0 = (p.x as usize + p.w as usize).saturating_sub(wide);
        }
        Some(Rows { wide, high, deep, from, next: Box::new(move |row| {
            let _alive = &program;
            row.resize(wide * deep, 0);
            out.read_exact(row).ok()
        }) })
    }

    /// One pixel for each square of `step` pixels of a part. What is missing at the end of a damaged file stays empty.
    fn part(mut self, part: Part, step: usize, cancel: &Cancel) -> Option<gdk_pixbuf::Pixbuf> {
        let (x, y) = ((part.x as usize).checked_sub(self.from.0)?, (part.y as usize).checked_sub(self.from.1)?);
        let (w, h) = ((part.w as usize).min(self.wide.checked_sub(x)?), (part.h as usize).min(self.high.checked_sub(y)?));
        let (cols, rows) = (w.div_ceil(step), h.div_ceil(step));
        if cols == 0 || rows == 0 || cols * rows > FULL as usize {
            return None;
        }
        let alpha = self.deep.is_multiple_of(2);
        let deep = if alpha { 4 } else { 3 };
        let mut out = vec![0u8; cols * rows * deep];
        let mut sums = vec![0u32; cols * deep];
        let mut row = vec![];
        let mut some = false;
        for at in 0..y + h {
            if cancel.is_cancelled() {
                return None;
            }
            if (self.next)(&mut row).is_none() {
                break;
            }
            let Some(at) = at.checked_sub(y) else { continue };
            some = true;
            let pixels = row.chunks_exact(self.deep).skip(x).take(w);
            for (i, p) in pixels.enumerate() {
                let sum = &mut sums[i / step * deep..][..deep];
                let rgba = if self.deep < 3 { [p[0], p[0], p[0], p[self.deep - 1]] } else { [p[0], p[1], p[2], p[self.deep - 1]] };
                sum.iter_mut().zip(rgba).for_each(|(s, v)| *s += u32::from(v));
            }
            if (at + 1).is_multiple_of(step) || at + 1 == h {
                let tall = at % step + 1;
                let line = &mut out[at / step * cols * deep..][..cols * deep];
                for (i, (o, s)) in line.iter_mut().zip(&mut sums).enumerate() {
                    let count = tall * step.min(w - i / deep * step);
                    *o = (std::mem::take(s) as usize / count) as u8;
                }
            }
        }
        some.then(|| gdk_pixbuf::Pixbuf::from_mut_slice(out, gdk_pixbuf::Colorspace::Rgb, alpha, 8, cols as i32, rows as i32, (cols * deep) as i32))
    }
}

// ---- pictures that move

/// Sends the frames of an animation for as long as somebody takes them. There are never more than a few in memory.
#[allow(deprecated)] // GTK has no other animation reader that works without GStreamer.
pub fn play(path: &Path, out: &async_channel::Sender<(gdk::Texture, Duration)>) {
    let Some((_, w, h)) = gdk_pixbuf::Pixbuf::file_info(path) else { return };
    if i64::from(w) * i64::from(h) > FULL / 4 {
        return;
    }
    let Ok(animation) = gdk_pixbuf::PixbufAnimation::from_file(path) else { return };
    if animation.is_static_image() {
        return;
    }
    let mut now = std::time::SystemTime::now();
    let iter = animation.iter(Some(now));
    // None: this frame stays for good.
    while let Some(stay) = iter.delay_time() {
        let stay = stay.max(Duration::from_millis(20));
        let Some(frame) = iter.pixbuf().copy() else { return };
        if out.send_blocking((texture(&frame), stay)).is_err() {
            return;
        }
        now += stay;
        iter.advance(now);
    }
}

/// A drawing has no pixels of its own: its copy gets this many on the longer side.
pub const DRAWN: i32 = 2048;

/// Formats that are neither JPEG nor PNG, by GTK or whatever draws the small pictures.
pub fn pixels(path: &Path) -> anyhow::Result<Pixels> {
    let drawn = gdk_pixbuf::Pixbuf::file_info(path).is_some_and(|(f, ..)| f.name().is_some_and(|n| n.contains("svg")));
    let read = if drawn { gdk_pixbuf::Pixbuf::from_file_at_scale(path, DRAWN, DRAWN, true) } else { gdk_pixbuf::Pixbuf::from_file(path) };
    let p = read.ok().or_else(|| crate::thumbs::large(path)).context(t!("This picture can’t be read"))?;
    let lies = p.option("orientation").and_then(|o| o.parse().ok()).unwrap_or(1);
    Pixels::new(p.read_pixel_bytes().to_vec(), (p.width() as usize, p.height() as usize), p.rowstride() as usize, p.n_channels() as usize, lies).context(t!("This picture can’t be read"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_a_drawing() {
        let part = Part { x: 10.0, y: 20.0, w: 30.0, h: 40.0 };
        let cut = |svg: &str| nested(svg, (100.0, 200.0), part, (60.0, 80.0));
        let made = cut("<?xml version='1.0'?><!-- <svg> --><!DOCTYPE svg [ <!ENTITY a \"x>\"> ]>\n<svg width=\"10cm\" height='100%' viewBox=\"0 0 1 2\" stroke-width=\"3\"><g/></svg>\n").unwrap();
        assert_eq!(made, "<?xml version='1.0'?><!-- <svg> --><!DOCTYPE svg [ <!ENTITY a \"x>\"> ]>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"60\" height=\"80\" viewBox=\"10 20 30 40\"><svg viewBox=\"0 0 1 2\" stroke-width=\"3\" x=\"0\" y=\"0\" width=\"100\" height=\"200\"><g/></svg>\n</svg>");
        for bad in ["", "<", "<svg", "<svg/>", "<html><svg></svg>", "<!--", "<!DOCTYPE svg [", "<s:svg></s:svg>", "<svg a='>"] {
            assert_eq!(cut(bad), None, "{bad}");
        }
    }

    #[test]
    fn sizes_come_from_the_first_bytes() {
        let of = |bytes: &[u8]| header(&mut std::io::Cursor::new(bytes.to_vec()));
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x4e\x20\0\0\x36\xb0";
        assert_eq!(of(png), Some(("png".into(), 20000, 14000)));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xc4\0\x03x\xff\xc2\0\x0b\x08\x01\x02\x03\x04\x03zzzzzzzzz";
        assert_eq!(of(jpeg), Some(("jpeg".into(), 0x304, 0x102)));
        assert_eq!(of(&jpeg[..16]), None);
        assert_eq!(of(&[0xff; 64]), None);
        assert_eq!(of(b"GIF89a and so on, long enough"), None);
    }

    #[test]
    fn rows_become_smaller() {
        // 5 × 4 grey pixels: 0, 10, 20, … in each row, 100 more in the last two.
        let rows = || {
            let mut at = 0;
            Rows { wide: 5, high: 4, deep: 1, from: (0, 0), next: Box::new(move |out| {
                *out = (0..5).map(|x| x * 10 + if at < 2 { 0 } else { 100 }).collect();
                at += 1;
                (at <= 4).then_some(())
            }) }
        };
        let bytes = |p: gdk_pixbuf::Pixbuf| p.read_pixel_bytes().chunks(3).map(|c| c[0]).collect::<Vec<_>>();
        let all = Part { x: 0.0, y: 0.0, w: 5.0, h: 4.0 };
        let no = Cancel::default();
        assert_eq!(bytes(rows().part(all, 2, &no).unwrap()), [5, 25, 40, 105, 125, 140]);
        assert_eq!(bytes(rows().part(Part { x: 3.0, y: 1.0, w: 2.0, h: 2.0 }, 1, &no).unwrap()), [30, 40, 130, 140]);
        assert!(rows().part(Part { x: 6.0, y: 0.0, w: 1.0, h: 1.0 }, 1, &no).is_none());
        // It ends too soon.
        assert_eq!(rows().part(Part { h: 9.0, ..all }, 4, &no).unwrap().height(), 1);
    }
}
