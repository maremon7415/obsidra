//! Reads pictures, small first. However large one is, only so much of it is ever held:
//! a small version of all of it, and the part on the screen as sharp as the screen can show.

use anyhow::Context;
use obsidra_core::raster::{self, Found, icc};
use obsidra_core::retouch::Pixels;
use obsidra_core::t;
use crate::thumbs;
use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use obsidra_core::Cancel;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// More pixels than this are never decoded at once: 256 MB of memory.
const FULL: i64 = 64_000_000;
/// The longer side of the small version, enough for a window on most screens.
const BASE: i32 = 2560;
/// What a photo may be made smaller to without a second step: its reader knows halves, quarters and eighths.
const LEAST: i32 = 2000;
/// The longest side of a part that is drawn or cut out for the screen.
const PART: f64 = 4096.0;
/// Pixels of a picture that takes long enough for something to be shown before it.
const ROUGH: i64 = 6_000_000;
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
    pub full: Full,
}

/// All pixels once they were decoded. They stay here, and the graphics card gets only what is on the screen.
#[derive(Clone, Default)]
pub struct Full(Arc<Mutex<Option<Arc<Pixels>>>>);

impl Full {
    fn of(pixels: Pixels) -> Self {
        Full(Arc::new(Mutex::new(Some(Arc::new(pixels)))))
    }

    /// Decodes them the first time. Whoever comes second waits for the first instead of doing it again.
    fn get(&self, path: &Path) -> Option<Arc<Pixels>> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = whole(path).map(Arc::new);
        }
        slot.clone()
    }

    /// What is there without waiting.
    pub fn at_hand(&self) -> Option<Arc<Pixels>> {
        self.0.try_lock().ok()?.clone()
    }

    /// For a picture that is not looked at now: keeps them only if they are fewer bytes than `most`.
    pub fn forget(&self, most: usize) {
        // Somebody at work on it keeps it, and lets go of it soon.
        if let Ok(mut slot) = self.0.try_lock() {
            slot.take_if(|p| p.wide * p.high * p.deep > most);
        }
    }
}

impl Loaded {
    /// A picture that is no file of its own, such as a cover.
    pub fn of(base: gdk::Texture) -> Self {
        Loaded { size: (base.width(), base.height()), base, alpha: false, how: How::Small, full: Full::default() }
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

impl Part {
    pub fn holds(&self, other: &Part) -> bool {
        self.x <= other.x + 0.5 && self.y <= other.y + 0.5 && self.x + self.w >= other.x + other.w - 0.5 && self.y + self.h >= other.y + other.h - 0.5
    }

    /// Up to the edges of the pixels it cuts through.
    pub fn on_pixels(&self) -> Part {
        let (x, y) = (self.x.floor(), self.y.floor());
        Part { x, y, w: (self.x + self.w).ceil() - x, h: (self.y + self.h).ceil() - y }
    }
}

/// In the form graphics cards take as it is, so that nothing is left to do on the interface thread.
fn for_card((w, h, bytes): (usize, usize, Vec<u8>)) -> gdk::Texture {
    let format = if cfg!(target_endian = "little") { gdk::MemoryFormat::B8g8r8a8Premultiplied } else { gdk::MemoryFormat::A8r8g8b8Premultiplied };
    gdk::MemoryTexture::new(w as i32, h as i32, format, &glib::Bytes::from_owned(bytes), w * 4).upcast()
}

fn all_of(p: &Pixels, step: usize) -> gdk::Texture {
    for_card(p.for_screen((0, 0), (p.wide, p.high), step))
}

pub fn texture(pixbuf: &gdk_pixbuf::Pixbuf) -> gdk::Texture {
    match pixels_of(pixbuf, 1) {
        Some(p) => all_of(&p, 1),
        None => gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_static(&[0; 4]), 4).upcast(),
    }
}

/// The pixels as they are, and which way up they lie.
fn pixels_of(p: &gdk_pixbuf::Pixbuf, lies: u16) -> Option<Pixels> {
    Pixels::new(p.read_pixel_bytes().to_vec(), (p.width() as usize, p.height() as usize), p.rowstride() as usize, p.n_channels() as usize, lies)
}

/// The same with the colours of its own profile brought to those of the screen, and turned the way the file says
/// unless `lies` knows better.
fn seen(p: &gdk_pixbuf::Pixbuf, lies: u16) -> Option<Pixels> {
    let said = p.option("orientation").and_then(|o| o.parse().ok()).unwrap_or(1);
    let (w, h, row, deep) = (p.width() as usize, p.height() as usize, p.rowstride() as usize, p.n_channels() as usize);
    let mut bytes = p.read_pixel_bytes().to_vec();
    // The reader only has it while it has not turned the colours itself.
    if let Some(change) = p.option("icc-profile").and_then(|text| icc::Change::to_screen(&glib::base64_decode(&text))) {
        change.apply(&mut bytes, row, w * deep, deep);
    }
    Pixels::new(bytes, (w, h), row, deep, if lies == 0 { said } else { lies })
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
        "exr" => "ImageMagick",
        end if raster::RAW.contains(&end) => "libopenraw",
        _ => return None,
    })
}

