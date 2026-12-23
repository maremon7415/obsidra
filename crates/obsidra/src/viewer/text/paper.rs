//! A page that holds only the lines on the screen and some around them, for files of any size, and for bytes.
// shortcut: lines are not wrapped here, only the editor does that; wrap them when large logs are read a lot.

use obsidra_core::{t, tn};
use super::pages::{Ask, Got, Kind, Pages, Row, read};
use super::{Text, Wish, coding_at, coding_menu, foot_button, line_asker, number_action};
use crate::settings;
use crate::ui;
use crate::viewer::{Can, Frame, How, Reader, Zoom, syntax};
use adw::prelude::*;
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

pub struct Line {
    row: Row,
    layout: OnceCell<pango::Layout>,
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

    impl ObjectImpl for Paper {}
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

glib::wrapper! {
    pub struct Paper(ObjectSubclass<imp::Paper>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Sixteen bytes as people read them.
fn hex(row: &Row, wide: usize) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(wide * 4 + 4);
    for i in 0..wide {
        if i > 0 && i % 8 == 0 {
            out.push(' ');
        }
        match row.raw.get(i) {
            Some(b) => _ = write!(out, "{b:02x} "),
            None => out.push_str("   "),
        }
    }
    out.push(' ');
    out.extend(row.raw.iter().map(|b| if (0x20..0x7f).contains(b) { *b as char } else { '·' }));
    out
}

/// The column of a byte in the first half and in the second.
fn hex_columns(i: usize, wide: usize) -> (usize, usize) {
    (i * 3 + i / 8, wide * 3 + (wide - 1) / 8 + 1 + i)
}

impl Paper {
    fn new(pages: Pages) -> Self {
        let paper: Self = glib::Object::builder().property("css-classes", ["paper", "monospace"].to_value()).property("focusable", true).property("hexpand", true).property("vexpand", true).property("overflow", gtk::Overflow::Hidden).build();
        paper.update_property(&[gtk::accessible::Property::Label(t!("Contents of the file"))]);
        let _ = paper.imp().pages.set(pages);
        paper.connect();
        paper
    }

    fn pages(&self) -> &Pages {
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
            imp.lines.borrow_mut().iter_mut().for_each(|l| _ = l.layout.take());
        }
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
        line.layout.get_or_init(|| {
            let layout = self.create_pango_layout(None);
            match self.kind() {
                Kind::Bytes(wide) => layout.set_text(&hex(&line.row, wide)),
                Kind::Text(_) => {
                    // One row stays one row, whatever is in it.
                    layout.set_text(&line.row.text.replace(['\n', '\r', '\u{2029}', '\u{2028}'], " "));
                    layout.set_single_paragraph_mode(true);
                    if line.row.text.len() == layout.text().len() {
                        let dark = adw::StyleManager::default().is_dark();
                        let attrs = pango::AttrList::new();
                        for (from, to, kind) in &line.row.runs {
                            let (r, g, b) = syntax::colour(*kind, dark);
                            let mut a = pango::AttrColor::new_foreground(u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257);
                            a.set_start_index(*from);
                            a.set_end_index(*to);
                            attrs.insert(a);
                        }
                        layout.set_attributes(Some(&attrs));
                    }
                }
            }
            layout
        })
    }

    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    fn colour(&self, name: &str) -> gdk::RGBA {
        self.style_context().lookup_color(name).unwrap_or(self.color())
    }

    /// Where the bytes between two places of the file stand in a row.
    fn spans(&self, line: &Line, from: u64, to: u64) -> Vec<(f64, f64)> {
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
                let (first, last) = (hex_columns(a, count), hex_columns(b - 1, count));
                vec![(first.0 as f64 * wide, (last.0 + 2) as f64 * wide), (first.1 as f64 * wide, (last.1 + 1) as f64 * wide)]
            }
            Kind::Text(_) => {
                let layout = self.layout(line);
                let x = |place: u64| f64::from(layout.index_to_pos(row.byte(self.kind(), place) as i32).x()) / f64::from(pango::SCALE);
                let (a, mut b) = (x(from), x(to));
                if to > row.at + row.raw.len() as u64 {
                    b += wide;
                }
                vec![(a.min(b), a.max(b))]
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
        for line in lines.iter().skip(imp.top.get()) {
            if y > height {
                break;
            }
            last = last.max(line.row.end);
            let x = gutter - imp.left.get();
            snapshot.push_clip(&graphene::Rect::new((gutter - 4.0) as f32, 0.0, (width - gutter + 4.0) as f32, height as f32));
            for (l, r) in self.spans(line, from, to) {
                snapshot.append_color(&self.colour("picked"), &boxed(x + l, y, r - l));
            }
            let first = matches.partition_point(|m| m.0 + u64::from(m.1) <= line.row.at);
            for (i, m) in matches.iter().enumerate().skip(first).take_while(|(_, m)| m.0 < line.row.end).take(500) {
                let ground = self.colour(if imp.now.get() == Some(i) { "found_now" } else { "found" });
                for (l, r) in self.spans(line, m.0, m.0 + u64::from(m.1)) {
                    round(&boxed(x + l, y, r - l), &ground);
                }
            }
            let layout = self.layout(line);
            widest = widest.max(f64::from(layout.pixel_size().0) + 40.0);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x as f32, (y + 1.0) as f32));
            snapshot.append_layout(layout, &ink);
            snapshot.restore();
            for secret in &line.row.secrets {
                let at = |byte: usize| f64::from(layout.index_to_pos(byte as i32).x()) / f64::from(pango::SCALE);
                let covered = boxed(x + at(secret.start), y, (at(secret.end) - at(secret.start)).max(wide));
                if !imp.show_all.get() && !imp.shown.borrow().contains(&line.row.at) {
                    snapshot.append_color(&self.colour("view_bg_color"), &covered);
                    round(&covered, &shade);
                }
                covers.push((line.row.at, covered));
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
            y += high;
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
        let (_, high) = self.cell();
        let lines = imp.lines.borrow();
        if lines.is_empty() {
            return;
        }
        let (mut top, mut over) = (imp.top.get() as i64, imp.over.get());
        let rows = (over / high).floor();
        top += rows as i64;
        over -= rows * high;
        if top < 0 {
            (top, over) = (0, 0.0);
        }
        // The last row may come up to the middle, so that the end is easy to read.
        let room = (f64::from(self.height()) / high / 2.0).floor() as i64;
        let ended = lines.back().is_some_and(|l| l.row.end >= self.pages().len());
        let most = (lines.len() as i64 - if ended { room.max(1) } else { 1 }).max(0);
        if top >= most {
            (top, over) = (most, 0.0);
        }
        imp.top.set(top as usize);
        imp.over.set(over);
        let (below, above) = imp.reading.get();
        let last = lines.back().map_or(0, |l| l.row.end);
        if !below && !ended && lines.len() - (top as usize) < self.seen() + MORE / 2 {
            imp.reading.set((true, above));
            self.pages().ask(Ask::Below { from: last, count: MORE });
        }
        let (below, _) = imp.reading.get();
        let first = lines.front().map_or(0, |l| l.row.at);
        // A mark at the start of the file belongs to no row.
        if !above && first > 3 && top < MORE as i64 / 2 {
            imp.reading.set((below, true));
            self.pages().ask(Ask::Above { to: first, count: MORE });
        }
        drop(lines);
        self.bars();
        self.queue_draw();
    }

    fn bars(&self) {
        let imp = self.imp();
        let lines = imp.lines.borrow();
        let len = self.pages().len().max(1) as f64;
        let Some(top) = lines.get(imp.top.get()) else { return };
        let rows = (f64::from(self.height()) / self.cell().1) as usize;
        let last = lines.get(imp.top.get() + rows).or(lines.back()).map_or(0, |l| l.row.end);
        let page = ((last - top.row.at.min(last)) as f64).max(1.0).min(len);
        imp.quiet.set(true);
        // The bar reaches its end when the last row is on the screen.
        let value = (top.row.at as f64 + (top.row.end - top.row.at) as f64 * imp.over.get() / self.cell().1).min(len - page);
        imp.up.configure(value, 0.0, len, page / 10.0, page, page);
        let wide = (f64::from(self.width()) - self.gutter()).max(1.0);
        imp.across.configure(imp.left.get(), 0.0, imp.widest.get().max(wide), 40.0, wide, wide);
        imp.left.set(imp.across.value());
        imp.quiet.set(false);
    }

    fn scroll(&self, rows: f64) {
        let imp = self.imp();
        imp.over.set(imp.over.get() + rows * self.cell().1);
        self.settle();
    }

    fn jump(&self, place: u64) {
        self.pages().ask(Ask::At { place: place.min(self.pages().len()), count: self.seen() + MORE });
    }

    /// Shows a place, a third of the way down, unless it is on the screen already.
    fn show_place(&self, place: u64) {
        let imp = self.imp();
        let seen = (f64::from(self.height()) / self.cell().1) as usize;
        let at = imp.lines.borrow().iter().position(|l| l.row.at <= place && place < l.row.end.max(l.row.at + 1));
        match at {
            Some(i) if i >= imp.top.get() && i + 1 < imp.top.get() + seen => self.queue_draw(),
            Some(i) => {
                imp.top.set(i.saturating_sub(seen / 3));
                imp.over.set(0.0);
                self.settle();
            }
            None => self.jump(place),
        }
        // Far to the right in a long line.
        let lines = imp.lines.borrow();
        if let Some((l, r)) = at.and_then(|i| self.spans(&lines[i], place, place + 1).first().copied()) {
            let wide = f64::from(self.width()) - self.gutter();
            if l < imp.left.get() || r > imp.left.get() + wide {
                imp.left.set((l - wide / 3.0).max(0.0));
            }
        }
        drop(lines);
        self.bars();
    }

    fn got(&self, got: Got) {
        let imp = self.imp();
        let line = |row| Line { row, layout: OnceCell::new() };
        match got {
            Got::Below(rows) => {
                let mut lines = imp.lines.borrow_mut();
                imp.reading.set((false, imp.reading.get().1));
                // An answer from before a jump.
                if lines.back().is_none_or(|l| rows.first().is_none_or(|r| r.at != l.row.end)) {
                    return;
                }
                lines.extend(rows.into_iter().map(line));
                let extra = lines.len().saturating_sub(ROWS).min(imp.top.get().saturating_sub(MORE));
                lines.drain(..extra);
                imp.top.set(imp.top.get() - extra);
            }
            Got::Above(rows) => {
                let mut lines = imp.lines.borrow_mut();
                imp.reading.set((imp.reading.get().0, false));
                if lines.front().is_none_or(|l| rows.last().is_none_or(|r| r.end != l.row.at)) {
                    return;
                }
                imp.top.set(imp.top.get() + rows.len());
                rows.into_iter().rev().for_each(|r| lines.push_front(line(r)));
                let keep = ROWS.max(imp.top.get() + self.seen() + MORE);
                lines.truncate(keep);
            }
            Got::Fresh(rows, place) => {
                if rows.is_empty() {
                    return;
                }
                imp.reading.set((false, false));
                let count = rows.len();
                imp.lines.replace(rows.into_iter().map(line).collect());
                imp.top.set(0);
                imp.over.set(0.0);
                // The end of the file belongs to the bottom of the page.
                let seen = (f64::from(self.height()) / self.cell().1) as usize;
                if place >= self.pages().len() && count < seen {
                    let first = imp.lines.borrow().front().map_or(0, |l| l.row.at);
                    imp.reading.set((false, true));
                    self.pages().ask(Ask::Above { to: first, count: MORE });
                }
            }
            Got::Coloured => {
                let from = imp.lines.borrow().front().map(|l| l.row.at);
                if let Some(from) = from.filter(|_| imp.top.get() == 0) {
                    self.pages().ask(Ask::At { place: from, count: self.seen() + MORE });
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
                for l in lines.iter_mut().skip(first).filter(|l| l.row.first) {
                    l.row.number = Some(number);
                    number += 1;
                }
            }
            Got::Found(..) => return,
        }
        self.settle();
    }

    // ---- picking

    fn place_at(&self, x: f64, y: f64) -> u64 {
        let imp = self.imp();
        let (wide, high) = self.cell();
        let lines = imp.lines.borrow();
        let gap = if imp.top.get() > 0 || imp.over.get() > 0.0 { 0.0 } else { 8.0 };
        let i = imp.top.get() as f64 + ((y - gap + imp.over.get()) / high).floor();
        let Some(line) = lines.get((i.max(0.0) as usize).min(lines.len().saturating_sub(1))) else { return 0 };
        let x = x - self.gutter() + imp.left.get();
        match self.kind() {
            Kind::Bytes(count) => {
                let column = (x / wide).max(0.0) as usize;
                let half = hex_columns(0, count).1;
                let at = if column >= half { column - half } else { (0..count).take_while(|i| hex_columns(*i, count).0 <= column).count().saturating_sub(1) };
                line.row.at + (at as u64).min(line.row.raw.len() as u64)
            }
            Kind::Text(_) => {
                let (_, index, after) = self.layout(line).xy_to_index((x * f64::from(pango::SCALE)) as i32, 0);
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
                    let row = paper.imp().lines.borrow().iter().find(|l| l.row.at <= place && place < l.row.end.max(l.row.at + 1)).map(|l| (l.row.at, l.row.end));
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
            let (copy, all) = (paper.clone(), paper.clone());
            ui::popup(&paper, at, vec![
                (t!("Copy"), Box::new(move || copy.activate_action("read.copy", None).unwrap_or_default())),
                (t!("Select all"), Box::new(move || all.select(0, all.pages().len()))),
            ]);
        }));
    }

    fn select_word(&self, place: u64) {
        let span = {
            let lines = self.imp().lines.borrow();
            let Some(line) = lines.iter().find(|l| l.row.at <= place && place < l.row.end.max(l.row.at + 1)) else { return };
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
    actions: gio::SimpleActionGroup,
    how: RefCell<How>,
    finding: Cell<u64>,
    /// All of the file was looked through.
    done: Cell<bool>,
    dark: RefCell<Option<glib::SignalHandlerId>>,
}

impl Paged {
    pub async fn open(text: &Rc<Text>, frame: &Rc<Frame>, path: PathBuf, name: String, kind: Kind, hide: Hide) -> std::io::Result<Rc<Self>> {
        let from = path.clone();
        let (pages, told) = gio::spawn_blocking(move || Pages::open(&from, kind, name, hide)).await.map_err(|_| std::io::Error::other(t!("Something went wrong.")))??;
        let paper = Paper::new(pages);
        let grid = gtk::Grid::new();
        grid.attach(&paper, 0, 0, 1, 1);
        let bar = |way, by: &gtk::Adjustment| gtk::Scrollbar::builder().orientation(way).adjustment(by).build();
        let across = bar(gtk::Orientation::Horizontal, &paper.imp().across);
        paper.imp().across.connect_changed(glib::clone!(#[weak] across, move |a| across.set_visible(a.upper() > a.page_size() + 1.0)));
        grid.attach(&bar(gtk::Orientation::Vertical, &paper.imp().up), 1, 0, 1, 1);
        grid.attach(&across, 0, 1, 1, 1);
        let values = gtk::ToggleButton::builder().icon_name("view-reveal-symbolic").tooltip_text(t!("Show the hidden values")).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).visible(hide != Hide::Nothing && matches!(kind, Kind::Text(_))).build();
        values.update_property(&[gtk::accessible::Property::Label(t!("Show the hidden values"))]);
        let paged = Rc::new_cyclic(|me| Paged {
            me: me.clone(),
            text: Rc::downgrade(text),
            frame: Rc::downgrade(frame),
            grid,
            paper,
            path,
            place: foot_button(t!("Go to line (Ctrl+G)")),
            letters: foot_button(t!("Encoding")),
            values,
            actions: gio::SimpleActionGroup::new(),
            how: RefCell::default(),
            finding: Cell::default(),
            done: Cell::default(),
            dark: RefCell::default(),
        });
        paged.connect();
        paged.paper.jump(0);
        let weak = paged.me.clone();
        glib::spawn_future_local(async move {
            while let Ok(got) = told.recv().await {
                let Some(paged) = weak.upgrade() else { return };
                paged.got(got);
            }
        });
        Ok(paged)
    }

    fn got(&self, got: Got) {
        let Some(frame) = self.frame.upgrade() else { return };
        match got {
            Got::Found(id, some, over) if id == self.finding.get() => {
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
            Got::Counted(..) => {
                self.paper.got(got);
                frame.refresh();
            }
            got => self.paper.got(got),
        }
    }

    fn connect(&self) {
        let me = &self.me;
        let copy = gio::SimpleAction::new("copy", None);
        copy.connect_activate(glib::clone!(#[weak(rename_to = paper)] self.paper, #[strong(rename_to = frame)] self.frame, move |_, _| {
            let (from, to) = paper.picked();
            if from == to {
                return;
            }
            if to - from > COPY {
                if let Some(frame) = frame.upgrade() {
                    frame.toast(&t!("Up to {size} can be copied at once", size = format::size(COPY)));
                }
                return;
            }
            let (file, kind) = (paper.pages().file(), paper.kind());
            glib::spawn_future_local(async move {
                let text = gio::spawn_blocking(move || {
                    let bytes = read(&file, from, (to - from) as usize);
                    match kind {
                        Kind::Text(coding) => decode(&bytes, coding).0.replace('\0', "\u{2400}"),
                        Kind::Bytes(_) => bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
                    }
                }).await;
                if let Ok(text) = text {
                    paper.clipboard().set_text(&text);
                }
            });
        }));
        self.actions.add_action(&copy);
        let line = gio::SimpleAction::new("line", None);
        line.connect_activate(glib::clone!(#[weak(rename_to = place)] self.place, move |_, _| place.popup()));
        self.actions.add_action(&line);
        let bytes = matches!(self.paper.kind(), Kind::Bytes(_));
        for (name, wish) in [("bytes", Wish { bytes: true, ..Default::default() }), ("text", Wish { coding: Some(Default::default()), ..Default::default() })] {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[strong(rename_to = text)] self.text, move |_, _| if let Some(text) = text.upgrade() {
                text.again(wish);
            }));
            self.actions.add_action(&action);
        }
        number_action(&self.actions, "read-as", glib::clone!(#[strong(rename_to = text)] self.text, move |i| if let Some(text) = text.upgrade() {
            text.again(Wish { coding: Some(coding_at(i)), ..Default::default() });
        }));
        self.place.set_label(t!("Go to line"));
        self.place.set_visible(!bytes);
        line_asker(&self.place, glib::clone!(#[weak(rename_to = paper)] self.paper, move |number| {
            paper.pages().ask(Ask::Line { number, count: paper.seen() + MORE });
            paper.grab_focus();
        }));
        self.letters.set_menu_model(Some(&coding_menu("read.read-as")));
        self.letters.set_label(match self.paper.kind() {
            Kind::Text(coding) => coding.name(),
            Kind::Bytes(_) => t!("Bytes"),
        });
        self.values.connect_toggled(glib::clone!(#[weak(rename_to = paper)] self.paper, move |b| {
            paper.imp().show_all.set(b.is_active());
            paper.imp().shown.borrow_mut().clear();
            paper.queue_draw();
        }));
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
            paged.paper.imp().lines.borrow_mut().iter_mut().for_each(|l| _ = l.layout.take());
            paged.paper.queue_draw();
        }));
        self.dark.replace(Some(dark));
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
        if let Some((_, (at, _))) = next {
            self.paper.show_place(at);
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
        self.grid.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: true, zoom: true, ..Default::default() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.values.clone().upcast()]
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        vec![self.place.clone().upcast(), self.letters.clone().upcast()]
    }

    fn facts(&self) -> String {
        let size = format::size(self.paper.pages().len());
        match self.paper.kind() {
            Kind::Bytes(_) => size,
            Kind::Text(_) => format!("{size} · {}", tn!("{n} line", "{n} lines", n = self.paper.imp().all.get().max(1))),
        }
    }

    fn zoom(&self, _: Zoom) {
        self.paper.imp().widest.set(0.0);
        self.paper.queue_resize();
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        let menu = gio::Menu::new();
        if matches!(self.paper.kind(), Kind::Bytes(_)) {
            menu.append(Some(t!("Show as text")), Some("read.text"));
        } else {
            menu.append(Some(t!("Go to line…")), Some("read.line"));
            menu.append(Some(t!("Show the bytes")), Some("read.bytes"));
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
                    let end = paged.paper.imp().at_end.get();
                    paged.paper.pages().grown(size);
                    // The last row may go on, so it is read again.
                    let imp = paged.paper.imp();
                    let last = imp.lines.borrow().back().map(|l| (l.row.at, l.row.end));
                    if end {
                        paged.paper.jump(size);
                    } else if imp.lines.borrow().len() < 2 {
                        paged.paper.jump(0);
                    } else if last.is_some_and(|l| l.1 >= before) {
                        imp.lines.borrow_mut().pop_back();
                        paged.paper.settle();
                    }
                }
                Some((true, size)) if size == before => paged.paper.jump(paged.paper.imp().lines.borrow().get(paged.paper.imp().top.get()).map_or(0, |l| l.row.at)),
                Some(_) => if let Some(text) = paged.text.upgrade() {
                    text.again(Wish::default());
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
