//! Comics: an archive of pictures, one a page. Runs in the worker process only, and unpacks nothing to the disk.

use super::worker::Doc;
use super::{Mark, More, Opened, Picture, Put, Text};
use gtk::gdk_pixbuf::{InterpType, Pixbuf, PixbufLoader, PixbufRotation, prelude::*};
use obsidra_core::{archive, sort};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The largest file taken for a page.
const PAGE: usize = 80 << 20;
/// Files kept as they came out of the archive, and decoded pictures.
const PACKED: usize = 128 << 20;
const DECODED: usize = 220 << 20;
const PIXELS: usize = 64_000_000;
/// Pages read from the archive in one go: a solid one is read from its start every time.
const AHEAD: usize = 6;
/// Every page is as high as this, whatever the scanner made of it, but strips that are read by scrolling are as wide.
const HEIGHT: f32 = 1000.0;
const WIDTH: f32 = 700.0;

pub struct Comic {
    file: PathBuf,
    names: Vec<PathBuf>,
    packed: HashMap<usize, Vec<u8>>,
    /// Best last.
    decoded: Vec<(usize, Pixbuf)>,
    sizes: BTreeMap<usize, [f32; 2]>,
}

fn is_page(path: &Path) -> bool {
    let hidden = path.components().any(|c| c.as_os_str().as_encoded_bytes().starts_with(b".") || c.as_os_str() == "__MACOSX");
    let ending = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    !hidden && ["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif", "jxl", "tif", "tiff"].contains(&ending.as_str())
}

fn shape(w: usize, h: usize) -> [f32; 2] {
    let ratio = w.max(1) as f32 / h.max(1) as f32;
    if ratio < 0.4 { [WIDTH, (WIDTH / ratio).min(20_000.0)] } else { [(HEIGHT * ratio).min(5000.0), HEIGHT] }
}

impl Comic {
    pub fn open(file: &Path, password: &str) -> Result<Self, Opened> {
        let locked = |e: anyhow::Error| match e.downcast_ref::<archive::Locked>() {
            Some(_) => Opened::Locked { wrong: !password.is_empty() },
            None => Opened::Broken,
        };
        if !password.is_empty() {
            archive::unlock(file, password).map_err(locked)?;
        }
        let mut names: Vec<PathBuf> = archive::files(file).map_err(locked)?.into_iter().map(|(p, _)| p).filter(|p| is_page(p)).collect();
        names.sort_by(|a, b| sort::natural(a.as_os_str().as_encoded_bytes(), b.as_os_str().as_encoded_bytes()));
        if names.is_empty() {
            return Err(Opened::Broken);
        }
        let mut comic = Comic { file: file.into(), names, packed: HashMap::new(), decoded: vec![], sizes: BTreeMap::new() };
        comic.read(0, AHEAD).map_err(locked)?;
        Ok(comic)
    }

    /// Takes pages out of the archive that are not here yet.
    fn read(&mut self, from: usize, count: usize) -> anyhow::Result<()> {
        let to = from.saturating_add(count).min(self.names.len());
        let wanted: HashMap<&Path, usize> = (from..to).filter(|n| !self.packed.contains_key(n)).map(|n| (self.names[n].as_path(), n)).collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let mut used: usize = self.packed.values().map(Vec::len).sum();
        if used > PACKED && count == AHEAD {
            self.packed.retain(|n, _| (from.saturating_sub(2)..to).contains(n));
            used = self.packed.values().map(Vec::len).sum();
        }
        let (mut left, packed, sizes) = (wanted.len(), &mut self.packed, &mut self.sizes);
        archive::read_members(&self.file, &|p| wanted.contains_key(p), PAGE, &mut |path, bytes| {
            let n = wanted[path];
            sizes.insert(n, size(&bytes));
            // The page asked for is needed whatever it costs.
            if used < PACKED || n == from {
                used += bytes.len();
                packed.insert(n, bytes);
            }
            left -= 1;
            left > 0
        })
    }

