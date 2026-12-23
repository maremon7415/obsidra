//! Sets a document into pages, one at a time, from wherever a page starts. The same code finds where all
//! pages start, in the background, and lays out the few that are on the screen, so both always agree.
//! Lengths are points; the page is scaled when it is drawn.

use super::draw::{Area, Canvas, rgba};
use super::fonts::Fonts;
use gtk::pango::prelude::*;
use gtk::{cairo, gdk, pango};
use obsidra_core::doc::shape::{At, Beside, Fill, From, Frame, Seg, Shape, Stroke};
use obsidra_core::doc::{Align, Block, Border, Caps, Doc, HOLE, Look, Para, ParaLook, Rgb, Rise, Section, Spacing, Stand, Table, TableCell, Thing, Under};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

const UNIT: f32 = pango::SCALE as f32;
/// How tall one piece of the endless page is, when a document is read without pages.
pub const STRIP: f32 = 1300.0;
/// The most of one paragraph that is given to Pango at once.
const PIECE: usize = 24_000;
const ENDLESS: f32 = 1e7;

fn units(points: f32) -> i32 {
    (points.clamp(-1e6, 1e6) * UNIT) as i32
}

/// The paper and ink a document is shown with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Tone {
    /// White, as it would be printed.
    #[default]
    Paper,
    Sepia,
    Dark,
}

impl Tone {
    pub fn ink(self) -> gdk::RGBA {
        match self { Tone::Paper => rgba([27, 32, 34], 1.0), Tone::Sepia => rgba([74, 58, 40], 1.0), Tone::Dark => rgba([216, 221, 219], 1.0) }
    }

    pub fn ground(self) -> Rgb {
        match self { Tone::Paper => [255, 255, 255], Tone::Sepia => [246, 237, 218], Tone::Dark => [23, 26, 30] }
    }

    /// A colour of the document on this paper.
    pub fn of(self, c: Rgb) -> Rgb {
        match self {
            Tone::Paper => c,
            Tone::Sepia => std::array::from_fn(|i| (c[i] as u16 * [246u16, 237, 218][i] / 255) as u8),
            Tone::Dark => {
                let (h, s, l) = obsidra_core::doc::to_hsl(c);
                obsidra_core::doc::from_hsl(h, s * 0.85, 0.105 + (1.0 - l) * 0.8)
            }
        }
    }

    fn link(self) -> Rgb {
        match self { Tone::Dark => [141, 192, 240], _ => [36, 99, 159] }
    }
}

/// Where a page starts: a block, and how far into its text or its rows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cursor {
    pub block: u32,
    pub byte: u32,
    pub row: u32,
    /// How much of that row was on the page before.
    pub skip: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Start {
    pub at: Cursor,
    /// Said on the page.
    pub number: u32,
    /// The page starts its section.
    pub first: bool,
}

pub enum Item {
    /// Text of the document, from this byte of its paragraph on.
    Text { x: f32, y: f32, layout: pango::Layout, para: u32, from: u32, ink: gdk::RGBA },
    /// Bullets, numbers and page numbers.
    Mark { x: f32, y: f32, layout: pango::Layout, ink: gdk::RGBA },
    Colour(Area, gdk::RGBA),
    Edge((f32, f32), (f32, f32), Border, gdk::RGBA),
    Shape(Area, Arc<Shape>),
    /// A form of its own, placed already: the bars and lines of charts.
    Form(Area, Vec<Seg>, Fill, Option<Stroke>),
    Link(Area, Arc<str>),
    Clip(Area),
    Unclip,
    /// Turned around the middle of an area, until `Turned`.
    Turn(Area, f32),
    Turned,
}

impl Item {
    fn shift(&mut self, dx: f32, dy: f32) {
        match self {
            Item::Text { x, y, .. } | Item::Mark { x, y, .. } => (*x, *y) = (*x + dx, *y + dy),
            Item::Colour(a, _) | Item::Shape(a, _) | Item::Link(a, _) | Item::Clip(a) | Item::Turn(a, _) => (a.x, a.y) = (a.x + dx, a.y + dy),
            Item::Form(a, form, ..) => {
                (a.x, a.y) = (a.x + dx, a.y + dy);
                obsidra_core::doc::shape::scale(form, 1.0, 1.0, dx, dy);
            }
            Item::Edge(a, b, ..) => (*a, *b) = ((a.0 + dx, a.1 + dy), (b.0 + dx, b.1 + dy)),
            Item::Unclip | Item::Turned => {}
        }
    }
}

pub struct Page {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Item>,
    pub next: Option<Start>,
}

/// Which matches and selection to paint under the letters of a paragraph: byte ranges and their colours.
pub type Paint<'a> = &'a dyn Fn(u32) -> Vec<(u32, u32, gdk::RGBA)>;

impl Page {
    pub fn draw(&self, canvas: &Canvas, tone: Tone, paint: Paint) {
        let of = |c: Rgb| tone.of(c);
        for item in &self.items {
            match item {
                Item::Text { x, y, layout, para, from, ink } => {
                    let end = from + layout.text().len() as u32;
                    for (a, b, colour) in paint(*para) {
                        if a < end && b > *from {
                            for area in ranges(layout, a.saturating_sub(*from), b.min(end) - from) {
                                canvas.colour(&Area::new(x + area.x, y + area.y, area.w, area.h), &colour);
                            }
                        }
                    }
                    canvas.text(*x, *y, layout, ink);
                }
                Item::Mark { x, y, layout, ink } => canvas.text(*x, *y, layout, ink),
                Item::Colour(area, c) => canvas.colour(area, c),
                Item::Edge(a, b, border, c) => canvas.edge(*a, *b, border, c),
                Item::Shape(area, shape) => shape_on(canvas, area, shape, &of),
                Item::Form(area, form, fill, line) => canvas.form(form, area, fill, line.as_ref(), &of),
                Item::Clip(area) => canvas.clip(area),
                Item::Unclip => canvas.unclip(),
                Item::Turn(area, degrees) => {
                    canvas.save();
                    canvas.shift(area.x + area.w / 2.0, area.y + area.h / 2.0);
                    canvas.turn(*degrees);
                    canvas.shift(-area.x - area.w / 2.0, -area.y - area.h / 2.0);
                }
                Item::Turned => canvas.restore(),
                Item::Link(..) => {}
            }
        }
    }
}

/// The boxes that a stretch of a layout covers, one a line.
pub fn ranges(layout: &pango::Layout, from: u32, to: u32) -> Vec<Area> {
    let mut out = vec![];
    let mut iter = layout.iter();
    loop {
        if let Some(line) = iter.line_readonly() {
            let (start, end) = (line.start_index() as u32, (line.start_index() + line.length()) as u32);
            if start > to {
                break;
            }
            if from <= end && to > start {
                let (_, logical) = iter.line_extents();
                let (top, bottom) = iter.line_yrange();
                let a = if from <= start { 0 } else { line.index_to_x(from as i32, false) };
                let b = if to >= end { logical.width() } else { line.index_to_x(to as i32, false) };
                // A line that is selected past its end shows it.
                let past = if to > end && line.length() == 0 { 4.0 } else { 0.0 };
                let (a, b) = (a.min(b), a.max(b));
                out.push(Area::new((logical.x() + a) as f32 / UNIT, top as f32 / UNIT, (b - a) as f32 / UNIT + past, (bottom - top) as f32 / UNIT));
            }
        }
        if !iter.next_line() {
            break;
        }
    }
    out
}

