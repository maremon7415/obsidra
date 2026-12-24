//! A page that holds only the lines on the screen and some around them, for files of any size, and for bytes.

use obsidra_core::{t, tn};
use super::pages::{Ask, Got, Kind, Pages, Row, read};
use super::bar::Bar;
use super::outline::{Outline, Source};
use super::bytes::{self, Form, Values};
use super::{Text, Wish, asker, coding_at, coding_menu, foot_button, line_asker, number_action};
use crate::settings;
use crate::ui;
use crate::viewer::{Can, Frame, How, Reader, Way, Zoom, syntax};
use crate::chooser::{self, Ask as Question, What};
use adw::prelude::*;
use obsidra_core::lang;
use obsidra_core::text::log::Level;
use obsidra_core::text::tree;
use std::fs::File;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::format;
use obsidra_core::text::decode;
use obsidra_core::text::secret::Hide;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// More rows than this are not kept.
const ROWS: usize = 600;
/// How many are read at once.
const MORE: usize = 150;
/// The clipboard holds what is copied in memory, and so does every program that takes it.
const COPY: u64 = 64 << 20;
const GAP: f64 = 14.0;
/// Bytes in a row from which only the part on the screen is laid out, when every letter is as wide as the next.
const WIDE: usize = 400;

pub struct Line {
    row: Row,
    layout: OnceCell<pango::Layout>,
    /// A part of a long row: the byte it begins at, and its letters.
    part: RefCell<Option<(usize, pango::Layout)>>,
    /// Letters that are all one cell wide, so that places in it need no layout.
    even: bool,
}

impl Line {
    fn new(row: Row) -> Self {
        let even = row.text.len() > WIDE && row.text.bytes().all(|b| (0x20..0x7f).contains(&b));
        Line { row, layout: OnceCell::new(), part: RefCell::default(), even }
    }

    fn forget(&mut self) {
        self.layout.take();
        self.part.take();
    }

