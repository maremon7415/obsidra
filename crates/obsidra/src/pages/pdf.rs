//! Reads and draws a PDF. Runs in the worker process only: the file may be made to hurt.

use obsidra_core::t;
use super::worker::Doc;
use super::{Link, Mark, More, Opened, Picture, Put, Rect, Target, Text};
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::font::{FontQuery, Glyph, GlyphRun};
use hayro::hayro_interpret::{BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache, InterpreterSettings, SoftMask, interpret_page};
use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Name, ObjRef, Object, String as Words};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::kurbo::{self, Affine, BezPath, Shape};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Trees in a file can be circles.
pub(super) const DEPTH: usize = 40;
/// Entries of an outline, links of a page.
pub(super) const MOST: usize = 20_000;
/// Letters taken from one page.
const LETTERS: usize = 100_000;
/// What the drawing keeps between pages may grow to this.
const KEEP: usize = 350 << 20;

pub struct Paper {
    pub(super) pdf: &'static Pdf,
    cache: RenderCache<'static>,
    settings: InterpreterSettings,
    /// Something on the page was left out or guessed.
    poor: Arc<AtomicBool>,
    /// Which page an object is.
    places: HashMap<ObjRef, usize>,
}

impl Paper {
    pub fn open(file: &Path, password: &str) -> Result<Self, Opened> {
        let bytes = super::worker::map(file).map_err(|_| Opened::Broken)?;
        let pdf = Pdf::new_with_password(bytes, password).map_err(|e| match e {
            // The crate keeps the type of this one to itself.
            LoadPdfError::Decryption(e) if format!("{e:?}") == "PasswordProtected" => Opened::Locked { wrong: !password.is_empty() },
            _ => Opened::Broken,
        })?;
        if pdf.pages().is_empty() {
            return Err(Opened::Broken);
        }
        let poor = Arc::new(AtomicBool::new(false));
        let base = InterpreterSettings::default();
        let (guess, warned) = (poor.clone(), poor.clone());
        let resolve = base.font_resolver.clone();
        let settings = InterpreterSettings {
            font_resolver: Arc::new(move |query| {
                // A font for Chinese, Japanese or Korean that is not in the file: ours has none of its letters.
                if matches!(query, FontQuery::Fallback(f) if f.character_collection.is_some()) {
                    guess.store(true, Relaxed);
                }
                resolve(query)
            }),
            warning_sink: Arc::new(move |_| warned.store(true, Relaxed)),
            ..base
        };
        // The process shows this one file until it ends.
        let pdf: &'static Pdf = Box::leak(Box::new(pdf));
        Ok(Paper { pdf, cache: RenderCache::new(), settings, poor, places: HashMap::new() })
    }

    pub(super) fn page(&self, n: usize) -> Option<&'static Page<'static>> {
        self.pdf.pages().get(n)
    }

    /// From the page's own space to points on the turned page, down from the top left.
    pub(super) fn place(page: &Page, turn: u8) -> Affine {
        let (w, h) = page.render_dimensions();
        let (w, h) = (w as f64, h as f64);
        let turned = match turn % 4 {
            0 => Affine::IDENTITY,
            1 => Affine::new([0.0, 1.0, -1.0, 0.0, h, 0.0]),
            2 => Affine::new([-1.0, 0.0, 0.0, -1.0, w, h]),
            _ => Affine::new([0.0, -1.0, 1.0, 0.0, 0.0, w]),
        };
        turned * Affine::new(page.initial_transform(true).as_coeffs())
    }

    fn scan(&self, n: usize, turn: u8) -> Option<Scan> {
        let page = self.page(n)?;
        let place = Self::place(page, turn);
        let (w, h) = page.render_dimensions();
        let (w, h) = if turn % 2 == 1 { (h, w) } else { (w, h) };
        let whole = kurbo::Rect::new(0.0, 0.0, w as f64, h as f64);
        let mut scan = Scan { whole, letters: vec![], pictures: vec![] };
        // Its own cache: that of the drawing holds fonts, and is only read by it.
        let cache = InterpreterCache::new();
        let mut context = Context::new(place, whole, &cache, page.xref(), self.settings.clone());
        interpret_page(page, &mut context, &mut scan);
        Some(scan)
    }