fn shape_on(canvas: &Canvas, area: &Area, shape: &Shape, tone: &dyn Fn(Rgb) -> Rgb) {
    canvas.save();
    canvas.shift(area.x, area.y);
    if shape.flip.0 || shape.flip.1 {
        canvas.shift(if shape.flip.0 { area.w } else { 0.0 }, if shape.flip.1 { area.h } else { 0.0 });
        canvas.scale(if shape.flip.0 { -1.0 } else { 1.0 }, if shape.flip.1 { -1.0 } else { 1.0 });
    }
    // Drawn smaller than it says when the column is narrow.
    if shape.w > 0.0 && shape.h > 0.0 && ((area.w - shape.w).abs() > 0.1 || (area.h - shape.h).abs() > 0.1) {
        canvas.scale(area.w / shape.w, area.h / shape.h);
    }
    let own = Area::new(0.0, 0.0, shape.w, shape.h);
    let edge = [Seg::Move(0.0, 0.0), Seg::Line(shape.w, 0.0), Seg::Line(shape.w, shape.h), Seg::Line(0.0, shape.h), Seg::Close];
    let form = if shape.form.is_empty() { &edge[..] } else { &shape.form };
    if let Some(id) = shape.picture {
        canvas.form(form, &own, &shape.fill, None, tone);
        if !canvas.picture(id, &own, shape.crop) {
            // Not there yet, or not to be read: a quiet box holds its place.
            canvas.colour(&own, &gdk::RGBA::new(0.5, 0.5, 0.5, 0.13));
        }
        canvas.form(form, &own, &Fill::None, shape.line.as_ref(), tone);
    } else {
        canvas.form(form, &own, &shape.fill, shape.line.as_ref(), tone);
    }
    canvas.restore();
}

/// How much of a paragraph found room.
enum Put {
    All,
    Upto(usize),
    Nothing,
}

struct Line {
    start: usize,
    top: f32,
    bottom: f32,
    base: f32,
}

fn lines(layout: &pango::Layout) -> Vec<Line> {
    let mut out = vec![];
    let mut iter = layout.iter();
    loop {
        let (top, bottom) = iter.line_yrange();
        out.push(Line { start: iter.line_readonly().map_or(0, |l| l.start_index() as usize), top: top as f32 / UNIT, bottom: bottom as f32 / UNIT, base: iter.baseline() as f32 / UNIT });
        if !iter.next_line() {
            return out;
        }
    }
}

pub struct Setter {
    pub doc: Arc<Doc>,
    pub tone: Tone,
    /// The width of the one endless page; None sets real pages.
    pub reading: Option<f32>,
    context: pango::Context,
    fonts: RefCell<Fonts>,
    /// Letters made smaller to fit in their shape.
    shrink: Cell<f32>,
    /// Widths of columns that their contents decide, by the address of their table.
    widths: RefCell<HashMap<(usize, i32), Rc<Vec<f32>>>>,
    notes: RefCell<HashMap<(u32, i32), f32>>,
    edges: RefCell<HashMap<(usize, usize, bool), f32>>,
    /// The number of the page, and how many there are.
    said: RefCell<(String, String)>,
}

pub fn context() -> pango::Context {
    // The one GTK uses: a map of our own for each document would keep half a megabyte when it is closed.
    let context = pangocairo::FontMap::default().create_context();
    // The same places at every zoom, so that lines never break anew.
    if let Ok(mut options) = cairo::FontOptions::new() {
        options.set_hint_metrics(cairo::HintMetrics::Off);
        options.set_hint_style(cairo::HintStyle::None);
        options.set_antialias(cairo::Antialias::Gray);
        pangocairo::functions::context_set_font_options(&context, Some(&options));
    }
    context.set_round_glyph_positions(false);
    context
}

impl Setter {
    pub fn new(doc: Arc<Doc>, tone: Tone, reading: Option<f32>) -> Self {
        let context = context();
        let fonts = Fonts::new(&context.font_map().expect("made with one"));
        Setter { doc, tone, reading, context, fonts: fonts.into(), shrink: Cell::new(1.0), widths: RefCell::default(), notes: RefCell::default(), edges: RefCell::default(), said: RefCell::new(("1".into(), "1".into())) }
    }

    /// How many pages there are, for the edges that say so.
    pub fn set_count(&self, count: usize) {
        self.said.borrow_mut().1 = count.to_string();
    }

    fn font(&self, look: &Look) -> (pango::FontDescription, f32) {
        let (family, k) = self.fonts.borrow_mut().find(&look.font);
        let size = look.size * k * self.shrink.get() * if look.rise == Rise::None { 1.0 } else { 0.62 };
        let mut font = pango::FontDescription::new();
        font.set_family(&family);
        font.set_absolute_size((size.clamp(1.0, 1000.0) * UNIT) as f64);
        if look.bold {
            font.set_weight(pango::Weight::Bold);
        }
        if look.italic {
            font.set_style(pango::Style::Italic);
        }
        (font, size)
    }

    fn plain(&self, text: &str, look: &Look) -> pango::Layout {
        let layout = pango::Layout::new(&self.context);
        layout.set_font_description(Some(&self.font(look).0));
        layout.set_text(text);
        layout
    }

    /// A word or number beside a chart.
    pub fn label(&self, text: &str, size: f32, bold: bool) -> pango::Layout {
        let layout = self.plain(text, &Look { font: "Arial".into(), size, bold, ..Look::default() });
        layout.set_single_paragraph_mode(true);
        layout
    }