    fn holds(&self, place: u64) -> bool {
        self.row.at <= place && place < self.row.end.max(self.row.at + 1)
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Paper {
        pub pages: OnceCell<Pages>,
        pub lines: RefCell<VecDeque<Line>>,
        /// The row at the top, and how much of it is above the edge.
        pub top: Cell<usize>,
        pub over: Cell<f64>,
        pub left: Cell<f64>,
        pub widest: Cell<f64>,
        /// Width of a letter and height of a row.
        pub cell: Cell<(f64, f64)>,
        pub font: RefCell<Option<pango::FontDescription>>,
        /// Reading on, at the bottom and at the top.
        pub reading: Cell<(bool, bool)>,
        pub up: gtk::Adjustment,
        pub across: gtk::Adjustment,
        /// The scroll bars are being set by us.
        pub quiet: Cell<bool>,
        pub picked: Cell<(u64, u64)>,
        pub matches: RefCell<Vec<(u64, u32)>>,
        pub now: Cell<Option<usize>>,
        pub all: Cell<u64>,
        pub show_all: Cell<bool>,
        pub shown: RefCell<HashSet<u64>>,
        pub covers: RefCell<Vec<(u64, graphene::Rect)>>,
        /// Lines go on below, and the width that they were laid out for, in units of Pango.
        pub wrap: Cell<bool>,
        pub fit: Cell<i32>,
        /// Jumps that were asked for and are not here yet.
        pub leaps: Cell<u32>,
        /// The end of the file goes to the bottom of the page.
        pub to_end: Cell<bool>,
        /// Lines were added while the end was on the screen: stay there.
        pub at_end: Cell<bool>,
        pub drag: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Paper {
        const NAME: &'static str = "ObsidraPaper";
        type Type = super::Paper;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Paper {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: std::sync::OnceLock<Vec<glib::subclass::Signal>> = std::sync::OnceLock::new();
            // Something else is selected.
            SIGNALS.get_or_init(|| vec![glib::subclass::Signal::builder("picked").build()])
        }
    }
    impl WidgetImpl for Paper {
        fn size_allocate(&self, w: i32, h: i32, base: i32) {
            self.parent_size_allocate(w, h, base);
            self.obj().settle();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

/// The colours of the letters from a byte on.
fn coloured(runs: &[(u32, u32, u8)], from: usize, len: usize) -> pango::AttrList {
    let dark = adw::StyleManager::default().is_dark();
    let attrs = pango::AttrList::new();
    for (a, b, kind) in runs.iter().filter(|r| r.1 as usize > from && (r.0 as usize) < from + len) {
        let (red, green, blue) = syntax::colour(*kind, dark);
        let mut colour = pango::AttrColor::new_foreground(u16::from(red) * 257, u16::from(green) * 257, u16::from(blue) * 257);
        colour.set_start_index(a.saturating_sub(from as u32));
        colour.set_end_index(b - from as u32);
        attrs.insert(colour);
    }
    attrs
}

glib::wrapper! {
    pub struct Paper(ObjectSubclass<imp::Paper>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Paper {
    fn new(pages: Pages) -> Self {
        let paper: Self = glib::Object::builder().property("css-classes", ["paper", "monospace"].to_value()).property("focusable", true).property("hexpand", true).property("vexpand", true).property("overflow", gtk::Overflow::Hidden).build();
        paper.update_property(&[gtk::accessible::Property::Label(t!("Contents of the file"))]);
        let _ = paper.imp().pages.set(pages);
        paper.imp().fit.set(-1);
        paper.connect();
        paper
    }

    pub fn pages(&self) -> &Pages {
        self.imp().pages.get().expect("set when it was made")
    }

    fn kind(&self) -> Kind {
        self.pages().kind
    }

    /// Forgets how wide everything was when the letters have another size now.
    fn check_font(&self) {
        let imp = self.imp();
        let now = self.pango_context().font_description();
        if *imp.font.borrow() != now {
            imp.font.replace(now);
            imp.cell.set((0.0, 0.0));
            imp.widest.set(0.0);
            self.forget_layouts();
        }
        let fit = if self.wraps() { ((f64::from(self.width()) - self.gutter() - 8.0).max(self.cell().0 * 12.0) * f64::from(pango::SCALE)) as i32 } else { -1 };
        if imp.fit.replace(fit) != fit {
            imp.widest.set(0.0);
            self.forget_layouts();
        }
    }

    fn forget_layouts(&self) {
        self.imp().lines.borrow_mut().iter_mut().for_each(Line::forget);
    }

    fn wraps(&self) -> bool {
        self.imp().wrap.get() && matches!(self.kind(), Kind::Text(_))
    }

    fn set_wrap(&self, on: bool) {
        // What was at the top stays there.
        let place = self.place_at(self.gutter() + 1.0, 0.0);
        let imp = self.imp();
        imp.wrap.set(on);
        imp.left.set(0.0);
        imp.over.set(0.0);
        self.check_font();
        let inside = imp.lines.borrow().get(imp.top.get()).and_then(|l| self.spans(l, place, place + 1).first().map(|s| s.1));
        imp.over.set(inside.unwrap_or_default());
        self.settle();
    }

    fn cell(&self) -> (f64, f64) {
        let known = self.imp().cell.get();
        if known.1 > 0.0 {
            return known;
        }
        let (w, h) = self.create_pango_layout(Some("00000000000000000000")).size();
        let scale = f64::from(pango::SCALE);
        let cell = (f64::from(w) / 20.0 / scale, (f64::from(h) / scale).ceil().max(1.0) + 2.0);
        self.imp().cell.set(cell);
        cell
    }

    /// How much of the left side the numbers take.
    fn gutter(&self) -> f64 {
        let digits = match self.kind() {
            Kind::Bytes(_) => format!("{:x}", self.pages().len()).len().max(8),
            Kind::Text(_) if settings::get().editor.numbers => self.imp().all.get().max(999).to_string().len(),
            Kind::Text(_) => 0,
        };
        if digits == 0 { GAP } else { digits as f64 * self.cell().0 + 2.0 * GAP }
    }

    fn seen(&self) -> usize {
        (f64::from(self.height()) / self.cell().1).ceil() as usize + 1
    }

    fn layout<'a>(&self, line: &'a Line) -> &'a pango::Layout {
        line.layout.get_or_init(|| match self.kind() {
            Kind::Bytes(wide) => {
                let (text, runs) = bytes::hex(&line.row.raw, wide);
                let layout = self.create_pango_layout(Some(&text));
                layout.set_attributes(Some(&coloured(&runs, 0, text.len())));
                layout
            }
            Kind::Text(_) => {
                // One row stays one row, whatever is in it.
                let layout = self.lay_out(&line.row, 0, &line.row.text.replace(['\n', '\r', '\u{2029}', '\u{2028}'], " "));
                if self.wraps() {
                    layout.set_width(self.imp().fit.get());
                    layout.set_wrap(pango::WrapMode::WordChar);
                }
                layout
            }
        })
    }

    /// The letters of a row from a byte on, with their colours.
    fn lay_out(&self, row: &Row, from: usize, text: &str) -> pango::Layout {
        let layout = self.create_pango_layout(Some(text));
        layout.set_single_paragraph_mode(true);
        if from > 0 || row.text.len() >= text.len() {
            layout.set_attributes(Some(&coloured(&row.runs, from, text.len())));
        }
        layout
    }

    /// Whether only a part of the row is ever laid out.
    fn in_part(&self, line: &Line) -> bool {
        line.even && !self.wraps() && matches!(self.kind(), Kind::Text(_))
    }

    /// What is to be drawn of a row, and how far to the right it stands.
    fn drawn(&self, line: &Line) -> (pango::Layout, f64) {
        if !self.in_part(line) {
            return (self.layout(line).clone(), 0.0);
        }
        let wide = self.cell().0;
        let len = line.row.text.len();
        let first = ((self.imp().left.get() / wide) as usize).min(len);
        let count = (f64::from(self.width()) / wide) as usize + 1;
        let mut part = line.part.borrow_mut();
        if let Some((from, layout)) = part.as_ref().filter(|p| p.0 <= first && (p.0 + p.1.text().len()) >= (first + count).min(len)) {
            return (layout.clone(), *from as f64 * wide);
        }
        let from = first.saturating_sub(100);
        let layout = self.lay_out(&line.row, from, &line.row.text[from..(first + count + 100).min(len)]);
        *part = Some((from, layout.clone()));
        (layout, from as f64 * wide)
    }

    /// How high a row stands: one that is wrapped has several lines.
    fn tall(&self, line: &Line) -> f64 {
        if self.wraps() { f64::from(self.layout(line).pixel_size().1) + 2.0 } else { self.cell().1 }
    }

    /// Where the bytes of a row's text stand: from the left and from the top of the row, and how wide.
    fn boxes(&self, line: &Line, from: usize, to: usize) -> Vec<(f64, f64, f64)> {
        if self.in_part(line) {
            let wide = self.cell().0;
            return vec![(from as f64 * wide, 0.0, (to.max(from) - from) as f64 * wide)];
        }
        let layout = self.layout(line);
        let scale = f64::from(pango::SCALE);
        let count = layout.line_count();
        let high = f64::from(layout.size().1) / scale / f64::from(count.max(1));
        let mut out = vec![];
        for i in 0..count {
            let Some(one) = layout.line_readonly(i) else { break };
            let (start, end) = (one.start_index() as usize, (one.start_index() + one.length()) as usize);
            if from < end && to > start {
                let ranges = one.x_ranges(from.max(start) as i32, to.min(end) as i32);
                out.extend(ranges.as_slice().chunks_exact(2).map(|r| (f64::from(r[0]) / scale, f64::from(i) * high, f64::from(r[1] - r[0]) / scale)));
            }
        }
        out
    }

    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    fn colour(&self, name: &str) -> gdk::RGBA {
        self.style_context().lookup_color(name).unwrap_or(self.color())
    }

    /// Where the bytes between two places of the file stand in a row: from the left, from its top, and how wide.
    fn spans(&self, line: &Line, from: u64, to: u64) -> Vec<(f64, f64, f64)> {
        let row = &line.row;
        // An empty line in the middle of a selection shows that it is in it.
        if to <= row.at && !(from <= row.at && to > row.at) || from >= row.end.max(row.at + 1) || from >= to {
            return vec![];
        }
        let (from, to) = (from.max(row.at), to.min(row.end));
        let wide = self.cell().0;
        match self.kind() {
            Kind::Bytes(count) => {
                let (a, b) = ((from - row.at) as usize, (to - row.at) as usize);
                if b <= a {
                    return vec![];
                }
                let (first, last) = (bytes::columns(a, count), bytes::columns(b - 1, count));
                vec![(first.0 as f64 * wide, 0.0, (last.0 + 2 - first.0) as f64 * wide), (first.1 as f64 * wide, 0.0, (last.1 + 1 - first.1) as f64 * wide)]
            }
            Kind::Text(_) => {
                let mut out = self.boxes(line, row.byte(self.kind(), from), row.byte(self.kind(), to));
                // The line end is a little box of its own.
                if to > row.at + row.raw.len() as u64 {
                    match out.last_mut() {
                        Some(last) => last.2 += wide,
                        None => out.push(match row.text.len().checked_sub(1).and_then(|l| self.boxes(line, l, l + 1).pop()) {
                            Some((x, y, w)) => (x + w, y, wide),
                            None => (0.0, 0.0, wide),
                        }),
                    }
                }
                out
            }
        }
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        self.check_font();
        let (wide, high) = self.cell();
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        let gutter = self.gutter();
        let lines = imp.lines.borrow();
        let (soft, ink, shade) = (self.colour("number"), self.color(), self.colour("cover"));
        let (a, b) = imp.picked.get();
        let (from, to) = (a.min(b), a.max(b));
        let matches = imp.matches.borrow();
        let picked = self.colour("picked");
        let mut covers = vec![];
        let mut widest = imp.widest.get();
        let boxed = |x: f64, y: f64, w: f64| graphene::Rect::new(x as f32, y as f32, w as f32, high as f32);
        let round = |rect: &graphene::Rect, colour: &gdk::RGBA| {
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(*rect, 3.0));
            snapshot.append_color(colour, rect);
            snapshot.pop();
        };
        let mut y = 8.0 - imp.over.get();
        if imp.top.get() > 0 || imp.over.get() > 0.0 {
            y -= 8.0;
        }
        let mut last = 0;
        let filtered = self.pages().sift().is_some_and(|s| s.on);
        for line in lines.iter().skip(imp.top.get()) {
            if y > height {
                break;
            }
            last = last.max(line.row.end);
            let x = gutter - imp.left.get();
            if let Some(colour) = match line.row.level {
                Some(Level::Error) => Some("error_color"),
                Some(Level::Warning) => Some("warning_color"),
                _ => None,
            } {
                let (colour, tall) = (self.colour(colour), self.tall(line));
                // Where only such lines are left the ground needs no colour.
                if !filtered {
                    snapshot.append_color(&colour.with_alpha(0.09), &graphene::Rect::new(0.0, y as f32, width as f32, tall as f32));
                }
                snapshot.append_color(&colour, &graphene::Rect::new(0.0, y as f32, 3.0, tall as f32));
            }
            snapshot.push_clip(&graphene::Rect::new((gutter - 4.0) as f32, 0.0, (width - gutter + 4.0) as f32, height as f32));
            for (l, t, w) in self.spans(line, from, to) {
                snapshot.append_color(&picked, &boxed(x + l, y + t, w));
            }
            // The byte of the cursor has a frame, in both halves.
            if from == to && line.holds(from) && matches!(self.kind(), Kind::Bytes(_)) {
                for (l, t, w) in self.spans(line, from, from + 1) {
                    let frame = gsk::RoundedRect::from_rect(boxed(x + l - 1.0, y + t, w + 2.0), 3.0);
                    snapshot.append_border(&frame, &[1.5; 4], &[self.colour("accent_color"); 4]);
                }
            }
            let first = matches.partition_point(|m| m.0 + u64::from(m.1) <= line.row.at);
            for (i, m) in matches.iter().enumerate().skip(first).take_while(|(_, m)| m.0 < line.row.end).take(500) {
                let ground = self.colour(if imp.now.get() == Some(i) { "found_now" } else { "found" });
                for (l, t, w) in self.spans(line, m.0, m.0 + u64::from(m.1)) {
                    round(&boxed(x + l, y + t, w), &ground);
                }
            }
            let (layout, right) = self.drawn(line);
            if !self.wraps() {
                // A row of bytes has a fixed end, and nobody writes behind it.
                let free = if matches!(self.kind(), Kind::Bytes(_)) { 10.0 } else { 40.0 };
                widest = widest.max(if self.in_part(line) { line.row.text.len() as f64 * wide } else { f64::from(layout.pixel_size().0) } + free);
            }
            snapshot.save();
            snapshot.translate(&graphene::Point::new((x + right) as f32, (y + 1.0) as f32));
            snapshot.append_layout(&layout, &ink);
            snapshot.restore();
            for secret in &line.row.secrets {
                for (l, t, w) in self.boxes(line, secret.start, secret.end) {
                    let covered = boxed(x + l, y + t, w.max(wide));
                    if !imp.show_all.get() && !imp.shown.borrow().contains(&line.row.at) {
                        snapshot.append_color(&self.colour("view_bg_color"), &covered);
                        round(&covered, &shade);
                    }
                    covers.push((line.row.at, covered));
                }
            }
            snapshot.pop();
            let number = match self.kind() {
                Kind::Bytes(_) => Some(format!("{:0w$x}", line.row.at, w = format!("{:x}", self.pages().len()).len().max(8))),
                Kind::Text(_) if gutter > GAP => line.row.number.map(|n| n.to_string()),
                Kind::Text(_) => None,
            };
            if let Some(number) = number {
                let layout = self.create_pango_layout(Some(&number));
                snapshot.save();
                snapshot.translate(&graphene::Point::new((gutter - GAP - f64::from(layout.pixel_size().0)) as f32, (y + 1.0) as f32));
                snapshot.append_layout(&layout, &soft);
                snapshot.restore();
            }
            y += self.tall(line);
        }
        imp.at_end.set(last >= self.pages().len() && y <= height + high);
        imp.covers.replace(covers);
        if widest > imp.widest.replace(widest) {
            glib::idle_add_local_once(glib::clone!(#[weak(rename_to = paper)] self, move || paper.bars()));
        }
    }

    // ---- moving

    /// Brings the place within what there is, and reads on where rows run out.
    fn settle(&self) {
        let imp = self.imp();
        self.check_font();
        let (_, high) = self.cell();
        let lines = imp.lines.borrow();
        if lines.is_empty() {
            return;
        }
        let (mut top, mut over) = (imp.top.get().min(lines.len() - 1), imp.over.get());
        while over < 0.0 && top > 0 {
            top -= 1;
            over += self.tall(&lines[top]);
        }
        over = over.max(0.0);
        while top + 1 < lines.len() {
            let tall = self.tall(&lines[top]);
            if over < tall {
                break;
            }
            over -= tall;
            top += 1;
        }
        // The last row may come up to the middle, so that the end is easy to read.
        let ended = lines.back().is_some_and(|l| l.row.end >= self.pages().len());
        let room = if ended && !imp.to_end.get() { (f64::from(self.height()) / 2.0).max(high) } else if ended { f64::from(self.height()) - 8.0 } else { high };
        let (mut most, mut below) = (lines.len() - 1, self.tall(&lines[lines.len() - 1]));
        while most > 0 && below < room {
            most -= 1;
            below += self.tall(&lines[most]);
        }
        let most_over = (below - room).max(0.0);
        if (top, over) > (most, most_over) || imp.to_end.get() && ended {
            (top, over) = (most, most_over);
        }
        imp.top.set(top);
        imp.over.set(over);
        if imp.leaps.get() > 0 {
            drop(lines);
            self.bars();
            return self.queue_draw();
        }
        let (below, above) = imp.reading.get();
        let last = lines.back().map_or(0, |l| l.row.end);
        if !below && !ended && lines.len() - top < self.seen() + MORE / 2 {
            imp.reading.set((true, above));
            self.pages().ask(Ask::Below { from: last, count: MORE });
        }
        let (below, _) = imp.reading.get();
        let first = lines.front().map_or(0, |l| l.row.at);
        // A mark at the start of the file belongs to no row.
        if !above && first > 3 && top < MORE / 2 {
            imp.reading.set((below, true));
            self.pages().ask(Ask::Above { to: first, count: MORE });
        }
        drop(lines);
        self.bars();
        self.queue_draw();
    }

    /// The row at the bottom of the page.
    fn last_seen(&self, lines: &VecDeque<Line>) -> usize {
        let mut left = f64::from(self.height()) + self.imp().over.get();
        let mut at = self.imp().top.get();
        while at + 1 < lines.len() {
            left -= self.tall(&lines[at]);
            if left <= 0.0 {
                break;
            }
            at += 1;
        }
        at
    }

    fn bars(&self) {
        let imp = self.imp();
        let lines = imp.lines.borrow();
        let len = self.pages().len().max(1) as f64;
        let Some(top) = lines.get(imp.top.get()) else { return };
        let last = lines.get(self.last_seen(&lines)).map_or(0, |l| l.row.end);
        let page = ((last - top.row.at.min(last)) as f64).max(1.0).min(len);
        imp.quiet.set(true);
        // The bar reaches its end when the last row is on the screen.
        let value = (top.row.at as f64 + (top.row.end - top.row.at) as f64 * imp.over.get() / self.tall(top)).min(len - page);
        imp.up.configure(value, 0.0, len, page / 10.0, page, page);
        let wide = (f64::from(self.width()) - self.gutter()).max(1.0);
        imp.across.configure(imp.left.get(), 0.0, imp.widest.get().max(wide), 40.0, wide, wide);
        imp.left.set(imp.across.value());
        imp.quiet.set(false);
    }

    pub fn up(&self) -> gtk::Adjustment {
        self.imp().up.clone()
    }

    /// Goes no further along with the end of the file.
    pub fn stay(&self) {
        self.scroll(-1.0);
    }

    /// Whether the end of the file is shown, or is about to be.
    pub fn follows(&self) -> bool {
        self.imp().at_end.get() || self.imp().to_end.get()
    }

    /// Where the page begins.
    pub fn top_place(&self) -> u64 {
        self.imp().lines.borrow().get(self.imp().top.get()).map_or(0, |l| l.row.at)
    }

    /// There may be more below the last row now.
    pub fn more_below(&self, before: u64) {
        let imp = self.imp();
        let (count, end) = { let lines = imp.lines.borrow(); (lines.len(), lines.back().map(|l| l.row.end)) };
        if self.follows() {
            self.jump(self.pages().len());
        } else if count < 2 {
            self.jump(0);
        } else if end.is_some_and(|e| e >= before) {
            // The last row may go on, so it is read again.
            imp.lines.borrow_mut().pop_back();
            self.settle();
        }
    }

    fn scroll(&self, rows: f64) {
        let imp = self.imp();
        imp.over.set(imp.over.get() + rows * self.cell().1);
        if rows != 0.0 {
            imp.to_end.set(false);
        }
        self.settle();
    }

    pub fn jump(&self, place: u64) {
        self.leap(Ask::At { place: place.min(self.pages().len()), count: self.seen() + MORE });
    }

    /// Asks for rows from elsewhere. Until they are here nothing is read on for the ones that are shown.
    fn leap(&self, to: Ask) {
        let imp = self.imp();
        imp.leaps.set(imp.leaps.get() + 1);
        imp.to_end.set(matches!(&to, Ask::At { place, .. } if *place >= self.pages().len() && *place > 0));
        self.pages().ask(to);
    }

    /// Shows a place, a third of the way down, unless it is on the screen already.
    fn show_place(&self, place: u64) {
        let imp = self.imp();
        let height = f64::from(self.height());
        let at = imp.lines.borrow().iter().position(|l| l.holds(place));
        let Some(i) = at else { return self.jump(place) };
        // Where it stands on the page now, in a wrapped row maybe far below the start of the row.
        let y = {
            let lines = imp.lines.borrow();
            let inside = self.spans(&lines[i], place, place + 1).first().map_or(0.0, |s| s.1);
            let above: f64 = if i >= imp.top.get() && i <= self.last_seen(&lines) { lines.range(imp.top.get()..i).map(|l| self.tall(l)).sum() } else { f64::INFINITY };
            (above - imp.over.get() + inside, inside)
        };
        if y.0 >= 0.0 && y.0 + self.cell().1 <= height {
            self.queue_draw();
        } else {
            imp.to_end.set(false);
            imp.top.set(i);
            imp.over.set(y.1 - height / 3.0);
            self.settle();
        }
        // Far to the right in a long line.
        let lines = imp.lines.borrow();
        let there = lines.iter().find(|l| l.holds(place)).and_then(|l| self.spans(l, place, place + 1).first().copied());
        if let Some((l, _, w)) = there.filter(|_| !self.wraps()) {
            let wide = f64::from(self.width()) - self.gutter();
            if l < imp.left.get() || l + w > imp.left.get() + wide {
                imp.left.set((l - wide / 3.0).max(0.0));
            }
        }
        drop(lines);
        self.bars();
    }

    fn got(&self, got: Got) {
        let imp = self.imp();
        match got {
            Got::Below(rows) => {
                let mut lines = imp.lines.borrow_mut();
                imp.reading.set((false, imp.reading.get().1));
                // An answer from before a jump.
                if imp.leaps.get() > 0 || lines.back().is_none_or(|l| rows.first().is_none_or(|r| r.at != l.row.end)) {
                    return;
                }
                lines.extend(rows.into_iter().map(Line::new));
                let extra = lines.len().saturating_sub(ROWS).min(imp.top.get().saturating_sub(MORE));
                lines.drain(..extra);
                imp.top.set(imp.top.get() - extra);
            }
            Got::Above(rows) => {
                let mut lines = imp.lines.borrow_mut();
                imp.reading.set((imp.reading.get().0, false));
                if imp.leaps.get() > 0 || lines.front().is_none_or(|l| rows.last().is_none_or(|r| r.end != l.row.at)) {
                    return;
                }
                imp.top.set(imp.top.get() + rows.len());
                rows.into_iter().rev().for_each(|r| lines.push_front(Line::new(r)));
                let keep = ROWS.max(imp.top.get() + self.seen() + MORE);
                lines.truncate(keep);
            }
            Got::Fresh(rows, place) => {
                imp.leaps.set(imp.leaps.get().saturating_sub(1));
                // Another jump is on its way: only where that one ends is shown.
                if rows.is_empty() && self.pages().sift().is_some_and(|s| s.on) {
                    imp.lines.borrow_mut().clear();
                    return self.queue_draw();
                }
                if rows.is_empty() || imp.leaps.get() > 0 && !imp.lines.borrow().is_empty() {
                    return;
                }
                imp.reading.set((false, false));
                let count = rows.len();
                imp.lines.replace(rows.into_iter().map(Line::new).collect());
                imp.top.set(0);
                imp.over.set(0.0);
                // The end of the file belongs to the bottom of the page.
                let seen = self.seen();
                if place >= self.pages().len() && count < seen {
                    let first = imp.lines.borrow().front().map_or(0, |l| l.row.at);
                    imp.reading.set((false, true));
                    self.pages().ask(Ask::Above { to: first, count: MORE });
                }
            }
            Got::Coloured => {
                let from = imp.lines.borrow().front().map(|l| l.row.at);
                if let Some(from) = from.filter(|_| imp.top.get() == 0) {
                    self.leap(Ask::At { place: from, count: self.seen() + MORE });
                }
                return;
            }
            Got::Counted(lines, _) => {
                let known = imp.all.replace(lines);
                // Rows that were read before the counting came by have no number yet.
                let missing = imp.lines.borrow().iter().find(|l| l.row.first && l.row.number.is_none()).map(|l| l.row.at);
                if let Some(at) = missing {
                    self.pages().ask(Ask::Number(at));
                }
                if known.to_string().len() == lines.to_string().len() {
                    return;
                }
            }
            Got::Number(at, number) => {
                let mut lines = imp.lines.borrow_mut();
                let Some((first, mut number)) = lines.iter().position(|l| l.row.at == at).zip(number) else { return };
                // Between the lines that a filter keeps are others.
                let filtered = self.pages().sift().is_some_and(|s| s.on);
                for l in lines.iter_mut().skip(first).take(if filtered { 1 } else { usize::MAX }).filter(|l| l.row.first) {
                    l.row.number = Some(number);
                    number += 1;
                }
            }
            Got::Found(..) | Got::Sifted(_) => return,
        }
        self.settle();
    }

    // ---- picking

    fn place_at(&self, x: f64, y: f64) -> u64 {
        let imp = self.imp();
        let wide = self.cell().0;
        let lines = imp.lines.borrow();
        let gap = if imp.top.get() > 0 || imp.over.get() > 0.0 { 0.0 } else { 8.0 };
        let (mut i, mut down) = (imp.top.get(), y - gap + imp.over.get());
        while i + 1 < lines.len() && down >= self.tall(&lines[i]) {
            down -= self.tall(&lines[i]);
            i += 1;
        }
        let Some(line) = lines.get(i) else { return 0 };
        let x = x - self.gutter() + imp.left.get();
        match self.kind() {
            Kind::Bytes(count) => {
                let column = (x / wide).max(0.0) as usize;
                let half = bytes::columns(0, count).1;
                let at = if column >= half { column - half } else { (0..count).take_while(|i| bytes::columns(*i, count).0 <= column).count().saturating_sub(1) };
                line.row.at + (at as u64).min(line.row.raw.len() as u64)
            }
            Kind::Text(_) if self.in_part(line) => line.row.place(self.kind(), ((x / wide).round().max(0.0) as usize).min(line.row.text.len())),
            Kind::Text(_) => {
                let (_, index, after) = self.layout(line).xy_to_index((x * f64::from(pango::SCALE)) as i32, (down * f64::from(pango::SCALE)) as i32);
                let mut byte = index as usize;
                for _ in 0..after {
                    byte += line.row.text.get(byte..).and_then(|t| t.chars().next()).map_or(0, char::len_utf8);
                }
                line.row.place(self.kind(), byte)
            }
        }
    }

    fn select(&self, from: u64, to: u64) {
        self.imp().picked.set((from, to));
        self.queue_draw();
        self.emit_by_name::<()>("picked", &[]);
    }

    /// The bytes from a place on, as far as they are on the page.
    fn bytes_at(&self, place: u64, most: usize) -> Vec<u8> {
        let lines = self.imp().lines.borrow();
        let Some(first) = lines.iter().position(|l| l.holds(place)) else { return vec![] };
        let skip = (place - lines[first].row.at) as usize;
        lines.range(first..).take(3).flat_map(|l| l.row.raw.iter().copied()).skip(skip).take(most).collect()
    }

    /// The cursor of a page of bytes goes so far, and takes the selection along.
    fn walk(&self, by: i64, select: bool) {
        let (from, to) = self.imp().picked.get();
        let next = to.saturating_add_signed(by).min(self.pages().len().saturating_sub(1));
        self.select(if select { from } else { next }, next);
        self.show_place(next);
    }

    fn picked(&self) -> (u64, u64) {
        let (a, b) = self.imp().picked.get();
        (a.min(b), a.max(b))
    }

    fn connect(&self) {
        let imp = self.imp();
        imp.up.connect_value_changed(glib::clone!(#[weak(rename_to = paper)] self, move |bar| if !paper.imp().quiet.get() {
            let end = bar.value() >= bar.upper() - bar.page_size() - 1.0;
            paper.jump(if end { paper.pages().len() } else { bar.value() as u64 });
        }));
        imp.across.connect_value_changed(glib::clone!(#[weak(rename_to = paper)] self, move |bar| if !paper.imp().quiet.get() {
            paper.imp().left.set(bar.value());
            paper.queue_draw();
        }));
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::KINETIC);
        wheel.connect_scroll(glib::clone!(#[weak(rename_to = paper)] self, #[upgrade_or] glib::Propagation::Proceed, move |wheel, x, y| {
            if wheel.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                super::zoom(if y < 0.0 { Zoom::In } else { Zoom::Out });
                return glib::Propagation::Stop;
            }
            // A step of the wheel is three rows; a touch pad counts in pixels.
            let row = if wheel.unit() == gdk::ScrollUnit::Surface { 1.0 / paper.cell().1 } else { 3.0 };
            paper.scroll(y * row);
            let across = &paper.imp().across;
            across.set_value(across.value() + x * row * paper.cell().1);
            glib::Propagation::Stop
        }));
        self.add_controller(wheel);

        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(#[weak(rename_to = paper)] self, move |click, count, x, y| {
            paper.grab_focus();
            let point = graphene::Point::new(x as f32, y as f32);
            let cover = paper.imp().covers.borrow().iter().find(|c| c.1.contains_point(&point)).map(|c| c.0);
            if let Some(at) = cover.filter(|_| count == 1) {
                let mut shown = paper.imp().shown.borrow_mut();
                if !shown.remove(&at) {
                    shown.insert(at);
                }
                return paper.queue_draw();
            }
            let place = paper.place_at(x, y);
            match count {
                1 if click.current_event_state().contains(gdk::ModifierType::SHIFT_MASK) => paper.select(paper.imp().picked.get().0, place),
                1 => paper.select(place, place),
                2 => paper.select_word(place),
                _ => {
                    let row = paper.imp().lines.borrow().iter().find(|l| l.holds(place)).map(|l| (l.row.at, l.row.end));
                    if let Some((a, b)) = row {
                        paper.select(a, b);
                    }
                }
            }
        }));
        self.add_controller(click);
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = paper)] self, move |drag, dx, dy| if let Some((x, y)) = drag.start_point().filter(|_| dx.abs() + dy.abs() > 3.0) {
            let (x, y) = (x + dx, y + dy);
            let high = f64::from(paper.height());
            paper.scroll(if y < 0.0 { y / 20.0 } else if y > high { (y - high) / 20.0 } else { 0.0 });
            paper.select(paper.imp().picked.get().0, paper.place_at(x, y.clamp(0.0, high)));
        }));
        self.add_controller(drag);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = paper)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            if mods.contains(gdk::ModifierType::ALT_MASK) {
                return glib::Propagation::Proceed;
            }
            let page = (f64::from(paper.height()) / paper.cell().1 - 2.0).max(1.0);
            let across = &paper.imp().across;
            if let Kind::Bytes(wide) = paper.kind() {
                let (wide, all) = (wide as i64, paper.pages().len() as i64);
                let here = paper.imp().picked.get().1 as i64 % wide;
                let by = match key {
                    gdk::Key::Left => -1,
                    gdk::Key::Right => 1,
                    gdk::Key::Up => -wide,
                    gdk::Key::Down => wide,
                    gdk::Key::Page_Up => -(page as i64) * wide,
                    gdk::Key::Page_Down => page as i64 * wide,
                    gdk::Key::Home if ctrl => -all,
                    gdk::Key::End if ctrl => all,
                    gdk::Key::Home => -here,
                    gdk::Key::End => wide - 1 - here,
                    _ => 0,
                };
                if by != 0 || matches!(key, gdk::Key::Home | gdk::Key::End) {
                    paper.walk(by, mods.contains(gdk::ModifierType::SHIFT_MASK));
                    return glib::Propagation::Stop;
                }
            }
            match key {
                gdk::Key::Up => paper.scroll(-1.0),
                gdk::Key::Down => paper.scroll(1.0),
                gdk::Key::Page_Up => paper.scroll(-page),
                gdk::Key::Page_Down | gdk::Key::space => paper.scroll(page),
                gdk::Key::Left => across.set_value(across.value() - 40.0),
                gdk::Key::Right => across.set_value(across.value() + 40.0),
                gdk::Key::Home if ctrl => paper.jump(0),
                gdk::Key::End if ctrl => paper.jump(u64::MAX),
                gdk::Key::Home => across.set_value(0.0),
                gdk::Key::End => across.set_value(across.upper()),
                gdk::Key::a if ctrl => paper.select(0, paper.pages().len()),
                gdk::Key::c | gdk::Key::Insert if ctrl => paper.activate_action("read.copy", None).unwrap_or_default(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        self.add_controller(keys);
        ui::on_context(self, glib::clone!(#[weak(rename_to = paper)] self, move |at| {
            let (on, all) = (paper.clone(), paper.clone());
            let act = |label: &'static str, name: &'static str| -> ui::MenuItem {
                let paper = on.clone();
                (label, Box::new(move || paper.activate_action(name, None).unwrap_or_default()))
            };
            let mut items = vec![act(t!("Copy"), "read.copy")];
            if matches!(paper.kind(), Kind::Bytes(_)) {
                items.extend([act(t!("Copy as text"), "read.copy-text"), act(t!("Copy as C array"), "read.copy-c"), act(t!("Copy as Base64"), "read.copy-base64"), ui::gap(), act(t!("Save the selection…"), "read.save-part"), ui::gap()]);
            }
            items.push((t!("Select all"), Box::new(move || all.select(0, all.pages().len()))));
            ui::popup(&paper, at, items);
        }));
    }

    fn select_word(&self, place: u64) {
        let span = {
            let lines = self.imp().lines.borrow();
            let Some(line) = lines.iter().find(|l| l.holds(place)) else { return };
            if matches!(self.kind(), Kind::Bytes(_)) {
                (place, place + 1)
            } else {
                let (text, at) = (&line.row.text, line.row.byte(self.kind(), place));
                let word = |c: &char| c.is_alphanumeric() || *c == '_';
                let from = at - text[..at].chars().rev().take_while(word).map(char::len_utf8).sum::<usize>();
                let to = at + text[at..].chars().take_while(word).map(char::len_utf8).sum::<usize>();
                (line.row.place(self.kind(), from), line.row.place(self.kind(), to))
            }
        };
        self.select(span.0, span.1);
    }
}