    fn links(&self, n: usize, turn: u8) -> Vec<Link> {
        let Some(page) = self.page(n) else { return vec![] };
        let place = Self::place(page, turn);
        let Some(notes) = page.raw().get::<Array>(b"Annots".as_slice()) else { return vec![] };
        let link = |note: Dict<'static>| {
            if &*note.get::<Name>(b"Subtype".as_slice())? != b"Link" {
                return None;
            }
            let area = note.get::<hayro::hayro_syntax::object::Rect>(b"Rect".as_slice())?;
            let area = place.transform_rect_bbox(kurbo::Rect::new(area.x0, area.y0, area.x1, area.y1));
            Some(Link { area: rect(area), to: self.target(&note)? })
        };
        notes.iter::<Dict>().take(MOST).filter_map(link).collect()
    }

    /// Where a link or an entry of the outline leads.
    fn target(&self, of: &Dict<'static>) -> Option<Target> {
        if let Some(to) = of.get::<Object>(b"Dest".as_slice()) {
            return self.spot(to, 0);
        }
        let action = of.get::<Dict>(b"A".as_slice())?;
        match &*action.get::<Name>(b"S".as_slice())? {
            b"GoTo" => self.spot(action.get::<Object>(b"D".as_slice())?, 0),
            b"URI" => {
                let uri = action.get::<Words>(b"URI".as_slice())?;
                Some(Target::Web(String::from_utf8_lossy(uri.as_bytes()).chars().take(4000).collect()))
            }
            _ => None,
        }
    }

    fn spot(&self, to: Object<'static>, depth: usize) -> Option<Target> {
        if depth > 4 {
            return None;
        }
        match to {
            Object::Array(list) => {
                let mut parts = list.raw_iter();
                let page = match parts.next()? {
                    MaybeRef::Ref(r) => *self.places.get(&r)?,
                    MaybeRef::NotRef(n) => usize::try_from(n.into_i32()?).ok()?,
                };
                let rest: Vec<Object> = list.iter::<Object>().skip(1).take(4).collect();
                let kind = rest.first().cloned().and_then(Object::into_name);
                let number = |i: usize| rest.get(i).cloned().and_then(Object::into_f32);
                let (x, y) = match kind.as_deref() {
                    Some(b"XYZ") => (number(1), number(2)),
                    Some(b"FitH" | b"FitBH") => (None, number(1)),
                    Some(b"FitR") => (number(1), number(4)),
                    _ => (None, None),
                };
                let sheet = self.page(page)?;
                let y = y.map_or(0.0, |y| (Self::place(sheet, 0) * kurbo::Point::new(x.unwrap_or(0.0) as f64, y as f64)).y);
                Some(Target::Page { page, y: y.clamp(0.0, sheet.render_dimensions().1 as f64) as f32 })
            }
            Object::Dict(d) => self.spot(d.get::<Object>(b"D".as_slice())?, depth + 1),
            Object::Name(name) => {
                let root = self.root()?;
                self.spot(root.get::<Dict>(b"Dests".as_slice())?.get::<Object>(&*name)?, depth + 1)
            }
            Object::String(name) => {
                let names = self.root()?.get::<Dict>(b"Names".as_slice())?.get::<Dict>(b"Dests".as_slice())?;
                self.spot(named(&names, name.as_bytes(), 0)?, depth + 1)
            }
            _ => None,
        }
    }

    pub(super) fn root(&self) -> Option<Dict<'static>> {
        self.pdf.xref().get::<Dict>(self.pdf.xref().root_id())
    }

    fn outline(&self) -> Vec<Mark> {
        let mut out = vec![];
        let Some(first) = self.root().and_then(|r| r.get::<Dict>(b"Outlines".as_slice())).and_then(|o| o.get::<Dict>(b"First".as_slice())) else { return out };
        // What comes after an entry waits here while its children are read.
        let mut next = vec![(first, 0)];
        while let Some((entry, depth)) = next.pop() {
            if out.len() >= MOST {
                break;
            }
            let title = entry.get::<Words>(b"Title".as_slice()).map(|t| said(t.as_bytes())).unwrap_or_default();
            let (page, y) = match self.target(&entry) {
                Some(Target::Page { page, y }) => (Some(page), y),
                _ => (None, 0.0),
            };
            out.push(Mark { title, depth, page, y });
            if let Some(after) = entry.get::<Dict>(b"Next".as_slice()) {
                next.push((after, depth));
            }
            if (depth as usize) < DEPTH && let Some(child) = entry.get::<Dict>(b"First".as_slice()) {
                next.push((child, depth + 1));
            }
        }
        out
    }

    /// What the pages are called, when that is not just their number.
    fn labels(&self) -> Vec<String> {
        let count = self.pdf.pages().len();
        let mut runs = vec![];
        if let Some(tree) = self.root().and_then(|r| r.get::<Dict>(b"PageLabels".as_slice())) {
            numbers(&tree, &mut runs, 0);
        }
        runs.retain(|(from, _)| *from < count);
        runs.sort_by_key(|(from, _)| *from);
        let mut out: Vec<String> = (1..=count).map(|n| n.to_string()).collect();
        for (i, (from, how)) in runs.iter().enumerate() {
            let to = runs.get(i + 1).map_or(count, |r| r.0);
            let before = how.get::<Words>(b"P".as_slice()).map(|p| said(p.as_bytes())).unwrap_or_default();
            let start = how.get::<i32>(b"St".as_slice()).unwrap_or(1).max(1) as usize;
            let style = how.get::<Name>(b"S".as_slice()).map(|s| s.to_vec()).unwrap_or_default();
            for (at, label) in out.iter_mut().enumerate().take(to).skip(*from) {
                let n = start.saturating_add(at - from);
                *label = format!("{before}{}", count_as(&style, n));
            }
        }
        if out.iter().enumerate().all(|(i, l)| *l == (i + 1).to_string()) { vec![] } else { out }
    }

    /// Fields that hold something but have no picture of it: only the other program draws those.
    fn bare_fields(&self, n: usize) -> bool {
        let Some(notes) = self.page(n).and_then(|p| p.raw().get::<Array>(b"Annots".as_slice())) else { return false };
        notes.iter::<Dict>().take(MOST).any(|note| {
            let kind = note.get::<Name>(b"Subtype".as_slice()).map(|k| k.to_vec()).unwrap_or_default();
            let hidden = note.get::<i32>(b"F".as_slice()).unwrap_or(0) & 0x22 != 0;
            let drawn = matches!(&kind[..], b"Highlight" | b"Underline" | b"StrikeOut" | b"Squiggly" | b"Square" | b"Circle" | b"Line" | b"Ink" | b"FreeText" | b"Text") || (kind == b"Widget" && note.contains_key(b"V".as_slice()));
            drawn && !hidden && !note.contains_key(b"AP".as_slice())
        })
    }
}