    /// Lays out bytes `from` to `to` of a paragraph. `origin` is how far from the margin it starts, for its tabs.
    #[allow(clippy::too_many_arguments)]
    fn layout(&self, para: &Para, from: usize, to: usize, width: Option<f32>, first: f32, origin: f32, ends: bool) -> pango::Layout {
        let look = &para.look;
        let layout = pango::Layout::new(&self.context);
        let text = &para.text[from..to];
        layout.set_text(text);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_font_description(Some(&self.font(para.look_at(from)).0));
        if let Some(w) = width {
            layout.set_width(units(w.max(1.0)));
        }
        layout.set_indent(units(first));
        layout.set_auto_dir(true);
        match look.align {
            Align::Left => {}
            Align::Centre => layout.set_alignment(pango::Alignment::Center),
            Align::Right => layout.set_alignment(pango::Alignment::Right),
            Align::Justify => {
                layout.set_justify(true);
                layout.set_justify_last_line(!ends);
            }
        }
        // Said for the other direction, "left" is where lines start.
        if look.rtl && look.align != Align::Centre {
            layout.set_alignment(if look.align == Align::Right { pango::Alignment::Left } else { pango::Alignment::Right });
            layout.set_auto_dir(false);
        }
        let attributes = pango::AttrList::new();
        let add = |mut a: pango::Attribute, start: usize, end: usize| {
            a.set_start_index(start as u32);
            a.set_end_index(end as u32);
            attributes.insert(a);
        };
        let mut start = from;
        let mut tallest = 0f32;
        let skip = para.spans.partition_point(|s| s.0 as usize <= from).min(para.spans.len() - 1);
        for (end, look) in &para.spans[skip..] {
            let end = (*end as usize).min(to);
            if end <= start {
                if start >= to {
                    break;
                }
                continue;
            }
            let (a, b) = (start - from, end - from);
            start = end;
            let (font, size) = self.font(look);
            tallest = tallest.max(size);
            add(pango::AttrFontDesc::new(&font).into(), a, b);
            let link = look.link.is_some() && self.doc.flowing;
            let under = match look.under { Under::None if link => Under::Single, u => u };
            if under != Under::None {
                add(pango::AttrInt::new_underline(match under { Under::Double => pango::Underline::Double, Under::Wavy => pango::Underline::Error, _ => pango::Underline::Single }).into(), a, b);
            }
            if look.strike {
                add(pango::AttrInt::new_strikethrough(true).into(), a, b);
            }
            let wide = |c: Rgb| c.map(|v| v as u16 * 257);
            // A marker's yellow stays bright on dark paper, so the letters on it are dark.
            let marked = look.back.filter(|_| self.tone == Tone::Dark).map(|c| if luma(self.tone.of(c)) > 0.5 { [24; 3] } else { [238; 3] });
            if let Some(c) = look.colour.map(|c| self.tone.of(c)).or(link.then(|| self.tone.link())).or(marked) {
                let c = wide(c);
                add(pango::AttrColor::new_foreground(c[0], c[1], c[2]).into(), a, b);
            }
            if let Some(c) = look.back {
                let c = wide(self.tone.of(c));
                add(pango::AttrColor::new_background(c[0], c[1], c[2]).into(), a, b);
            }
            match look.rise {
                Rise::Super => add(pango::AttrInt::new_rise(units(look.size * 0.35)).into(), a, b),
                Rise::Sub => add(pango::AttrInt::new_rise(units(-look.size * 0.14)).into(), a, b),
                Rise::None => {}
            }
            match look.caps {
                Caps::All => add(pango::AttrInt::new_text_transform(pango::TextTransform::Uppercase).into(), a, b),
                Caps::Small => add(pango::AttrInt::new_variant(pango::Variant::SmallCaps).into(), a, b),
                Caps::None => {}
            }
            if look.spacing != 0.0 {
                add(pango::AttrInt::new_letter_spacing(units(look.spacing)).into(), a, b);
            }
        }
        let mut pictures = false;
        for (at, thing) in self.things(para, from, to) {
            let (w, h) = match thing {
                Thing::Shape(s) if s.place.beside == Beside::Letter => {
                    pictures = true;
                    self.fit(s, width)
                }
                Thing::Note(n) => {
                    let mark = self.note_mark(*n, para.look_at(at));
                    // The number stays with its word.
                    let near = |i: &char| !i.is_whitespace() && *i != HOLE;
                    let before = text[..at - from].chars().next_back().filter(near).map_or(0, char::len_utf8);
                    let after = text[at - from..].chars().nth(1).filter(near).map_or(0, char::len_utf8);
                    add(pango::AttrInt::new_allow_breaks(false).into(), at - from - before, at - from + HOLE.len_utf8() + after);
                    let (w, h) = mark.size();
                    (w as f32 / UNIT, h as f32 / UNIT)
                }
                _ => (0.0, 0.0),
            };
            let ink = pango::Rectangle::new(0, units(-h), units(w), units(h));
            add(pango::AttrShape::new(&ink, &ink).into(), at - from, at - from + HOLE.len_utf8());
        }
        let natural = if tallest > 0.0 { tallest } else { self.font(para.look_at(from)).1 } * 1.17;
        match look.line {
            Spacing::Times(k) if (k - 1.0).abs() > 0.01 && !pictures => add(pango::AttrFloat::new_line_height(k as f64).into(), 0, usize::MAX >> 33),
            Spacing::Exact(h) if !pictures => add(pango::AttrInt::new_line_height_absolute(units(h * self.shrink.get())).into(), 0, usize::MAX >> 33),
            Spacing::AtLeast(h) if h > natural && !pictures => add(pango::AttrInt::new_line_height_absolute(units(h)).into(), 0, usize::MAX >> 33),
            _ => {}
        }
        layout.set_attributes(Some(&attributes));
        if text.contains('\t') {
            let mut tabs: Vec<(f32, pango::TabAlign)> = look.tabs.iter().map(|t| (t.at - origin, match t.align { Align::Left => pango::TabAlign::Left, Align::Centre => pango::TabAlign::Center, Align::Right => pango::TabAlign::Right, Align::Justify => pango::TabAlign::Decimal })).collect();
            if first < 0.0 {
                // What hangs out ends where the other lines begin.
                tabs.push((-first, pango::TabAlign::Left));
            }
            tabs.retain(|t| t.0 > 0.5);
            tabs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut next = (tabs.last().map_or(0.0, |t| t.0 + origin) / 36.0).floor() * 36.0 + 36.0 - origin;
            while next < width.unwrap_or(720.0) + 36.0 && tabs.len() < 200 {
                if next > 0.5 {
                    tabs.push((next, pango::TabAlign::Left));
                }
                next += 36.0;
            }
            let mut array = pango::TabArray::new(tabs.len() as i32, false);
            for (i, (at, align)) in tabs.iter().enumerate() {
                // A tab at the very edge would push its text to the next line.
                let at = width.map_or(*at, |w| at.min(w - 0.2));
                array.set_tab(i as i32, *align, units(at));
            }
            layout.set_tabs(Some(&array));
        }
        layout
    }