/// The reader around the page.
pub struct Paged {
    me: Weak<Paged>,
    text: Weak<Text>,
    frame: Weak<Frame>,
    grid: gtk::Grid,
    paper: Paper,
    path: PathBuf,
    place: gtk::MenuButton,
    letters: gtk::MenuButton,
    values: gtk::ToggleButton,
    /// What the bytes at the cursor mean, and the button that shows it.
    meaning: Option<(Rc<Values>, gtk::ToggleButton)>,
    actions: gio::SimpleActionGroup,
    how: RefCell<How>,
    finding: Cell<u64>,
    outline: Option<Rc<Outline>>,
    /// The bar of a log.
    log: Option<Rc<Bar>>,
    /// All of the file was looked through.
    done: Cell<bool>,
    dark: RefCell<Option<glib::SignalHandlerId>>,
}

/// The file of a page, and how it is to be read.
pub struct Sheet {
    pub file: File,
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
    pub hide: Hide,
    /// For a log: when it was written, which tells the year of its lines.
    pub log: Option<i64>,
}

impl Paged {
    pub async fn open(text: &Rc<Text>, frame: &Rc<Frame>, sheet: Sheet, wish: Wish) -> std::io::Result<Rc<Self>> {
        let Sheet { file, path, name, kind, hide, log } = sheet;
        let title = name.clone();
        let (pages, told) = gio::spawn_blocking(move || Pages::open(file, kind, name, hide, log)).await.map_err(|_| std::io::Error::other(t!("Something went wrong.")))??;
        let paper = Paper::new(pages);
        let grid = gtk::Grid::new();
        let log = log.map(|_| Bar::new());
        // Added first, so that the keys go to it and not to the bar.
        grid.attach(&paper, 0, 1, 1, 1);
        if let Some(log) = &log {
            grid.attach(&log.widget, 0, 0, 3, 1);
            grid.attach(&log.nothing, 0, 1, 1, 1);
        }
        let bar = |way, by: &gtk::Adjustment| gtk::Scrollbar::builder().orientation(way).adjustment(by).build();
        let across = bar(gtk::Orientation::Horizontal, &paper.imp().across);
        paper.imp().across.connect_changed(glib::clone!(#[weak] across, move |a| across.set_visible(a.upper() > a.page_size() + 1.0)));
        grid.attach(&bar(gtk::Orientation::Vertical, &paper.imp().up), 1, 1, 1, 1);
        grid.attach(&across, 0, 2, 1, 1);
        let values = gtk::ToggleButton::builder().icon_name("view-reveal-symbolic").tooltip_text(t!("Show the hidden values")).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).visible(hide != Hide::Nothing && matches!(kind, Kind::Text(_))).build();
        values.update_property(&[gtk::accessible::Property::Label(t!("Show the hidden values"))]);
        let meaning = matches!(kind, Kind::Bytes(_)).then(|| {
            let weak = Rc::downgrade(frame);
            let values = Values::new(move |text| if let Some(frame) = weak.upgrade() { frame.toast(&t!("Copied “{text}”", text)) });
            let toggle = gtk::ToggleButton::builder().icon_name("obsidra-byte-values-symbolic").tooltip_text(t!("What the bytes at the cursor mean")).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).build();
            toggle.update_property(&[gtk::accessible::Property::Label(t!("What the bytes at the cursor mean"))]);
            let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&values.widget).hexpand(false).hexpand_set(true).css_classes(["byte-side"]).build();
            grid.attach(&scroll, 2, 1, 1, 2);
            toggle.bind_property("active", &scroll, "visible").sync_create().build();
            toggle.set_active(settings::get().editor.byte_values);
            toggle.connect_toggled(|b| settings::update(|s| s.editor.byte_values = b.is_active()));
            (values, toggle)
        });
        let plain = matches!(kind, Kind::Text(coding) if coding.letters == obsidra_core::text::Coding::default().letters);
        let form = tree::Form::of(&title).filter(|_| plain && log.is_none());
        let paged = Rc::new_cyclic(|me: &Weak<Paged>| Paged {
            outline: form.map(|form| {
                let (me, toast) = (me.clone(), Rc::downgrade(frame));
                Outline::new(form, hide, &grid, move |at| if let Some(paged) = me.upgrade() {
                    let (from, to) = (at.start as u64, at.end as u64);
                    paged.paper.select(from, to);
                    paged.paper.show_place(from);
                }, move |said| if let Some(frame) = toast.upgrade() { frame.toast(said) })
            }),
            me: me.clone(),
            text: Rc::downgrade(text),
            frame: Rc::downgrade(frame),
            grid,
            paper,
            path,
            meaning,
            place: foot_button(if matches!(kind, Kind::Bytes(_)) { t!("Go to offset (Ctrl+G)") } else if log.is_some() { t!("Go to line or time (Ctrl+G)") } else { t!("Go to line (Ctrl+G)") }),
            letters: foot_button(t!("Encoding")),
            values,
            log,
            actions: gio::SimpleActionGroup::new(),
            how: RefCell::default(),
            finding: Cell::default(),
            done: Cell::default(),
            dark: RefCell::default(),
        });
        paged.connect();
        paged.structure();
        paged.paper.jump(if wish.follow { u64::MAX } else { 0 });
        let weak = paged.me.clone();
        glib::spawn_future_local(async move {
            while let Ok(got) = told.recv().await {
                let Some(paged) = weak.upgrade() else { return };
                paged.got(got);
            }
        });
        Ok(paged)
    }

    fn structure(&self) {
        if let Some(outline) = &self.outline {
            outline.show(Source::File(self.paper.pages().file(), self.paper.pages().len()));
        }
    }

    fn got(&self, got: Got) {
        let Some(frame) = self.frame.upgrade() else { return };
        match got {
            Got::Found(id, mut some, over) if id == self.finding.get() => {
                if let Some(sift) = self.paper.pages().sift() {
                    some.retain(|m| sift.shows(m.0));
                }
                let first = self.paper.imp().matches.borrow().is_empty() && !some.is_empty();
                self.paper.imp().matches.borrow_mut().extend(some);
                self.done.set(over);
                if first {
                    self.step(&frame, 0);
                } else {
                    self.count(&frame);
                    self.paper.queue_draw();
                }
            }
            Got::Found(..) => {}
            Got::Sifted(over) => {
                if let Some(log) = &self.log {
                    log.sifted(&self.paper, over);
                    frame.refresh();
                }
            }
            Got::Counted(..) => {
                self.paper.got(got);
                frame.refresh();
            }
            got => {
                self.paper.got(got);
                self.tell_values();
            }
        }
    }

    fn connect(&self) {
        let me = &self.me;
        for (name, form) in [("copy", None), ("copy-text", Some(Form::Text)), ("copy-c", Some(Form::C)), ("copy-base64", Some(Form::Base64))] {
            let copy = gio::SimpleAction::new(name, None);
            copy.connect_activate(glib::clone!(#[strong] me, move |_, _| if let Some(paged) = me.upgrade() { paged.copy(form) }));
            self.actions.add_action(&copy);
        }
        let part = gio::SimpleAction::new("save-part", None);
        part.connect_activate(glib::clone!(#[strong] me, move |_, _| if let Some(paged) = me.upgrade() { paged.save_part() }));
        self.actions.add_action(&part);
        self.paper.connect_local("picked", false, glib::clone!(#[strong] me, move |_| {
            let paged = me.upgrade()?;
            paged.tell_values();
            None
        }));
        let line = gio::SimpleAction::new("line", None);
        line.connect_activate(glib::clone!(#[weak(rename_to = place)] self.place, move |_, _| place.popup()));
        self.actions.add_action(&line);
        // The lines of a log stay lines, unless the user says otherwise.
        let log = self.log.is_some();
        let wraps = if log { settings::get().editor.wrap_logs } else { settings::get().editor.wrap };
        let wrap = gio::SimpleAction::new_stateful("wrap", None, &wraps.to_variant());
        self.paper.imp().wrap.set(wraps);
        wrap.connect_activate(glib::clone!(#[weak(rename_to = paper)] self.paper, move |action, _| {
            let on = !paper.imp().wrap.get();
            action.set_state(&on.to_variant());
            settings::update(|s| *(if log { &mut s.editor.wrap_logs } else { &mut s.editor.wrap }) = on);
            paper.set_wrap(on);
        }));
        self.actions.add_action(&wrap);
        let bytes = matches!(self.paper.kind(), Kind::Bytes(_));
        number_action(&self.actions, "read-as", glib::clone!(#[strong(rename_to = text)] self.text, move |i| if let Some(text) = text.upgrade() {
            text.again(Wish { coding: Some(coding_at(i)), ..Default::default() });
        }));
        self.place.set_label(if bytes { t!("Go to offset") } else if log { t!("Go to") } else { t!("Go to line") });
        if bytes {
            asker(&self.place, t!("Such as 0x1f40, 8000 or +16"), false, glib::clone!(#[weak(rename_to = paper)] self.paper, #[upgrade_or] false, move |text| {
                let to = bytes::offset(text, paper.imp().picked.get().1, paper.pages().len());
                if let Some(to) = to {
                    paper.select(to, to);
                    paper.show_place(to);
                    paper.grab_focus();
                }
                to.is_some()
            }));
        } else if log {
            asker(&self.place, t!("Line, or a time such as 14:30"), false, glib::clone!(#[weak(rename_to = paper)] self.paper, #[upgrade_or] false, move |text| {
                let ask = match (text.parse::<u64>(), obsidra_core::text::log::time(text.as_bytes())) {
                    (Ok(number), _) => Ask::Line { number: number.max(1), count: paper.seen() + MORE },
                    (_, Some((time, _))) => Ask::Time { time, near: paper.top_place(), count: paper.seen() + MORE },
                    _ => return false,
                };
                paper.leap(ask);
                paper.grab_focus();
                true
            }));
        } else {
            line_asker(&self.place, glib::clone!(#[weak(rename_to = paper)] self.paper, move |number| {
                paper.leap(Ask::Line { number, count: paper.seen() + MORE });
                paper.grab_focus();
            }));
        }
        self.letters.set_menu_model(Some(&coding_menu("read.read-as")));
        self.letters.set_label(match self.paper.kind() {
            Kind::Text(coding) => coding.name(),
            Kind::Bytes(_) => t!("Bytes"),
        });
        if let Some(outline) = &self.outline {
            // A click into the text, not a selection that the tree has made.
            let click = gtk::GestureClick::new();
            click.connect_released(glib::clone!(#[weak] outline, #[weak(rename_to = paper)] self.paper, move |_, _, _, _| outline.at(paper.imp().picked.get().1 as usize)));
            self.paper.add_controller(click);
            self.values.connect_toggled(glib::clone!(#[weak] outline, move |b| outline.show_all(b.is_active())));
        }
        self.values.connect_toggled(glib::clone!(#[weak(rename_to = paper)] self.paper, move |b| {
            paper.imp().show_all.set(b.is_active());
            paper.imp().shown.borrow_mut().clear();
            paper.queue_draw();
        }));
        if let Some(log) = &self.log {
            log.connect(&self.paper);
        }
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = place)] self.place, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            if key == gdk::Key::g && mods.contains(gdk::ModifierType::CONTROL_MASK) && !mods.contains(gdk::ModifierType::SHIFT_MASK) && place.is_visible() {
                place.popup();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }));
        self.paper.add_controller(keys);
        let dark = adw::StyleManager::default().connect_dark_notify(glib::clone!(#[strong] me, move |_| if let Some(paged) = me.upgrade() {
            paged.paper.forget_layouts();
            paged.paper.queue_draw();
        }));
        self.dark.replace(Some(dark));
    }

    /// Puts what is selected on the clipboard, as text or in one of the forms of bytes.
    fn copy(&self, form: Option<Form>) {
        let (paper, frame) = (self.paper.clone(), self.frame.clone());
        let (from, mut to) = paper.picked();
        if from == to {
            // The byte of the cursor.
            if form.is_none() && matches!(paper.kind(), Kind::Text(_)) || to >= paper.pages().len() {
                return;
            }
            to += 1;
        }
        if to - from > COPY {
            if let Some(frame) = frame.upgrade() {
                frame.toast(&t!("Up to {size} can be copied at once", size = format::size(COPY)));
            }
            return;
        }
        let (file, kind) = (paper.pages().file(), paper.kind());
        // Of a filtered log only what is seen.
        let shown = paper.pages().sift().filter(|s| s.on).map(|s| s.lines(s.before(from + 1).saturating_sub(1)..s.before(to), to));
        glib::spawn_future_local(async move {
            let text = gio::spawn_blocking(move || {
                let part = |(a, b): (u64, u64)| read(&file, a, b.saturating_sub(a) as usize);
                let bytes = shown.map_or_else(|| part((from, to)), |lines| lines.iter().flat_map(|l| part((l.0.max(from), l.1.min(to)))).collect());
                match (kind, form) {
                    (Kind::Text(coding), None) => decode(&bytes, coding).0.replace('\0', "\u{2400}"),
                    (_, form) => bytes::written(&bytes, form.unwrap_or(Form::Hex)),
                }
            }).await;
            if let Ok(text) = text {
                paper.clipboard().set_text(&text);
            }
        });
    }

    /// The selected bytes as a file of their own.
    fn save_part(&self) {
        let (Some(frame), (from, to), file) = (self.frame.upgrade(), self.paper.picked(), self.paper.pages().file()) else { return };
        if from == to {
            return frame.toast(t!("Select the bytes to save first"));
        }
        glib::spawn_future_local(async move {
            let name = format!("{}.{from:x}-{to:x}.bin", frame.path().file_name().unwrap_or_default().to_string_lossy());
            let ask = Question { what: What::Save, title: t!("Save as").into(), name: Some(name.into()), app: "obsidra:view".into(), ..Default::default() };
            let Some(path) = chooser::ask(&frame.window, ask).await.and_then(|a| a.path()) else { return };
            let shown = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match gio::spawn_blocking(move || super::pages::save_part(&file, from, to, &path)).await {
                Ok(Ok(())) => frame.toast(&t!("Saved as “{name}”", name = shown)),
                Ok(Err(e)) => frame.toast(&t!("The copy was not saved. {why}", why = obsidra_core::ops::explain(&e))),
                Err(_) => frame.toast(t!("Something went wrong.")),
            }
        });
    }

    fn tell_values(&self) {
        if let Some((values, _)) = &self.meaning {
            let (from, to) = self.paper.picked();
            values.show(from, self.paper.bytes_at(from, 8), to - from);
        }
    }

    fn step(&self, frame: &Frame, step: i32) {
        let imp = self.paper.imp();
        let next = {
            let matches = imp.matches.borrow();
            let all = matches.len();
            if all == 0 {
                None
            } else {
                let now = match imp.now.get().filter(|_| step != 0) {
                    Some(now) => (now as i64 + i64::from(step)).rem_euclid(all as i64) as usize,
                    None => {
                        let top = imp.lines.borrow().get(imp.top.get()).map_or(0, |l| l.row.at);
                        matches.partition_point(|m| m.0 < top) % all
                    }
                };
                Some((now, matches[now]))
            }
        };
        imp.now.set(next.map(|n| n.0));
        if let Some((_, (at, len))) = next {
            if self.meaning.is_some() {
                self.paper.select(at, at + u64::from(len));
            }
            self.paper.show_place(at);
            if let Some(outline) = &self.outline {
                outline.at(at as usize);
            }
        }
        self.count(frame);
    }

    fn count(&self, frame: &Frame) {
        let all = self.paper.imp().matches.borrow().len();
        // "Nothing found" only once all of it was looked through.
        if all > 0 || self.done.get() {
            frame.found(self.paper.imp().now.get().map_or(0, |n| n + 1), all);
        }
    }
}