/// A picture file on the disk, or one that lies inside another file.
enum Source<'a> {
    File(&'a Path),
    Inside(glib::Bytes),
}

impl Source<'_> {
    fn open(&self) -> Option<Box<dyn Input>> {
        Some(match self {
            Source::File(path) => Box::new(std::io::BufReader::with_capacity(1 << 18, std::fs::File::open(path).ok()?)),
            Source::Inside(bytes) => Box::new(std::io::Cursor::new(bytes.clone())),
        })
    }

    /// The format and the size in pixels, from the first bytes: the library may decode everything to tell.
    fn measure(&self) -> Option<(String, i32, i32)> {
        header(&mut self.open()?).or_else(|| {
            let Source::File(path) = self else { return None };
            let (format, w, h) = gdk_pixbuf::Pixbuf::file_info(path)?;
            Some((format.name().unwrap_or_default().to_lowercase(), w, h))
        })
    }

    fn read(&self, size: Option<(i32, i32)>) -> Result<gdk_pixbuf::Pixbuf, glib::Error> {
        match (self, size) {
            (Source::File(path), None) => gdk_pixbuf::Pixbuf::from_file(path),
            (Source::File(path), Some((w, h))) => gdk_pixbuf::Pixbuf::from_file_at_scale(path, w, h, false),
            (Source::Inside(bytes), size) => {
                let stream = gio::MemoryInputStream::from_bytes(bytes);
                match size {
                    None => gdk_pixbuf::Pixbuf::from_stream(&stream, gio::Cancellable::NONE),
                    Some((w, h)) => gdk_pixbuf::Pixbuf::from_stream_at_scale(&stream, w, h, false, gio::Cancellable::NONE),
                }
            }
        }
    }
}

impl Source<'_> {
    fn pixels(&self, name: &str, lies: u16) -> Option<Pixels> {
        // Twice as fast as the library.
        if name == "png" && let Some(pixels) = self.open().and_then(|from| Pixels::of_png(from, lies)) {
            return Some(pixels);
        }
        seen(&self.read(None).ok()?, lies)
    }
}

trait Input: BufRead + Seek + Send {}
impl<T: BufRead + Seek + Send> Input for T {}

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

/// A first impression, until the picture itself is read: what the camera put into the file, or the picture of the folder view.
pub fn rough(path: &Path, modified: i64) -> Option<Loaded> {
    let of = |p: Pixels, (w, h): (usize, usize)| {
        let size = if (p.wide > p.high) == (w > h) { (w, h) } else { (h, w) };
        Some(Loaded { base: all_of(&p, 1), size: (size.0 as i32, size.1 as i32), alpha: p.is_clear(), how: How::Small, full: Full::default() })
    };
    let (_, w, h) = header(&mut std::fs::File::open(path).ok()?)?;
    // Smaller ones are read before anybody would see this.
    if i64::from(w) * i64::from(h) < ROUGH {
        return None;
    }
    let small = raster::preview::of(path, 600);
    if small.as_ref().is_none_or(|s| s.size.0.max(s.size.1) < 200) && let Some(p) = thumbs::known(path, modified) {
        return of(pixels_of(&p, 1)?, (w as usize, h as usize));
    }
    let small = small?;
    let full = small.full;
    of(seen(&thumbs::draw::small_one(small, None)?, 1)?, full)
}