    fn things<'p>(&self, para: &'p Para, from: usize, to: usize) -> impl Iterator<Item = (usize, &'p Thing)> {
        let first = para.things.partition_point(|t| (t.0 as usize) < from);
        para.things[first..].iter().map(|t| (t.0 as usize, &t.1)).take_while(move |t| t.0 < to)
    }

    /// The size of a shape in the text; one wider than its column gets smaller.
    fn fit(&self, shape: &Shape, width: Option<f32>) -> (f32, f32) {
        let k = width.map_or(1.0, |w| (w / shape.w.max(0.1)).min(1.0)).min(700.0 / shape.h.max(0.1)).min(1.0);
        (shape.w * k, shape.h * k)
    }

    fn note_mark(&self, n: u32, look: &Look) -> pango::Layout {
        let layout = self.plain(&(n + 1).to_string(), &Look { rise: Rise::None, size: look.size * 0.62, ..look.clone() });
        layout.set_line_spacing(1.0);
        layout
    }

    fn note_height(&self, n: u32, width: f32) -> f32 {
        let key = (n, width as i32);
        if let Some(h) = self.notes.borrow().get(&key) {
            return *h;
        }
        let mut flow = Flow::free(self, width);
        flow.blocks(self.doc.notes.get(n as usize).map_or(&[], |n| &n[..]));
        self.notes.borrow_mut().insert(key, flow.y);
        flow.y
    }

    /// Page numbers written into the edge of a page.
    fn filled(&self, para: &Para) -> Option<Para> {
        if !para.things.iter().any(|t| matches!(t.1, Thing::PageNumber | Thing::PageCount)) {
            return None;
        }
        let said = self.said.borrow();
        let mut out = Para { text: String::new(), spans: vec![], things: vec![], ..para.clone() };
        let mut from = 0;
        for (end, look) in &para.spans {
            for (i, c) in para.text[from..*end as usize].char_indices() {
                let thing = para.things.iter().find(|t| t.0 as usize == from + i && c == HOLE);
                match thing.map(|t| &t.1) {
                    Some(Thing::PageNumber) => out.push(&said.0, look),
                    Some(Thing::PageCount) => out.push(&said.1, look),
                    Some(other) => out.put(other.clone(), look),
                    None => out.push(c.encode_utf8(&mut [0; 4]), look),
                }
            }
            from = *end as usize;
        }
        Some(out)
    }

    /// The widths of a table's columns in this much room.
    fn columns(&self, table: &Table, room: f32) -> Rc<Vec<f32>> {
        let sum: f32 = table.columns.iter().sum();
        let narrow = self.reading.is_some() && sum > room;
        if sum > 1.0 {
            let k = if narrow { room / sum } else { 1.0 };
            return Rc::new(table.columns.iter().map(|c| c * k).collect());
        }
        let key = (table as *const Table as usize, room as i32);
        if let Some(known) = self.widths.borrow().get(&key) {
            return known.clone();
        }
        let count = table.columns.len();
        let (mut least, mut most) = (vec![8f32; count], vec![8f32; count]);
        for wide in [false, true] {
            for cell in table.rows.iter().take(150).flat_map(|r| &r.cells).filter(|c| (c.wide > 1) == wide && c.column + c.wide <= count) {
                let pad = cell.pad[1] + cell.pad[3];
                let (mut a, mut b) = (0f32, 0f32);
                for block in &cell.blocks {
                    match block {
                        Block::Para(p) => {
                            let (x, y) = self.extent(&self.doc.paras[*p as usize]);
                            (a, b) = (a.max(x), b.max(y));
                        }
                        Block::Table(t) => {
                            let w: f32 = if t.columns.iter().sum::<f32>() > 1.0 { t.columns.iter().sum() } else { t.columns.len() as f32 * 50.0 };
                            (a, b) = (a.max(w * 0.6), b.max(w));
                        }
                        _ => {}
                    }
                }
                let span = cell.column..cell.column + cell.wide;
                for (all, need) in [(&mut least, a + pad), (&mut most, b + pad)] {
                    let have: f32 = all[span.clone()].iter().sum();
                    if need > have {
                        all[span.clone()].iter_mut().for_each(|w| *w += (need - have) / cell.wide as f32);
                    }
                }
            }
        }
        let (small, large): (f32, f32) = (least.iter().sum(), most.iter().sum());
        let made: Vec<f32> = if large <= room {
            let k = if table.full { room / large.max(1.0) } else { 1.0 };
            most.iter().map(|w| w * k).collect()
        } else if small < room {
            let k = (room - small) / (large - small).max(0.1);
            least.iter().zip(&most).map(|(a, b)| a + (b - a) * k).collect()
        } else {
            least.iter().map(|w| w * room / small.max(1.0)).collect()
        };
        let made = Rc::new(made);
        self.widths.borrow_mut().insert(key, made.clone());
        made
    }

    /// The widest word, and the whole on one line.
    fn extent(&self, para: &Para) -> (f32, f32) {
        let to = floor(&para.text, PIECE.min(para.text.len()));
        let side = para.look.left + para.look.right;
        let marker = if para.marker.is_some() && para.look.left < 1.0 { 20.0 } else { 0.0 };
        let layout = self.layout(&Para { look: Arc::new(ParaLook { align: Align::Left, ..(*para.look).clone() }), ..para.clone() }, 0, to, None, 0.0, 0.0, true);
        let whole = layout.size().0 as f32 / UNIT + 0.5;
        layout.set_wrap(pango::WrapMode::Word);
        layout.set_width(0);
        (layout.size().0 as f32 / UNIT + 0.5 + side + marker, whole + side + marker)
    }

    // ---- pages

    fn section(&self, block: u32) -> usize {
        self.doc.sections.partition_point(|s| s.from as u32 <= block).max(1) - 1
    }

    pub fn start(&self) -> Start {
        Start { at: Cursor::default(), number: self.doc.sections[0].number_from.unwrap_or(1), first: true }
    }

    /// Lays out the page that starts there. Without `edges` its header and footer are left out.
    pub fn page(&self, start: &Start, edges: bool) -> Page {
        if let Some(width) = self.reading {
            return self.strip(start, width);
        }
        let doc = self.doc.clone();
        let mut section = self.section(start.at.block);
        let sheet = &doc.sections[section];
        self.said.borrow_mut().0 = sheet.numbers.write(start.number);
        let mut items = vec![];
        let room = sheet.width - sheet.margin[1] - sheet.margin[3];
        let kind = if start.first && sheet.first_differs { 1 } else if doc.even_differs && start.number.is_multiple_of(2) { 2 } else { 0 };
        let (mut top, mut bottom) = (sheet.margin[0], sheet.height - sheet.margin[2]);
        for (blocks, head) in [(&sheet.heads[kind], true), (&sheet.feet[kind], false)] {
            let Some(blocks) = blocks else { continue };
            let known = self.edges.borrow().get(&(section, kind, head)).copied();
            let height = known.filter(|_| !edges).unwrap_or_else(|| {
                let mut flow = Flow { x: sheet.margin[3], quiet: true, sheet: Some(sheet), ..Flow::free(self, room) };
                flow.y = if head { sheet.head_at } else { 0.0 };
                flow.blocks(blocks);
                let height = if head { flow.y - sheet.head_at } else { flow.y };
                if !head {
                    let down = sheet.height - sheet.foot_at - height;
                    flow.all().iter_mut().for_each(|i| i.shift(0.0, down));
                }
                items.append(&mut flow.under);
                items.append(&mut flow.items);
                height
            });
            self.edges.borrow_mut().insert((section, kind, head), height);
            // A tall header pushes the text down, but never off the page.
            if head { top = top.max(sheet.head_at + height).min(sheet.height * 0.6) } else { bottom = bottom.min(sheet.height - sheet.foot_at - height).max(sheet.height * 0.65) }
        }

        let mut at = start.at;
        let mut flow = Flow { sheet: Some(sheet), limit: bottom, y: top, soft: at != Cursor::default(), ..Flow::free(self, room) };
        let mut columns = (sheet.columns, sheet.gap);
        let mut column_top = top;
        let mut column = 0;
        let width_of = |c: (usize, f32)| (room - c.1 * (c.0 - 1) as f32) / c.0 as f32;
        flow.w = width_of(columns);
        flow.x = sheet.margin[3];
        let mut lowest = top;
        let mut first_of_next = false;
        while let Some(block) = doc.blocks.get(at.block as usize) {
            // A new section may go on down the page, with columns of its own.
            while let Some(next) = doc.sections.get(section + 1).filter(|s| s.from as u32 <= at.block) {
                section += 1;
                if at.block > start.at.block || at.byte > 0 || at.row > 0 {
                    if !next.same_page || (next.width - sheet.width).abs() > 1.0 || (next.height - sheet.height).abs() > 1.0 {
                        first_of_next = true;
                        break;
                    }
                    lowest = lowest.max(flow.y);
                    columns = (next.columns, next.gap);
                    (column, column_top) = (0, lowest);
                    flow.y = lowest;
                    flow.w = width_of(columns);
                    flow.x = sheet.margin[3];
                }
            }
            if first_of_next {
                break;
            }
            let full = match block {
                Block::PageBreak => {
                    at = Cursor { block: at.block + 1, ..Cursor::default() };
                    break;
                }
                Block::ColumnBreak => {
                    at = Cursor { block: at.block + 1, ..Cursor::default() };
                    true
                }
                _ => {
                    let hard = matches!(block, Block::Para(p) if doc.paras[*p as usize].look.page_before) && at.byte == 0;
                    if hard && !(flow.fresh() && column == 0) {
                        break;
                    }
                    !flow.next(&doc.blocks, &mut at)
                }
            };
            if full {
                lowest = lowest.max(flow.y);
                column += 1;
                if column >= columns.0 {
                    break;
                }
                flow.x += flow.w + columns.1;
                flow.y = column_top;
                flow.began = flow.items.len();
                flow.soft = true;
            }
        }
        let more = (at.block as usize) < doc.blocks.len();
        // Two pages that start at the same place would never end.
        let more = more && at != start.at;
        let mut under = std::mem::take(&mut flow.under);
        let notes = std::mem::take(&mut flow.notes);
        let height = flow.notes_height;
        items.append(&mut under);
        items.append(&mut flow.items);
        if !notes.is_empty() {
            let mut foot = Flow { x: sheet.margin[3], y: bottom - height + 6.0, sheet: Some(sheet), ..Flow::free(self, room) };
            foot.items.push(Item::Colour(Area::new(foot.x, foot.y - 4.0, 144f32.min(room), 0.5), self.tone.ink()));
            for n in notes {
                foot.blocks(&doc.notes[n as usize]);
            }
            items.append(&mut foot.items);
        }
        let next_section = self.section(at.block);
        let begins = more && next_section != self.section(start.at.block) && doc.sections[next_section].from as u32 == at.block && at.byte == 0 && at.row == 0 && at.skip == 0.0;
        let number = if begins { doc.sections[next_section].number_from } else { None }.unwrap_or(start.number.saturating_add(1));
        Page { width: sheet.width, height: sheet.height, items, next: more.then_some(Start { at, number, first: begins }) }
    }

    /// A piece of the endless page. The notes follow the text, as more blocks.
    fn strip(&self, start: &Start, width: f32) -> Page {
        let doc = self.doc.clone();
        let mut at = start.at;
        let mut flow = Flow { limit: STRIP, ..Flow::free(self, width) };
        let text = doc.blocks.len();
        let end = text + doc.notes.len();
        while (at.block as usize) < end {
            let on = at.block as usize;
            let done = if on >= text {
                if on == text && at.byte == 0 && at.row == 0 {
                    flow.rule();
                }
                // Notes are short: each is kept whole.
                flow.blocks(&doc.notes[on - text]);
                at = Cursor { block: at.block + 1, ..Cursor::default() };
                flow.y < STRIP
            } else if matches!(doc.blocks[on], Block::PageBreak | Block::ColumnBreak) {
                at.block += 1;
                if flow.y > 0.0 || at.block > 1 {
                    flow.y += 40.0;
                }
                flow.y < STRIP
            } else {
                flow.next(&doc.blocks, &mut at)
            };
            if !done {
                break;
            }
        }
        let more = (at.block as usize) < end && at != start.at;
        let mut items = std::mem::take(&mut flow.under);
        items.append(&mut flow.items);
        Page { width, height: flow.y.max(1.0), items, next: more.then_some(Start { at, number: start.number + 1, first: false }) }
    }
}

/// The nearest place for a cut at or before `at`.
fn floor(text: &str, at: usize) -> usize {
    (0..=at.min(text.len())).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0)
}