impl Doc for Paper {
    fn sizes(&mut self) -> Vec<[f32; 2]> {
        self.pdf.pages().iter().map(|p| p.render_dimensions().into()).collect()
    }

    fn more(&mut self) -> More {
        self.places = self.pdf.pages().iter().enumerate().filter_map(|(i, p)| Some((p.raw().obj_id().map(|id| ObjRef::new(id.obj_number, id.gen_number))?, i))).collect();
        let about = self.pdf.metadata();
        let mut facts = vec![];
        for (name, value) in [(t!("Title"), &about.title), (t!("Author"), &about.author), (t!("Subject"), &about.subject), (t!("Keywords"), &about.keywords), (t!("Made with"), &about.creator), (t!("PDF made by"), &about.producer)] {
            let value: String = value.as_ref().map(|v| said(v)).unwrap_or_default().trim().chars().take(500).collect();
            if !value.is_empty() {
                facts.push((name.into(), value));
            }
        }
        if let Some(d) = about.creation_date {
            facts.push((t!("Made on").into(), format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)));
        }
        let (allowed, (form, signed)) = (self.allows(), self.form());
        More { labels: self.labels(), outline: self.outline(), facts, sizes: vec![], text: true, marks: allowed.marks, form: form && allowed.form, signed, fixed: allowed.pages.map(|why| why.why().into()) }
    }

    fn draw(&mut self, n: usize, turn: u8, scale: f32, put: Put) -> Option<Picture> {
        let page = self.page(n)?;
        self.poor.store(false, Relaxed);
        if super::worker::memory() > KEEP {
            self.cache = RenderCache::new();
        }
        let (w, h) = (u16::try_from(put.w).ok()?, u16::try_from(put.h).ok()?);
        let place = Affine::translate((-(put.x as f64), -(put.y as f64))) * Affine::scale(scale as f64) * Self::place(page, turn);
        let mut context = RenderContext::new(w, h);
        hayro::render_into(page, &self.cache, &self.settings, &RenderSettings::default(), &mut context, place);
        context.flush();
        let mut out = Pixmap::new(w, h);
        context.render_with(&mut out, &mut Resources::default(), RasterizerSettings { target_init: TargetInit::Clear(WHITE), ..Default::default() });
        let rgb = out.data_as_u8_slice().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let poor = self.poor.load(Relaxed) || self.bare_fields(n);
        Some(Picture { w: put.w, h: put.h, rgb, poor })
    }

    fn text(&mut self, n: usize, turn: u8) -> Option<Text> {
        if self.places.is_empty() {
            self.more();
        }
        let scan = self.scan(n, turn)?;
        let area = scan.whole.area();
        // A picture that is the page is a scan, and turns dark with it.
        let pictures = scan.pictures.iter().filter(|p| p.area() < area * 0.8 && p.area() > 60.0).map(|p| rect(*p)).take(500).collect();
        let (text, boxes) = super::words::lines(scan.letters);
        Some(Text { text, boxes, links: self.links(n, turn), pictures })
    }

    fn notes(&mut self, n: usize) -> Vec<super::notes::Seen> {
        self.seen(n)
    }

    fn fields(&mut self) -> Vec<super::notes::Field> {
        self.form_fields()
    }
}