    fn picture(&mut self, n: usize) -> Option<Pixbuf> {
        if let Some(at) = self.decoded.iter().position(|(m, _)| *m == n) {
            let found = self.decoded.remove(at);
            self.decoded.push(found);
        } else {
            // What was read before a broken page is still good.
            let _ = self.read(n, AHEAD);
            let made = decode(self.packed.get(&n)?)?;
            self.decoded.push((n, made));
            while self.decoded.len() > 1 && self.decoded.iter().map(|(_, p)| p.byte_length()).sum::<usize>() > DECODED {
                self.decoded.remove(0);
            }
        }
        self.decoded.last().map(|(_, p)| p.clone())
    }
}

fn size(bytes: &[u8]) -> [f32; 2] {
    imagesize::blob_size(bytes).map_or([HEIGHT * 0.65, HEIGHT], |s| shape(s.width, s.height))
}

fn decode(bytes: &[u8]) -> Option<Pixbuf> {
    if imagesize::blob_size(bytes).is_ok_and(|s| s.width.saturating_mul(s.height) > PIXELS) {
        return None;
    }
    let loader = PixbufLoader::new();
    loader.connect_size_prepared(|l, w, h| if w as i64 * h as i64 > PIXELS as i64 { l.set_size(1, 1) });
    let written = loader.write(bytes);
    let closed = loader.close();
    let made = loader.pixbuf().filter(|_| written.is_ok() && closed.is_ok())?;
    Some(made.apply_embedded_orientation().unwrap_or(made))
}

impl Doc for Comic {
    /// Until the whole archive is read, the ones not seen yet are taken to be like the first.
    fn sizes(&mut self) -> Vec<[f32; 2]> {
        let usual = self.sizes.get(&0).copied().unwrap_or([HEIGHT * 0.65, HEIGHT]);
        (0..self.names.len()).map(|n| self.sizes.get(&n).copied().unwrap_or(usual)).collect()
    }

    fn more(&mut self) -> More {
        let _ = self.read(0, usize::MAX);
        // Chapters are folders.
        let mut outline: Vec<Mark> = vec![];
        for (n, name) in self.names.iter().enumerate() {
            let title = name.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            if !title.is_empty() && outline.last().is_none_or(|m| m.title != title) {
                outline.push(Mark { title, depth: 0, page: Some(n), y: 0.0 });
            }
        }
        if outline.len() < 2 {
            outline.clear();
        }
        More { sizes: self.sizes(), outline, ..More::default() }
    }

    fn draw(&mut self, page: usize, turn: u8, scale: f32, put: Put) -> Option<Picture> {
        let mut from = self.picture(page)?;
        let [w, h] = *self.sizes.get(&page)?;
        let angle = [PixbufRotation::None, PixbufRotation::Clockwise, PixbufRotation::Upsidedown, PixbufRotation::Counterclockwise][turn as usize % 4];
        let (w, h) = if turn % 2 == 1 { (h, w) } else { (w, h) };
        if angle != PixbufRotation::None {
            from = from.rotate_simple(angle)?;
        }
        if from.has_alpha() {
            from = from.composite_color_simple(from.width(), from.height(), InterpType::Nearest, 255, 8, 0xffffff, 0xffffff)?;
        }
        let (kx, ky) = ((w * scale).round() as f64 / from.width() as f64, (h * scale).round() as f64 / from.height() as f64);
        let out = Pixbuf::new(from.colorspace(), false, 8, put.w as i32, put.h as i32)?;
        out.fill(0xffffffff);
        from.scale(&out, 0, 0, put.w as i32, put.h as i32, -(put.x as f64), -(put.y as f64), kx, ky, if kx == 1.0 { InterpType::Nearest } else { InterpType::Bilinear });
        let (bytes, stride, row) = (out.read_pixel_bytes(), out.rowstride() as usize, put.w as usize * 3);
        let rgb = bytes.chunks(stride).flat_map(|line| &line[..row]).copied().collect();
        Some(Picture { w: put.w, h: put.h, rgb, poor: false })
    }

    fn text(&mut self, _: usize, _: u8) -> Option<Text> {
        Some(Text::default())
    }
}