/// Room that is being filled from the top.
pub struct Flow<'a> {
    set: &'a Setter,
    pub items: Vec<Item>,
    /// What lies behind the text.
    under: Vec<Item>,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub limit: f32,
    sheet: Option<&'a Section>,
    /// Areas that text goes around.
    floats: Vec<Area>,
    notes: Vec<u32>,
    notes_height: f32,
    /// The page began by itself, so space above its first paragraph is dropped.
    soft: bool,
    /// Items before these belong to the column before.
    began: usize,
    /// Text that is not part of the document's own flow, like headers.
    pub quiet: bool,
    /// Fields such as the number of a slide say what is true here.
    pub fills: bool,
    /// White letters, on a dark ground.
    bright: bool,
    depth: usize,
}

struct Mark(usize, usize, usize, usize, f32, f32);

impl<'a> Flow<'a> {
    pub fn free(set: &'a Setter, w: f32) -> Self {
        Flow { set, items: vec![], under: vec![], x: 0.0, y: 0.0, w, limit: ENDLESS, sheet: None, floats: vec![], notes: vec![], notes_height: 0.0, soft: false, began: 0, quiet: false, fills: false, bright: false, depth: 0 }
    }

    fn all(&mut self) -> Vec<&mut Item> {
        self.items.iter_mut().chain(&mut self.under).collect()
    }

    fn fresh(&self) -> bool {
        self.items.len() == self.began
    }

    fn mark(&self) -> Mark {
        Mark(self.items.len(), self.under.len(), self.floats.len(), self.notes.len(), self.notes_height, self.y)
    }

    fn back(&mut self, to: &Mark) {
        self.items.truncate(to.0);
        self.under.truncate(to.1);
        self.floats.truncate(to.2);
        self.notes.truncate(to.3);
        (self.notes_height, self.y) = (to.4, to.5);
    }

    fn ink(&self) -> gdk::RGBA {
        if self.bright { gdk::RGBA::WHITE } else { self.set.tone.ink() }
    }

    fn tint(&self, c: Option<Rgb>) -> gdk::RGBA {
        c.map_or(self.ink(), |c| rgba(self.set.tone.of(c), 1.0))
    }

    /// Everything, one below the other, however tall it gets.
    pub fn blocks(&mut self, blocks: &[Block]) {
        if self.depth > 12 {
            return;
        }
        self.depth += 1;
        let mut at = Cursor::default();
        while (at.block as usize) < blocks.len() {
            if matches!(blocks[at.block as usize], Block::PageBreak | Block::ColumnBreak) {
                at.block += 1;
            } else if !self.next(blocks, &mut at) {
                break;
            }
        }
        self.depth -= 1;
    }

    /// Puts the block at the cursor, or as much of it as fits, and moves the cursor on. False when the room is full.
    fn next(&mut self, blocks: &[Block], at: &mut Cursor) -> bool {
        let doc = self.set.doc.clone();
        let look = |i: usize| match blocks.get(i) { Some(Block::Para(p)) => Some(&doc.paras[*p as usize]), _ => None };
        let i = at.block as usize;
        match &blocks[i] {
            Block::Para(p) => {
                let mark = self.mark();
                let fresh = self.fresh();
                let para = &doc.paras[*p as usize];
                let around = (i.checked_sub(1).and_then(look), look(i + 1));
                match self.para(*p, para, at.byte as usize, around) {
                    Put::All => {
                        // A heading does not stay behind alone.
                        if para.look.keep_next && !fresh && self.limit < ENDLESS && self.lonely(blocks, i + 1) {
                            self.back(&mark);
                            return false;
                        }
                        *at = Cursor { block: at.block + 1, ..Cursor::default() };
                        true
                    }
                    Put::Upto(byte) => {
                        at.byte = byte as u32;
                        false
                    }
                    Put::Nothing => {
                        self.back(&mark);
                        false
                    }
                }
            }
            Block::Table(t) => {
                let mark = self.mark();
                match self.table(t, at.row as usize, at.skip) {
                    None => {
                        *at = Cursor { block: at.block + 1, ..Cursor::default() };
                        true
                    }
                    Some((row, skip)) => {
                        if (row as u32, skip) == (at.row, at.skip) {
                            self.back(&mark);
                        }
                        (at.row, at.skip) = (row as u32, skip);
                        false
                    }
                }
            }
            Block::Rule => {
                self.rule();
                at.block += 1;
                true
            }
            Block::PageBreak | Block::ColumnBreak => {
                at.block += 1;
                false
            }
        }
    }

    fn rule(&mut self) {
        self.y += 10.0;
        let colour = self.ink().with_alpha(0.28);
        self.items.push(Item::Colour(Area::new(self.x, self.y, self.w, 0.75), colour));
        self.y += 10.0;
    }

    /// Whether what follows a heading finds no room below it.
    fn lonely(&mut self, blocks: &[Block], next: usize) -> bool {
        let doc = self.set.doc.clone();
        let need = match blocks.get(next) {
            Some(Block::Para(p)) => {
                let para = &doc.paras[*p as usize];
                // Two lines, or the picture it holds.
                let line = para.look_at(0).size * 1.2;
                let picture = para.shapes().filter(|s| s.place.beside == Beside::Letter).map(|s| s.h).fold(0.0, f32::max).min(500.0);
                para.look.before + (line * 2.0).max(picture)
            }
            Some(Block::Table(_)) => 30.0,
            _ => 0.0,
        };
        self.y + need > self.limit - self.notes_height
    }