impl Reader for Paged {
    fn widget(&self) -> gtk::Widget {
        if let Some(outline) = &self.outline {
            return outline.widget.clone().upcast();
        }
        self.grid.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: true, zoom: true, ..Default::default() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        std::iter::once(self.values.clone().upcast()).chain(self.meaning.iter().map(|m| m.1.clone().upcast())).chain(self.outline.iter().map(|o| o.toggle.clone().upcast())).collect()
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        self.outline.iter().map(|o| o.flaw.clone().upcast()).chain([self.place.clone().upcast(), self.letters.clone().upcast()]).collect()
    }

    fn way(&self) -> Way {
        match self.paper.kind() {
            Kind::Bytes(_) => Way::Bytes,
            _ if self.log.is_some() => Way::Usual,
            _ => Way::Text,
        }
    }

    fn facts(&self) -> String {
        let size = format::size(self.paper.pages().len());
        match self.paper.kind() {
            Kind::Bytes(_) => size,
            Kind::Text(_) => {
                let lines = self.paper.imp().all.get().max(1);
                let shown = self.paper.pages().sift().filter(|s| s.on).map(|s| s.len());
                format!("{size} · {}", match shown {
                    Some(shown) => t!("{shown} of {all} lines shown", shown = lang::number(shown as u64), all = lang::number(lines)),
                    None => tn!("{n} line", "{n} lines", n = lines),
                })
            }
        }
    }

