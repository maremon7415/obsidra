//! The line a film is wound along: chapters and the chosen part are marked on it, and what is under the pointer is shown above it.

use super::engine::Chapter;
use super::clock;
use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use obsidra_core::{Cancel, film, t};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

/// So many places along the line have a picture of their own, and so many are kept.
const PLACES: i64 = 160;
const KEPT: usize = 80;
/// The longer side of such a picture.
const SIDE: i32 = 208;

pub struct Line {
    pub widget: gtk::Overlay,
    pub scale: gtk::Scale,
    /// Lies over the player.
    pub hint: gtk::Box,
    marks: gtk::DrawingArea,
    picture: gtk::Picture,
    time: gtk::Label,
    title: gtk::Label,
    long: Cell<i64>,
    chapters: RefCell<Vec<Chapter>>,
    part: Cell<(Option<i64>, Option<i64>)>,
    /// The film the pictures come from, and their size.
    film: RefCell<Option<(PathBuf, (i32, i32))>>,
    seen: RefCell<HashMap<i64, gdk::Texture>>,
    /// The place under the pointer.
    over: Cell<Option<i64>>,
    busy: Cell<bool>,
    stop: RefCell<Cancel>,
}

impl Line {
    pub fn new() -> Rc<Self> {
        let scale = gtk::Scale::builder().orientation(gtk::Orientation::Horizontal).draw_value(false).focusable(false).css_classes(["player-line"]).build();
        scale.update_property(&[gtk::accessible::Property::Label(t!("Position"))]);
        scale.set_range(0.0, 1.0);
        let line = Rc::new(Line {
            widget: gtk::Overlay::builder().child(&scale).build(),
            scale,
            hint: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).css_classes(["osd", "player-hint"]).halign(gtk::Align::Start).valign(gtk::Align::End).visible(false).can_target(false).build(),
            marks: gtk::DrawingArea::builder().can_target(false).css_classes(["player-marks"]).build(),
            picture: gtk::Picture::builder().overflow(gtk::Overflow::Hidden).css_classes(["glimpse"]).visible(false).build(),
            time: gtk::Label::builder().css_classes(["player-time"]).build(),
            title: gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(26).css_classes(["glimpse-title"]).visible(false).build(),
            long: Cell::default(),
            chapters: RefCell::default(),
            part: Cell::default(),
            film: RefCell::default(),
            seen: RefCell::default(),
            over: Cell::default(),
            busy: Cell::default(),
            stop: RefCell::default(),
        });
        line.widget.add_overlay(&line.marks);
        line.hint.append(&line.picture);
        line.hint.append(&line.title);
        line.hint.append(&line.time);
        line.marks.set_draw_func(glib::clone!(#[weak] line, move |area, cr, _, h| line.draw(area, cr, f64::from(h))));
        line
    }

    /// Another file: nothing of the one before is left.
    pub fn clear(&self) {
        self.stop.take().cancel();
        self.film.take();
        self.seen.take();
        self.chapters.take();
        self.part.set((None, None));
        self.leave();
        self.marks.queue_draw();
    }

    pub fn set_film(&self, film: PathBuf, (w, h): (i32, i32)) {
        let scale = self.scale.scale_factor().clamp(1, 2);
        let part = f64::from(SIDE) / f64::from(w.max(h * 16 / 9).max(1));
        let size = ((f64::from(w) * part) as i32, (f64::from(h) * part) as i32);
        if size.0 > 0 && size.1 > 0 {
            let new = Some((film, (size.0 * scale, size.1 * scale)));
            if self.film.replace(new.clone()) != new {
                self.picture.set_size_request(size.0, size.1);
                self.picture.set_paintable(None::<&gdk::Paintable>);
                self.seen.take();
            }
        }
    }

    pub fn set_long(&self, long: i64) {
        if self.long.replace(long) != long {
            self.scale.set_sensitive(long > 0);
            self.scale.set_range(0.0, long.max(1) as f64);
            self.marks.queue_draw();
        }
    }

    pub fn set_chapters(&self, chapters: Vec<Chapter>) {
        self.chapters.replace(chapters);
        self.marks.queue_draw();
    }

    pub fn set_part(&self, part: (Option<i64>, Option<i64>)) {
        self.part.set(part);
        self.marks.queue_draw();
    }

    fn draw(&self, area: &gtk::DrawingArea, cr: &gtk::cairo::Context, h: f64) {
        let long = self.long.get();
        if long <= 0 {
            return;
        }
        let range = self.scale.range_rect();
        let x = |at: i64| f64::from(range.x()) + f64::from(range.width()) * (at as f64 / long as f64).clamp(0.0, 1.0);
        let ink = |alpha: f32| {
            let c = area.color();
            cr.set_source_rgba(c.red().into(), c.green().into(), c.blue().into(), (c.alpha() * alpha).into());
        };
        let middle = (h / 2.0).round();
        ink(0.75);
        // The first chapter begins where the film does.
        for chapter in self.chapters.borrow().iter().filter(|c| c.at > 0) {
            cr.rectangle(x(chapter.at).round() - 1.0, middle - 5.0, 2.0, 10.0);
        }
        _ = cr.fill();
        let (from, to) = self.part.get();
        if from.is_none() && to.is_none() {
            return;
        }
        let (from, to) = (from.map(x), to.map(x));
        ink(1.0);
        for (at, turn) in [(from, 1.0), (to, -1.0)] {
            // A bracket around the part.
            if let Some(at) = at {
                cr.rectangle(at - 1.0, middle - 9.0, 2.0, 18.0);
                cr.rectangle(if turn > 0.0 { at } else { at - 5.0 }, middle - 9.0, 5.0, 2.0);
                cr.rectangle(if turn > 0.0 { at } else { at - 5.0 }, middle + 7.0, 5.0, 2.0);
            }
        }
        _ = cr.fill();
        if let (Some(from), Some(to)) = (from, to) {
            ink(0.22);
            cr.rectangle(from, middle - 7.0, (to - from).max(0.0), 14.0);
            _ = cr.fill();
        }
    }

    // ---- under the pointer

    pub fn leave(&self) {
        self.over.set(None);
        self.hint.set_visible(false);
    }

    /// The pointer is over the line at `x`. `on` is the player, which the hint lies over.
    pub fn point(self: &Rc<Self>, x: f64, on: &gtk::Overlay) {
        let long = self.long.get();
        if long <= 0 {
            return;
        }
        let range = self.scale.range_rect();
        let part = ((x - f64::from(range.x())) / f64::from(range.width().max(1))).clamp(0.0, 1.0);
        let at = (part * long as f64) as i64;
        self.time.set_label(&clock(at));
        let title = self.chapters.borrow().iter().rev().find(|c| c.at <= at).map(|c| c.title.clone()).filter(|t| !t.is_empty());
        self.title.set_visible(title.is_some());
        self.title.set_label(&title.unwrap_or_default());
        if self.film.borrow().is_some() {
            self.over.set(Some(at * PLACES / long));
            self.show();
            self.look();
        }
        self.hint.set_visible(true);
        if let Some(at) = self.scale.compute_point(on, &graphene::Point::new(x as f32, 0.0)) {
            // Its margin counts as a part of it.
            let half = (self.hint.measure(gtk::Orientation::Horizontal, -1).1 - self.hint.margin_start()) / 2;
            self.hint.set_margin_start((at.x() as i32 - half).clamp(4, (on.width() - 2 * half - 4).max(4)));
            self.hint.set_margin_bottom((on.height() - at.y() as i32 + 4).max(0));
        }
    }

    /// The picture of this place, or of one right beside it until that is there.
    fn show(&self) {
        let Some(over) = self.over.get() else { return };
        let seen = self.seen.borrow();
        let near = [0, -1, 1, -2, 2].iter().find_map(|by| seen.get(&(over + by)));
        if near.is_some() {
            self.picture.set_paintable(near);
        }
        self.picture.set_visible(near.is_some() || self.picture.paintable().is_some());
    }

    /// Fetches it, one at a time: the pointer passes many places on its way.
    fn look(self: &Rc<Self>) {
        if self.busy.replace(true) {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[strong(rename_to = line)] self, async move {
            let mut last = None;
            while let Some(over) = line.over.get().filter(|o| last != Some(*o) && !line.seen.borrow().contains_key(o)) {
                last = Some(over);
                let Some((path, size)) = line.film.borrow().clone() else { break };
                let (at, stop) = (over * line.long.get() / PLACES, line.stop.borrow().clone());
                let looked = stop.clone();
                let made = gio::spawn_blocking(move || film::glimpse(&path, at, size, &looked)).await.ok().flatten();
                if stop.is_cancelled() {
                    continue;
                }
                let Some(pixels) = made else { continue };
                let (w, h) = size;
                let texture = gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(pixels), w as usize * 4);
                let mut seen = line.seen.borrow_mut();
                if seen.len() >= KEPT {
                    seen.clear();
                }
                seen.insert(over, texture.upcast());
                drop(seen);
                line.show();
            }
            line.busy.set(false);
        }));
    }
}