    fn para(&mut self, id: u32, para: &Para, from: usize, around: (Option<&Para>, Option<&Para>)) -> Put {
        let filled = if self.quiet || self.fills { self.set.filled(para) } else { None };
        let para = filled.as_ref().unwrap_or(para);
        let look = &*para.look;
        let flowing = self.set.doc.flowing;
        let same = |other: Option<&Para>| other.is_some_and(|o| o.look.fill == look.fill && o.look.borders == look.borders && o.look.within == look.within && (look.fill.is_some() || look.borders.iter().any(Option::is_some)));
        let close = |other: Option<&Para>| look.close && other.is_some_and(|o| o.look.style == look.style);
        let (joined, joins) = (from == 0 && same(around.0), same(around.1));
        if from == 0 && !close(around.0) && !(self.soft && self.fresh()) {
            self.y += look.before * self.set.shrink.get();
        }
        let dressed = look.fill.is_some() || look.borders.iter().any(Option::is_some);
        // Room between the text and the edge of its box.
        let (side, rim) = match (flowing, look.fill.is_some()) { (true, true) => (10.0, 7.0), (true, false) if look.borders[1].is_some() || look.borders[3].is_some() => (12.0, 3.0), (true, false) => (0.0, 3.0), _ => (4.0, 1.0) };
        let inset = if flowing && look.fill.is_some() { side } else { 0.0 };
        if dressed && !joined && from == 0 {
            self.y += rim;
        }
        let (top, before) = (self.y, self.items.len());
        if from == 0 {
            for shape in para.shapes().filter(|s| s.place.beside != Beside::Letter).cloned().collect::<Vec<_>>() {
                self.float(&shape);
            }
        }
        let left = look.left.clamp(-self.w, self.w * 0.7) + inset;
        let right = (look.right + inset).clamp(-self.w, (self.w - left) * 0.7);
        let mut at = from;
        loop {
            let (mut x0, mut x1) = (self.x + left, self.x + self.w - right);
            let probe = para.look_at(at).size * 1.2;
            let mut until = f32::MAX;
            let mut below = None;
            for f in &self.floats {
                if f.y < self.y + probe && f.y + f.h > self.y + 0.5 && f.x < x1 && f.x + f.w > x0 {
                    if f.x - x0 < x1 - f.x - f.w { x0 = f.x + f.w } else { x1 = f.x }
                    until = until.min(f.y + f.h);
                    if x1 - x0 < 60.0 {
                        below = Some(f.y + f.h);
                        break;
                    }
                } else if f.y >= self.y + probe {
                    until = until.min(f.y);
                }
            }
            if let Some(y) = below {
                self.y = y;
                continue;
            }
            // The bullet or number, and where the first line starts behind it.
            let mut first = if at == 0 { look.first.max(-(x0 - self.x).max(0.0) - 72.0) } else { 0.0 };
            let mut marker = None;
            if at == 0 && let Some(m) = &para.marker {
                let layout = self.set.plain(&m.text, &m.look);
                let wide = layout.size().0 as f32 / UNIT;
                let start = x0 + first - if m.right { wide } else { 0.0 };
                let end = start + wide;
                first = if end + 1.0 <= x0 { 0.0 } else {
                    let next = look.tabs.iter().map(|t| self.x + t.at).find(|t| *t > end + 1.0).filter(|t| *t < end + 60.0);
                    next.unwrap_or(end + wide.clamp(4.0, 6.0)) - x0
                };
                marker = Some((start, layout, self.tint(m.look.colour)));
            }
            let hang = first.min(0.0);
            let (lx, width) = (x0 + hang, (x1 - x0 - hang).max(8.0));
            let end = if para.text.len() - at > PIECE { let cut = floor(&para.text, at + PIECE); para.text[at..cut].rfind(' ').map_or(cut, |i| at + i + 1) } else { para.text.len() };
            let mut layout = self.set.layout(para, at, end, Some(width), first, lx - self.x, end == para.text.len());
            let all = lines(&layout);
            let mut n = all.iter().take_while(|l| self.y + l.top + 1.0 < until).count().max(1);
            let whole = n == all.len();
            // How many of those lines fit, with the notes they bring along.
            let mut fits = 0;
            let (mut notes, mut height) = (vec![], self.notes_height);
            for (i, line) in all[..n].iter().enumerate() {
                let to = all.get(i + 1).map_or(end - at, |l| l.start);
                let mut extra = height;
                let mut own = vec![];
                if self.limit < ENDLESS && !self.quiet && self.set.reading.is_none() {
                    for (_, thing) in self.set.things(para, at + line.start, at + to) {
                        if let Thing::Note(n) = thing {
                            let room = self.sheet.map_or(self.w, |s| s.width - s.margin[1] - s.margin[3]);
                            extra += self.set.note_height(*n, room) + if extra == 0.0 { 12.0 } else { 0.0 };
                            own.push(*n);
                        }
                    }
                }
                // A note longer than the page does not push its own line away for ever.
                if self.y + line.bottom > self.limit - extra + 0.5 && !(self.fresh() && i == 0) {
                    break;
                }
                height = extra;
                notes.push(own);
                fits = i + 1;
            }
            if fits < n && self.limit < ENDLESS {
                // No first or last line of a paragraph alone.
                if whole && n - fits == 1 && fits > 2 {
                    fits -= 1;
                }
                if (fits == 1 && at == 0 && all.len() > 1 || look.keep_lines && at == 0 && fits > 0 && all.last().is_some_and(|l| l.bottom < self.limit * 0.6)) && !self.fresh() {
                    fits = 0;
                }
                if fits == 0 {
                    return if at == from { Put::Nothing } else { Put::Upto(at) };
                }
                n = fits;
            }
            if notes[..n.min(notes.len())].iter().any(|o| !o.is_empty()) {
                self.notes_height = height.min(self.limit * 0.6);
                self.notes.extend(notes.into_iter().take(n).flatten());
            }
            let cut = if n < all.len() { at + all[n].start } else { end };
            if n < all.len() {
                // The space after the last word is no reason for one more line.
                let words = at + para.text[at..cut].trim_end_matches(' ').len();
                layout = self.set.layout(para, at, if words > at { words } else { cut }, Some(width), first, lx - self.x, false);
            }
            self.set_down(id, para, at, cut, &all, lx, width, layout, marker);
            self.y += all[n - 1].bottom;
            at = cut;
            if fits == n && n < all.len() && !whole_until(&all, n, self.y, until) {
                self.dress(look, top, before, joined || from > 0, true, left, right, side, rim);
                return Put::Upto(at);
            }
            if at >= para.text.len() {
                break;
            }
        }
        if dressed && !joins {
            self.y += rim;
        }
        let bottom = self.y;
        if dressed {
            self.y = bottom - if joins { 0.0 } else { rim };
            self.dress(look, top, before, joined || from > 0, joins, left, right, side, rim);
            self.y = bottom;
        }
        if !close(around.1) {
            self.y += look.after * self.set.shrink.get();
        }
        if dressed && joins && let Some(next) = around.1 {
            // One box around both, without a gap.
            let gap = look.after + next.look.before;
            if gap > 0.0 {
                let (x0, x1) = self.sides_of(look, left, right, side);
                if let Some(fill) = look.fill {
                    self.items.push(Item::Colour(Area::new(x0, bottom, x1 - x0, gap), rgba(self.set.tone.of(fill), 1.0)));
                }
                for (edge, x) in [(look.borders[1], x1), (look.borders[3], x0)] {
                    if let Some(b) = edge {
                        self.items.push(Item::Edge((x, bottom), (x, bottom + gap), b, self.tint(b.colour)));
                    }
                }
            }
        }
        Put::All
    }

    /// The left and the right side of the box a paragraph stands in.
    fn sides_of(&self, look: &ParaLook, left: f32, right: f32, side: f32) -> (f32, f32) {
        let (l, r) = look.within.map_or((0.0, 0.0), |(l, r)| ((look.left - l).max(0.0), (look.right - r).max(0.0)));
        ((self.x + left - side - l).max(self.x - side), (self.x + self.w - right + side + r).min(self.x + self.w + side))
    }

    /// Fill and borders around the text that was just set.
    #[allow(clippy::too_many_arguments)]
    fn dress(&mut self, look: &ParaLook, top: f32, before: usize, joined: bool, joins: bool, left: f32, right: f32, side: f32, rim: f32) {
        let (x0, x1) = self.sides_of(look, left, right, side);
        let (y0, y1) = (if joined { top } else { top - rim }, if joins { self.y } else { self.y + rim });
        let mut made = vec![];
        if let Some(fill) = look.fill {
            made.push(Item::Colour(Area::new(x0, y0, x1 - x0, y1 - y0), rgba(self.set.tone.of(fill), 1.0)));
        }
        for (i, (a, b)) in [((x0, y0), (x1, y0)), ((x1, y0), (x1, y1)), ((x0, y1), (x1, y1)), ((x0, y0), (x0, y1))].into_iter().enumerate() {
            if let Some(b1) = look.borders[i].filter(|_| !(i == 0 && joined || i == 2 && joins)) {
                made.push(Item::Edge(a, b, b1, self.tint(b1.colour)));
            }
        }
        self.items.splice(before..before, made);
    }

    #[allow(clippy::too_many_arguments)]
    fn set_down(&mut self, id: u32, para: &Para, from: usize, to: usize, all: &[Line], x: f32, width: f32, layout: pango::Layout, marker: Option<(f32, pango::Layout, gdk::RGBA)>) {
        let y = self.y;
        let ink = self.ink();
        if let Some((mx, mark, ink)) = marker {
            let down = all[0].base - mark.baseline() as f32 / UNIT;
            self.items.push(Item::Mark { x: mx, y: y + down, layout: mark, ink });
        }
        let line_of = |at: usize| &all[all.partition_point(|l| l.start <= at).max(1) - 1];
        // What a tab is filled with: dots up to the page number.
        if let Some(c) = para.look.tabs.iter().find_map(|t| t.leader) {
            for (i, _) in para.text[from..to].match_indices('\t').take(50) {
                let gap = layout.index_to_pos(i as i32);
                let look = para.look_at(from + i);
                let one = self.set.plain(&c.to_string().repeat(20), look).size().0 as f32 / 20.0;
                let count = ((gap.width().abs() as f32 - 4.0 * UNIT) / one.max(1.0)) as i32;
                if (3..2000).contains(&count) {
                    let dots = self.set.plain(&c.to_string().repeat(count as usize), look);
                    let end = (gap.x() + gap.width()) as f32 / UNIT;
                    let dx = x + end - dots.size().0 as f32 / UNIT - 2.0;
                    let down = line_of(i).base - dots.baseline() as f32 / UNIT;
                    self.items.push(Item::Mark { x: dx, y: y + down, layout: dots, ink: self.tint(look.colour) });
                }
            }
        }
        for (at, thing) in self.set.things(para, from, to) {
            let place = layout.index_to_pos((at - from) as i32);
            let (px, base) = (x + place.x() as f32 / UNIT, y + line_of(at - from).base);
            match thing {
                Thing::Shape(shape) if shape.place.beside == Beside::Letter => {
                    let (w, h) = self.set.fit(shape, Some(width));
                    self.shape(shape, Area::new(px, base - h, w, h));
                }
                Thing::Note(n) => {
                    let look = para.look_at(at);
                    let mark = self.set.note_mark(*n, look);
                    let rise = look.size * 0.33;
                    let (w, h) = (mark.size().0 as f32 / UNIT, mark.size().1 as f32 / UNIT);
                    let my = base - rise - mark.baseline() as f32 / UNIT;
                    let ink = if self.set.doc.flowing || self.set.reading.is_some() { rgba(self.set.tone.link(), 1.0) } else { self.tint(look.colour) };
                    self.items.push(Item::Link(Area::new(px - 3.0, my - 3.0, w + 6.0, h + 8.0), format!("#note-{n}").into()));
                    self.items.push(Item::Mark { x: px, y: my, layout: mark, ink });
                }
                _ => {}
            }
        }
        // Text with a field filled in is not what stands in the document.
        let filled = self.set.doc.paras.get(id as usize).is_none_or(|p| !std::ptr::eq(p, para));
        self.items.push(if self.quiet || filled { Item::Mark { x, y, layout, ink } } else { Item::Text { x, y, layout, para: id, from: from as u32, ink } });
    }