pub fn base(path: &Path, cancel: &Cancel) -> Result<Loaded, String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if std::fs::File::open(path).is_err() {
        return Err(t!("This file can’t be read. It may be gone, or you may not have permission.").into());
    }
    match raster::read(path, Some(BASE as usize)) {
        Some(Found::Pixels(r)) => return drawn(r).ok_or(damaged()),
        Some(Found::File { bytes, lies, small }) => {
            let source = Source::Inside(glib::Bytes::from_owned(bytes));
            if let Some(size) = source.measure()
                && let Ok(loaded) = decoded(&source, size, lies, cancel)
            {
                return Ok(Loaded { how: if small { How::Small } else { loaded.how }, ..loaded });
            }
        }
        None => {}
    }
    let source = Source::File(path);
    let Some(size) = source.measure() else {
        // Another program may know the format well enough for a small picture.
        if let Some(p) = thumbs::large(path) {
            return Ok(Loaded { alpha: p.has_alpha(), ..Loaded::of(texture(&p)) });
        }
        return Err(match package(&ext) {
            Some(package) => t!("Your system can’t read this kind of picture yet. Install the package {package} and open it again. If you have it already, the file is damaged.", package),
            None => damaged(),
        });
    };
    decoded(&source, size, 0, cancel)
}

fn damaged() -> String {
    t!("This picture can’t be shown. The file may be damaged.").into()
}

/// One that was read here.
fn drawn(r: raster::Raster) -> Option<Loaded> {
    let (size, alpha, whole) = ((r.full.0 as i32, r.full.1 as i32), r.deep == 4, r.full == (r.wide, r.high));
    let pixels = Pixels::new(r.bytes, (r.wide, r.high), r.wide * r.deep, r.deep, 1)?;
    let base = all_of(&pixels, 1);
    Some(Loaded { base, size, alpha, how: How::Whole, full: if whole { Full::of(pixels) } else { Full::default() } })
}

fn decoded(source: &Source, (name, w, h): (String, i32, i32), lies: u16, cancel: &Cancel) -> Result<Loaded, String> {
    let broken = |_| damaged();
    if name.contains("svg") {
        let Source::File(path) = source else { return Err(damaged()) };
        let (w, h) = if w > 0 && h > 0 { (w, h) } else { (512, 512) };
        let p = gdk_pixbuf::Pixbuf::from_file_at_scale(path, 1600, 1600, true).map_err(broken)?;
        return Ok(Loaded { base: texture(&p), size: (w, h), alpha: true, how: How::Drawn, full: Full::default() });
    }
    let longest = w.max(h);
    let as_seen = |p: &Pixels| if (p.wide > p.high) == (w > h) { (w, h) } else { (h, w) };
    if name == "jpeg" {
        let by = [8, 4, 2].into_iter().find(|by| longest / by >= LEAST);
        let part = |by: i32| ((w + by - 1) / by, (h + by - 1) / by);
        let p = source.read(by.map(part)).map_err(broken)?;
        let pixels = seen(&p, lies).ok_or(damaged())?;
        let large = i64::from(w) * i64::from(h) > FULL;
        let turned = if lies == 0 { p.option("orientation").is_some_and(|o| o != "1") } else { lies != 1 };
        // shortcut: a very large photo that has to be turned, or has colours of its own, stays as sharp as its small version;
        // do the same with the parts when somebody misses it.
        let how = match source {
            Source::File(_) if large && !turned && DJPEG.is_some() => How::Rows,
            _ if large => How::Small,
            _ => How::Whole,
        };
        return Ok(Loaded { base: all_of(&pixels, 1), size: as_seen(&pixels), alpha: false, how, full: if by.is_none() { Full::of(pixels) } else { Full::default() } });
    }
    if i64::from(w) * i64::from(h) > FULL {
        let Some(rows) = source.open().and_then(Rows::png) else { return Err(t!("This picture is too large to show here: {w} × {h} pixels.", w, h)) };
        let step = longest.div_euclid(BASE) as usize + 1;
        let all = Part { x: 0.0, y: 0.0, w: rows.wide as f64, h: rows.high as f64 };
        let p = rows.part(all, step, cancel).ok_or(damaged())?;
        return Ok(Loaded { base: texture(&p), size: (w, h), alpha: p.has_alpha(), how: if matches!(source, Source::File(_)) { How::Rows } else { How::Small }, full: Full::default() });
    }
    let pixels = source.pixels(&name, lies).ok_or(damaged())?;
    let step = (longest / BASE).max(1) as usize;
    Ok(Loaded { base: all_of(&pixels, step), size: as_seen(&pixels), alpha: pixels.is_clear(), how: How::Whole, full: Full::of(pixels) })
}