    fn zoom(&self, _: Zoom) {
        self.paper.imp().widest.set(0.0);
        self.paper.queue_resize();
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        let menu = gio::Menu::new();
        if matches!(self.paper.kind(), Kind::Bytes(_)) {
            menu.append(Some(t!("Go to offset…")), Some("read.line"));
            menu.append(Some(t!("Copy as text")), Some("read.copy-text"));
            menu.append(Some(t!("Copy as C array")), Some("read.copy-c"));
            menu.append(Some(t!("Copy as Base64")), Some("read.copy-base64"));
            menu.append(Some(t!("Save the selection…")), Some("read.save-part"));
        } else {
            menu.append(Some(t!("Wrap long lines")), Some("read.wrap"));
            menu.append(Some(if self.log.is_some() { t!("Go to line or time…") } else { t!("Go to line…") }), Some("read.line"));
        }
        Some((menu, self.actions.clone()))
    }

    fn find_as(&self, how: &How, step: i32) {
        let Some(frame) = self.frame.upgrade() else { return };
        if step != 0 && *self.how.borrow() == *how {
            return self.step(&frame, step);
        }
        self.how.replace(how.clone());
        let imp = self.paper.imp();
        imp.matches.borrow_mut().clear();
        imp.now.set(None);
        self.done.set(false);
        self.finding.set(self.finding.get() + 1);
        if let Err(why) = self.paper.pages().find(self.finding.get(), how) {
            frame.found_wrong(&why);
        }
        self.paper.queue_draw();
    }

    fn changed(&self) {
        let Some(paged) = self.me.upgrade() else { return };
        glib::spawn_future_local(async move {
            let (path, file) = (paged.path.clone(), paged.paper.pages().file());
            // The same file with another size, or another file under the same name.
            let now = gio::spawn_blocking(move || {
                let (new, old) = (std::fs::metadata(path).ok()?, file.metadata().ok()?);
                Some((new.ino() == old.ino() && new.dev() == old.dev(), new.len()))
            }).await.ok().flatten();
            let before = paged.paper.pages().len();
            match now {
                Some((true, size)) if size > before => {
                    paged.paper.pages().grown(size);
                    paged.paper.more_below(before);
                    paged.structure();
                }
                Some((true, size)) if size == before => paged.paper.jump(paged.paper.top_place()),
                Some(_) => if let Some(text) = paged.text.upgrade() {
                    // A log that is put away and begun anew is followed further.
                    text.again(Wish { follow: paged.log.is_some() && paged.paper.follows(), ..Default::default() });
                },
                None => {}
            }
        });
    }

    fn leave(&self) {
        if let Some(id) = self.dark.take() {
            adw::StyleManager::default().disconnect(id);
        }
    }
}