pub(super) fn rect(r: kurbo::Rect) -> Rect {
    [r.x0 as f32, r.y0 as f32, r.width() as f32, r.height() as f32]
}

/// Text in a file: UTF-16 or UTF-8 with a mark, else nearly Latin-1.
fn said(bytes: &[u8]) -> String {
    decoded(bytes).chars().map(|c| if c.is_control() { ' ' } else { c }).take(1000).collect()
}

/// The same with its lines.
pub(super) fn decoded(bytes: &[u8]) -> String {
    let wide = |rest: &[u8], big: bool| {
        let units = rest.as_chunks::<2>().0.iter().map(|c| if big { u16::from_be_bytes(*c) } else { u16::from_le_bytes(*c) });
        char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect()
    };
    let text: String = match bytes {
        [0xFE, 0xFF, rest @ ..] => wide(rest, true),
        [0xFF, 0xFE, rest @ ..] => wide(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.into(),
            Err(_) => bytes.iter().map(|&b| b as char).collect(),
        },
    };
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub(super) fn named<'a>(tree: &Dict<'a>, name: &[u8], depth: usize) -> Option<Object<'a>> {
    if depth > DEPTH {
        return None;
    }
    if let Some(pairs) = tree.get::<Array>(b"Names".as_slice()) {
        let mut pairs = pairs.iter::<Object>();
        while let (Some(key), Some(value)) = (pairs.next(), pairs.next()) {
            if key.into_string().is_some_and(|k| k.as_bytes() == name) {
                return Some(value);
            }
        }
    }
    let inside = |kid: &Dict| {
        let ends: Vec<Words> = kid.get::<Array>(b"Limits".as_slice()).map(|l| l.iter::<Words>().take(2).collect()).unwrap_or_default();
        ends.len() < 2 || (ends[0].as_bytes() <= name && name <= ends[1].as_bytes())
    };
    tree.get::<Array>(b"Kids".as_slice())?.iter::<Dict>().take(MOST).filter(inside).find_map(|kid| named(&kid, name, depth + 1))
}