/// All pixels, when they are not too many.
pub fn whole(path: &Path) -> Option<Pixels> {
    let decode = |source: &Source, lies| {
        let (name, w, h) = source.measure()?;
        (i64::from(w) * i64::from(h) <= FULL).then(|| source.pixels(&name, lies)).flatten()
    };
    match raster::read(path, None) {
        Some(Found::Pixels(r)) => Pixels::new(r.bytes, (r.wide, r.high), r.wide * r.deep, r.deep, 1),
        Some(Found::File { bytes, lies, .. }) => decode(&Source::Inside(glib::Bytes::from_owned(bytes)), lies),
        None => decode(&Source::File(path), 0),
    }
}

/// Pixels to look at, for their colours: all of them, or those of the small version when no others are to be had.
pub fn colours(path: &Path, shown: &Loaded) -> Option<Arc<Pixels>> {
    if shown.how == How::Whole && let Some(all) = shown.full.get(path) {
        return Some(all);
    }
    // shortcut: the pixels of a picture of more than 64 million are a mix of a few neighbours.
    let (w, h) = (shown.base.width() as usize, shown.base.height() as usize);
    let mut from = gdk::TextureDownloader::new(&shown.base);
    from.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, row) = from.download_bytes();
    Pixels::new(bytes.to_vec(), (w, h), row, 4, 1).map(Arc::new)
}

/// The same for the clipboard.
pub fn copy(path: &Path, full: &Full) -> Option<gdk::Texture> {
    full.get(path).map(|p| all_of(&p, 1))
}