    /// Puts a shape that does not stand in the text where it says it is.
    fn float(&mut self, shape: &Arc<Shape>) {
        let place = &shape.place;
        let usual = Section { width: self.w, height: self.limit.min(842.0), margin: [0.0; 4], ..Section::default() };
        let sheet = if self.set.reading.is_some() { &usual } else { self.sheet.unwrap_or(&usual) };
        let k = (self.w.max(sheet.width) / shape.w.max(0.1)).min(1.0);
        let (w, h) = (shape.w * k, shape.h * k);
        let solve = |(from, at): (From, At), page: f32, before: f32, after: f32, text: f32, room: f32, size: f32| {
            let (start, room) = match from { From::Page => (0.0, page), From::Margin => (before, page - before - after), From::Text => (text, room) };
            match at { At::Off(v) => start + v * k, At::Start => start, At::Middle => start + (room - size) / 2.0, At::End => start + room - size }
        };
        let m = sheet.margin;
        let mut x = solve(place.across, sheet.width, m[3], m[1], self.x, self.w, w);
        let mut y = solve(place.down, sheet.height, m[0], m[2], self.y, h, h);
        if self.set.reading.is_some() {
            // There is no page to be placed on: beside or above its own paragraph.
            x = x.clamp(self.x, (self.x + self.w - w).max(self.x));
            y = self.y;
        } else if self.limit < ENDLESS {
            y = y.clamp(-h * 0.5, (sheet.height - h).max(0.0));
        }
        let area = Area::new(x, y, w, h);
        let behind = place.beside == Beside::Behind;
        let from = self.items.len();
        self.shape(shape, area);
        if behind {
            let made = self.items.split_off(from);
            self.under.extend(made);
        }
        let g = place.gap;
        match place.beside {
            Beside::Around => self.floats.push(Area::new(x - g[3], y - g[0], w + g[1] + g[3], h + g[0] + g[2])),
            Beside::Below => self.floats.push(Area::new(self.x - 1.0, y - g[0], self.w + 2.0, h + g[0] + g[2])),
            // Without pages nothing may lie over the text.
            Beside::Front if self.set.reading.is_some() => self.floats.push(Area::new(self.x - 1.0, y, self.w + 2.0, h + 6.0)),
            _ => {}
        }
    }

    /// A shape with its text, its table, its chart and what is grouped in it.
    pub fn shape(&mut self, shape: &Arc<Shape>, area: Area) {
        if self.depth > 12 {
            return;
        }
        self.depth += 1;
        let turned = shape.turn % 360.0 != 0.0;
        if turned {
            self.items.push(Item::Turn(area, shape.turn));
        }
        self.items.push(Item::Shape(area, shape.clone()));
        if let Some(link) = &shape.link {
            self.items.push(Item::Link(area, link.clone()));
        }
        if let Some(frame) = &shape.text {
            self.frame(frame, area, dark(&shape.fill));
        }
        if let Some(table) = &shape.table {
            let mut flow = Flow { x: area.x, y: area.y, quiet: self.quiet, fills: self.fills, depth: self.depth, ..Flow::free(self.set, area.w) };
            flow.table(table, 0, 0.0);
            self.items.append(&mut flow.items);
        }
        if let Some(chart) = &shape.chart {
            super::chart::lay(self.set, chart, area, self.ink(), &mut self.items);
        }
        let (kx, ky) = (area.w / shape.w.max(0.01), area.h / shape.h.max(0.01));
        for kid in &shape.kids {
            self.shape(kid, Area::new(area.x + kid.x * kx, area.y + kid.y * ky, kid.w * kx, kid.h * ky));
        }
        if turned {
            self.items.push(Item::Turned);
        }
        self.depth -= 1;
    }

    fn frame(&mut self, frame: &Frame, area: Area, bright: bool) {
        // Text on its side is laid out lying down and turned with its box.
        let quarter = frame.turn % 2 != 0;
        let real = area;
        let area = if quarter { Area::new(area.x + (area.w - area.h) / 2.0, area.y + (area.h - area.w) / 2.0, area.h, area.w) } else { area };
        let [top, right, bottom, left] = frame.pad;
        let room = (area.w - left - right).max(4.0);
        let tall = (area.h - top - bottom).max(1.0);
        let old = self.set.shrink.get();
        let lay = |k: f32| {
            self.set.shrink.set(old * k);
            // Text that does not wrap may be wider than its box, and hangs over evenly.
            let doc = &self.set.doc;
            let need = if frame.wrap { room } else { frame.blocks.iter().map(|b| if let Block::Para(p) = b { self.set.extent(&doc.paras[*p as usize]).1 } else { 0.0 }).fold(room, f32::max) };
            let shift = match frame.blocks.first() { Some(Block::Para(p)) if need > room => match doc.paras[*p as usize].look.align { Align::Centre => (room - need) / 2.0, Align::Right => room - need, _ => 0.0 }, _ => 0.0 };
            let mut flow = Flow { x: area.x + left + shift, bright, quiet: self.quiet, fills: self.fills, depth: self.depth, ..Flow::free(self.set, need) };
            flow.blocks(&frame.blocks);
            self.set.shrink.set(old);
            flow
        };
        let mut flow = lay(1.0);
        if frame.shrink {
            for k in [0.92, 0.85, 0.78, 0.7, 0.62, 0.54, 0.46, 0.38, 0.3] {
                if flow.y <= tall + 1.0 {
                    break;
                }
                flow = lay(k);
            }
        }
        let down = area.y + top + match frame.stand { Stand::Top => 0.0, Stand::Middle => (tall - flow.y) / 2.0, Stand::Bottom => tall - flow.y };
        flow.all().iter_mut().for_each(|i| i.shift(0.0, down));
        if frame.turn != 0 {
            self.items.push(Item::Turn(real, frame.turn as f32 * 90.0));
        }
        self.items.append(&mut flow.under);
        self.items.append(&mut flow.items);
        if frame.turn != 0 {
            self.items.push(Item::Turned);
        }
    }

    // ---- tables

    fn cell(&self, cell: &TableCell, width: f32) -> (Vec<Item>, f32) {
        let bright = cell.fill.map_or(self.bright, |c| luma(c) < 0.42 && self.set.tone != Tone::Dark);
        let mut flow = Flow { x: cell.pad[3], y: cell.pad[0], bright, quiet: self.quiet, fills: self.fills, depth: self.depth + 1, ..Flow::free(self.set, (width - cell.pad[1] - cell.pad[3]).max(4.0)) };
        flow.blocks(&cell.blocks);
        let mut items = std::mem::take(&mut flow.under);
        items.append(&mut flow.items);
        (items, flow.y + cell.pad[2])
    }