pub(super) fn numbers<'a>(tree: &Dict<'a>, out: &mut Vec<(usize, Dict<'a>)>, depth: usize) {
    if depth > DEPTH || out.len() > MOST {
        return;
    }
    if let Some(pairs) = tree.get::<Array>(b"Nums".as_slice()) {
        let mut pairs = pairs.iter::<Object>();
        while let (Some(key), Some(value)) = (pairs.next(), pairs.next()) {
            if let (Some(from), Some(how)) = (key.into_i32().and_then(|n| usize::try_from(n).ok()), value.into_dict()) {
                out.push((from, how));
            }
        }
    }
    for kid in tree.get::<Array>(b"Kids".as_slice()).into_iter().flat_map(|k| k.iter::<Dict>()).take(MOST) {
        numbers(&kid, out, depth + 1);
    }
}

fn count_as(style: &[u8], n: usize) -> String {
    const ROMAN: [(usize, &str); 13] = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    match style {
        b"D" => n.to_string(),
        b"r" | b"R" if n < 5000 => {
            let (mut left, mut out) = (n, String::new());
            for (value, sign) in ROMAN {
                while left >= value {
                    left -= value;
                    out.push_str(sign);
                }
            }
            if style == b"R" { out.to_uppercase() } else { out }
        }
        b"a" | b"A" if n > 0 && n < 26 * 50 => {
            let first = if style == b"A" { b'A' } else { b'a' };
            char::from(first + ((n - 1) % 26) as u8).to_string().repeat((n - 1) / 26 + 1)
        }
        b"" => String::new(),
        _ => n.to_string(),
    }
}

/// Takes the letters and the places of the pictures instead of drawing.
struct Scan {
    whole: kurbo::Rect,
    letters: Vec<super::words::Letter>,
    pictures: Vec<kurbo::Rect>,
}

impl<'a> Device<'a> for Scan {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn draw_rect(&mut self, _: &kurbo::Rect, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_clip_rect(&mut self, _: &kurbo::Rect) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for glyph in run.glyphs() {
            if self.letters.len() >= LETTERS {
                return;
            }
            let advance = match &**glyph {
                Glyph::Outline(g) => g.advance_width(),
                Glyph::Type3(g) => g.advance_width(),
            };
            let said = match glyph.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(s)) => s.to_string(),
                None => continue,
            };
            let place = props.transform * glyph.transform();
            let [a, b, c, d, x, y] = place.as_coeffs();
            if ![a, b, c, d, x, y].iter().all(|n| n.is_finite()) {
                continue;
            }
            let letter = super::words::Letter { said, place: [a, b, c, d, x, y], advance: advance.unwrap_or(500.0) as f64 };
            if self.whole.inflate(2.0, 2.0).contains(kurbo::Point::new(x, y)) {
                self.letters.push(letter);
            }
        }
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        if matches!(image, Image::Raster(_)) && self.pictures.len() < 5000 {
            let area = props.transform.transform_rect_bbox(kurbo::Rect::new(0.0, 0.0, image.width() as f64, image.height() as f64));
            self.pictures.push(area.intersect(self.whole));
        }
    }
}