/// A part, with at least `scale` pixels for each of its own. Says which part it really is.
pub fn part(path: &Path, shown: &Loaded, want: Part, scale: f64, cancel: &Cancel) -> Option<(Part, gdk::Texture)> {
    let all = Part { x: 0.0, y: 0.0, w: f64::from(shown.size.0), h: f64::from(shown.size.1) };
    // Whole steps, so that the parts fit the pixels.
    let fitting = || {
        let step = ((1.0 / scale).floor().max(1.0)).max((want.w.max(want.h) / PART).ceil());
        let (x, y) = ((want.x / step).floor() * step, (want.y / step).floor() * step);
        let part = Part { x, y, w: ((want.x + want.w - x) / step).ceil().max(1.0) * step, h: ((want.y + want.h - y) / step).ceil().max(1.0) * step };
        (Part { w: part.w.min(all.w - x), h: part.h.min(all.h - y), ..part }, step as usize)
    };
    match shown.how {
        How::Whole => {
            let pixels = shown.full.get(path)?;
            if (pixels.wide as i32, pixels.high as i32) != shown.size {
                // It had to be made smaller even so.
                return Some((all, all_of(&pixels, pixels.wide.max(pixels.high).div_ceil(PART as usize))));
            }
            let (part, step) = fitting();
            Some((part, for_card(pixels.for_screen((part.x as usize, part.y as usize), (part.w as usize, part.h as usize), step))))
        }
        How::Small => None,
        How::Rows => {
            let (part, step) = fitting();
            let p = Rows::open(path, part)?.part(part, step, cancel)?;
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
    /// PNG here, JPEG through djpeg when that is installed.
    fn open(path: &Path, only: Part) -> Option<Self> {
        let source = Source::File(path);
        if source.measure()?.0 == "jpeg" { Self::jpeg(path, only) } else { Self::png(source.open()?) }
    }

    fn png(from: Box<dyn Input>) -> Option<Self> {
        let mut decoder = png::Decoder::new(from);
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

    fn jpeg(path: &Path, only: Part) -> Option<Self> {
        let mut command = Command::new(DJPEG.as_ref()?);
        command.args(["-ppm", "-maxmemory", "200000"]);
        command.args(["-crop", &format!("{}x{}+{}+{}", only.w, only.h, only.x, only.y)]);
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
        // It cuts only between the blocks of the picture, so there may be some columns more on the left.
        let from = ((only.x as usize + only.w as usize).saturating_sub(wide), only.y as usize);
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

/// Formats that are neither JPEG nor PNG, by our own readers, GTK or whatever draws the small pictures.
pub fn pixels(path: &Path) -> anyhow::Result<Pixels> {
    let ours = || match raster::read(path, None)? {
        Found::Pixels(r) => Pixels::new(r.bytes, (r.wide, r.high), r.wide * r.deep, r.deep, 1),
        Found::File { .. } => whole(path),
    };
    let library = || {
        let drawn = gdk_pixbuf::Pixbuf::file_info(path).is_some_and(|(f, ..)| f.name().is_some_and(|n| n.contains("svg")));
        if drawn { gdk_pixbuf::Pixbuf::from_file_at_scale(path, DRAWN, DRAWN, true) } else { gdk_pixbuf::Pixbuf::from_file(path) }.ok().or_else(|| thumbs::large(path)).and_then(|p| seen(&p, 0))
    };
    ours().or_else(library).context(t!("This picture can’t be read"))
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

    /// `OBSIDRA_TIME=folder cargo test -p obsidra how_long -- --ignored --nocapture`
    #[test]
    #[ignore = "for measuring"]
    fn how_long() {
        let dir = std::env::var("OBSIDRA_TIME").expect("a folder of pictures");
        let mut all: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|f| f.path()).collect();
        all.sort();
        for file in all {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let time = |what: &str, run: &dyn Fn() -> String| {
                let start = std::time::Instant::now();
                let made = run();
                println!("{name:>22} {what:>10} {:>6} ms  {made}", start.elapsed().as_millis());
            };
            let size = |t: gdk::Texture| format!("{} x {}", t.width(), t.height());
            time("rough", &|| rough(&file, 0).map_or_else(|| "none".into(), |l| size(l.base)));
            time("base", &|| base(&file, &Cancel::default()).map_or_else(|e| e, |l| size(l.base)));
            time("whole", &|| whole(&file).map_or_else(|| "none".into(), |p| format!("{} x {}", p.wide, p.high)));
            let loaded = base(&file, &Cancel::default()).ok();
            if let Some(l) = loaded && l.full.get(&file).is_some() {
                let middle = Part { x: f64::from(l.size.0) / 4.0, y: f64::from(l.size.1) / 4.0, w: 2400.0, h: 1500.0 };
                time("part", &|| part(&file, &l, middle, 1.0, &Cancel::default()).map_or_else(|| "none".into(), |p| size(p.1)));
            }
            for px in [256, 1024] {
                time(&format!("small {px}"), &|| thumbs::draw::picture(&file, px).map_or_else(|| "none".into(), |p| size(texture(&p))));
            }
        }
    }
}