    /// Sets rows from `row` on, the first without its upper `skip` points. Says where the next page goes on.
    fn table(&mut self, table: &Table, row: usize, skip: f32) -> Option<(usize, f32)> {
        if self.depth > 10 {
            return None;
        }
        let columns = self.set.columns(table, self.w - if self.set.reading.is_some() { table.indent.max(0.0) } else { 0.0 });
        let edges: Vec<f32> = std::iter::once(0.0).chain(columns.iter().scan(0.0, |x, w| { *x += w; Some(*x) })).collect();
        let whole = edges.last().copied().unwrap_or(0.0);
        let x = self.x + match table.align { Align::Centre => (self.w - whole) / 2.0, Align::Right => self.w - whole, _ => if self.set.reading.is_some() { table.indent.max(0.0) } else { table.indent } };
        let at = |c: usize| x + edges[c.min(edges.len() - 1)];
        // Cells over several rows: cell, items, height, where it starts, its last row.
        let mut open: Vec<(&TableCell, Vec<Item>, f32, f32, usize)> = vec![];
        let heads = table.rows.iter().take_while(|r| r.head).count();
        let mut order: Vec<usize> = if row >= heads.max(1) && heads < table.rows.len() && self.limit < ENDLESS { (0..heads).collect() } else { vec![] };
        order.extend(row..table.rows.len());
        let mut late: Vec<Item> = vec![];
        // The rest of cells that began on the page before is only their ground.
        for (back, before) in table.rows.iter().enumerate().take(row).skip(row.saturating_sub(200)) {
            open.extend(before.cells.iter().filter(|c| back + c.tall > row).map(|c| (c, vec![], 0.0, self.y, back + c.tall - 1)));
        }
        let began = self.y;
        for r in order {
            let made = &table.rows[r];
            let repeated = r < row;
            let skip = if r == row { skip } else { 0.0 };
            let mut cells: Vec<(&TableCell, Vec<Item>, f32)> = made.cells.iter().map(|c| {
                let (items, h) = self.cell(c, at(c.column + c.wide) - at(c.column));
                (c, items, h)
            }).collect();
            let mut height = cells.iter().filter(|c| c.0.tall <= 1).map(|c| c.2).fold(made.height, f32::max);
            if made.exact && made.height > 0.0 {
                height = made.height;
            }
            for (_, _, need, from, last) in &open {
                if *last == r {
                    height = height.max(from + need - self.y);
                }
            }
            height = height.max(1.0);
            let left = height - skip;
            let room = self.limit - self.notes_height - self.y;
            if left > room + 0.5 && !repeated {
                // As many whole lines as every cell can show.
                let mut cut = room;
                loop {
                    let crossed = cells.iter().flat_map(|c| &c.1).flat_map(|i| match i {
                        Item::Text { y, layout, .. } | Item::Mark { y, layout, .. } => lines(layout).into_iter().map(|l| (y + l.top, y + l.bottom)).collect::<Vec<_>>(),
                        Item::Shape(a, s) if s.picture.is_some() && a.h < room => vec![(a.y, a.y + a.h)],
                        _ => vec![],
                    }).filter(|(a, b)| *a + 0.1 < cut + skip && *b - 0.1 > cut + skip).map(|l| l.0 - skip).fold(f32::MAX, f32::min);
                    if crossed == f32::MAX { break }
                    cut = crossed;
                }
                let alone = self.fresh() || self.y <= began + 0.1 && self.soft && self.items.len() == self.began;
                if cut < 12.0 || made.exact {
                    if !alone {
                        self.close_open(open, late, r, &at);
                        return Some((r, skip));
                    }
                    // Nothing can be cut there, and a whole page was not enough: cut anywhere.
                    cut = room.max(12.0);
                }
                let y = self.y;
                for (c, items, _) in cells {
                    self.box_of(c, at(c.column), y, at(c.column + c.wide) - at(c.column), cut, &mut late, skip == 0.0, false);
                    self.put_cut(items, at(c.column), y - skip, Area::new(at(c.column), y, at(c.column + c.wide) - at(c.column), cut));
                }
                self.y += cut;
                self.close_open(open, late, r, &at);
                return Some((r, skip + cut));
            }
            let y = self.y;
            for (c, mut items, h) in cells.drain(..) {
                if c.tall > 1 && !repeated {
                    open.push((c, items, h, y, r + c.tall - 1));
                    continue;
                }
                let w = at(c.column + c.wide) - at(c.column);
                self.box_of(c, at(c.column), y, w, left, &mut late, skip == 0.0, true);
                if skip > 0.0 || made.exact && h > height + 1.0 {
                    self.put_cut(items, at(c.column), y - skip, Area::new(at(c.column), y, w, left));
                    continue;
                }
                let down = match c.stand { Stand::Top => 0.0, Stand::Middle => (height - h) / 2.0, Stand::Bottom => height - h }.max(0.0);
                items.iter_mut().for_each(|i| i.shift(at(c.column), y + down));
                self.items.append(&mut items);
            }
            self.y += left;
            let (done, rest) = open.into_iter().partition(|o| o.4 <= r);
            open = rest;
            self.close_open(done, vec![], r, &at);
        }
        let last = table.rows.len();
        self.close_open(open, late, last, &at);
        None
    }

    fn put_cut(&mut self, mut items: Vec<Item>, x: f32, y: f32, area: Area) {
        if items.is_empty() {
            return;
        }
        items.iter_mut().for_each(|i| i.shift(x, y));
        self.items.push(Item::Clip(Area::new(area.x, area.y, area.w, area.h + 0.3)));
        self.items.append(&mut items);
        self.items.push(Item::Unclip);
    }

    /// Draws cells that end here, or that the page ends.
    fn close_open(&mut self, open: Vec<(&TableCell, Vec<Item>, f32, f32, usize)>, mut late: Vec<Item>, row: usize, at: &dyn Fn(usize) -> f32) {
        for (c, mut items, h, from, last) in open {
            let (x, w, height) = (at(c.column), at(c.column + c.wide) - at(c.column), self.y - from);
            if height <= 0.5 {
                continue;
            }
            self.box_of(c, x, from, w, height, &mut late, true, last <= row);
            let down = match c.stand { Stand::Top => 0.0, Stand::Middle => (height - h) / 2.0, Stand::Bottom => height - h }.max(0.0);
            items.iter_mut().for_each(|i| i.shift(0.0, down));
            self.put_cut(items, x, from, Area::new(x, from, w, height));
        }
        self.items.append(&mut late);
    }

    #[allow(clippy::too_many_arguments)]
    fn box_of(&mut self, cell: &TableCell, x: f32, y: f32, w: f32, h: f32, late: &mut Vec<Item>, top: bool, bottom: bool) {
        if let Some(fill) = cell.fill {
            self.items.push(Item::Colour(Area::new(x, y, w, h), rgba(self.set.tone.of(fill), 1.0)));
        }
        for (i, (a, b)) in [((x, y), (x + w, y)), ((x + w, y), (x + w, y + h)), ((x, y + h), (x + w, y + h)), ((x, y), (x, y + h))].into_iter().enumerate() {
            // A line is drawn where the page cuts a row, too: the cell is closed on both sides.
            let _ = (top, bottom);
            if let Some(border) = cell.borders[i] {
                late.push(Item::Edge(a, b, border, border.colour.map_or(self.set.tone.ink(), |c| rgba(self.set.tone.of(c), 1.0))));
            }
        }
    }
}

/// Whether the text went on because a picture ended beside it, not because the page did.
fn whole_until(all: &[Line], n: usize, y: f32, until: f32) -> bool {
    until < f32::MAX && y + all[n].bottom - all[n].top + 1.0 >= until
}

fn luma(c: Rgb) -> f32 {
    (0.3 * c[0] as f32 + 0.59 * c[1] as f32 + 0.11 * c[2] as f32) / 255.0
}

fn dark(fill: &Fill) -> bool {
    match fill {
        Fill::Solid(c, a) => *a > 0.5 && luma(*c) < 0.42,
        Fill::Gradient(stops, _) => stops.iter().all(|s| luma(s.1) < 0.42),
        _ => false,
    }
}
