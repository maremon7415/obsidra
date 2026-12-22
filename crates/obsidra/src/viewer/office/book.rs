//! All pages of one document at one width: where each starts, found in the background, and the few that are laid out.

use super::draw::{Area, Canvas};
use super::gallery::Gallery;
use super::setter::{Cursor, Item, Page, Paint, Setter, Start, Tone};
use gtk::gsk;
use gtk::prelude::*;
use gtk::{gio, pango};
use obsidra_core::Cancel;
use obsidra_core::doc::{Block, Doc, Thing};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One page: its start, how much lies above it, and its size.
#[derive(Clone, Copy)]
pub struct Sheet {
    pub start: Start,
    pub above: f32,
    pub w: f32,
    pub h: f32,
}

struct Laid {
    page: Rc<Page>,
    node: Option<gsk::RenderNode>,
}

pub struct Book {
    pub set: Setter,
    pub sheets: RefCell<Vec<Sheet>>,
    pub done: Cell<bool>,
    laid: RefCell<HashMap<usize, Laid>>,
    /// Letters up to each block, to tell how far the search for pages is.
    weights: Arc<Vec<u32>>,
    /// The page of each note's mark: block and byte.
    notes: Vec<Cursor>,
    stop: Cancel,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

pub fn weigh(doc: &Doc) -> Vec<u32> {
    let mut out = vec![0u32; doc.blocks.len() + 1];
    for (para, home) in doc.paras.iter().zip(&doc.homes) {
        if let Some(slot) = out.get_mut(*home as usize) {
            *slot = slot.saturating_add(para.text.len() as u32 + 60);
        }
    }
    let mut sum = 0u32;
    for slot in &mut out {
        sum = sum.saturating_add(std::mem::take(slot)).saturating_add(1);
        *slot = sum;
    }
    out
}

/// Finds the pages one after the other. `tell` gets them in batches and says whether to go on.
pub fn paginate(set: &Setter, stop: &Cancel, mut tell: impl FnMut(Vec<(Start, f32, f32)>) -> bool) {
    let mut at = set.start();
    let mut batch = vec![];
    let mut told = Instant::now();
    let mut first = true;
    loop {
        if stop.is_cancelled() {
            return;
        }
        let page = set.page(&at, false);
        batch.push((at, page.width, page.height));
        let end = page.next.is_none();
        if end || first && batch.len() == 2 || told.elapsed() > Duration::from_millis(60) {
            if !tell(std::mem::take(&mut batch)) {
                return;
            }
            (told, first) = (Instant::now(), false);
        }
        let Some(next) = page.next else { return };
        at = next;
    }
}

impl Book {
    /// `grown` is called on this thread whenever more pages are known.
    pub fn new(doc: Arc<Doc>, weights: Arc<Vec<u32>>, tone: Tone, reading: Option<f32>, grown: impl Fn() + 'static) -> Rc<Self> {
        let mut notes = vec![Cursor::default(); doc.notes.len()];
        if !doc.notes.is_empty() {
            for (para, home) in doc.paras.iter().zip(&doc.homes) {
                for (at, thing) in &para.things {
                    if let Thing::Note(n) = thing
                        && let Some(slot) = notes.get_mut(*n as usize)
                    {
                        *slot = Cursor { block: *home, byte: *at, ..Cursor::default() };
                    }
                }
            }
        }
        let book = Rc::new(Book { set: Setter::new(doc.clone(), tone, reading), sheets: RefCell::default(), done: Cell::new(false), laid: RefCell::default(), weights, notes, stop: Cancel::default() });
        let (send, come) = async_channel::unbounded();
        let stop = book.stop.clone();
        gio::spawn_blocking(move || {
            // Fonts and layouts belong to the thread that made them.
            let set = Setter::new(doc, tone, reading);
            paginate(&set, &stop, |batch| send.send_blocking(batch).is_ok());
        });
        let weak = Rc::downgrade(&book);
        gtk::glib::spawn_future_local(async move {
            while let Ok(batch) = come.recv().await {
                let Some(book) = weak.upgrade() else { return };
                book.take(batch);
                grown();
            }
            if let Some(book) = weak.upgrade() {
                book.done.set(true);
                let count = book.sheets.borrow().len();
                book.set.set_count(count);
                // "Page 1 of 12" can be written now.
                if reading.is_none() {
                    book.laid.borrow_mut().clear();
                }
                grown();
            }
        });
        book
    }

    fn take(&self, batch: Vec<(Start, f32, f32)>) {
        let mut sheets = self.sheets.borrow_mut();
        for (start, w, h) in batch {
            let above = sheets.last().map_or(0.0, |s| s.above + s.h);
            sheets.push(Sheet { start, above, w, h });
        }
    }

    pub fn count(&self) -> usize {
        self.sheets.borrow().len()
    }

    /// Height and number of all pages; a guess from the letters until they are all known.
    pub fn whole(&self) -> (f32, f32) {
        let sheets = self.sheets.borrow();
        let Some(last) = sheets.last() else { return (0.0, 0.0) };
        let (tall, count) = (last.above + last.h, sheets.len() as f32);
        if self.done.get() {
            return (tall, count);
        }
        let known = self.weights[(last.start.at.block as usize).min(self.weights.len() - 1)].max(1) as f32;
        let k = (*self.weights.last().unwrap_or(&1) as f32 / known).max(1.0);
        // The last known page starts there, so what lies above it is what those letters filled.
        if last.above > 0.0 { (tall.max(last.above * k), count.max((count - 1.0) * k)) } else { (tall, count) }
    }

    /// How much of the text is before a page, from 0 to 1.
    pub fn part(&self, page: usize) -> f32 {
        let all = *self.weights.last().unwrap_or(&1) as f32;
        self.sheets.borrow().get(page).map_or(0.0, |s| if s.start.at.block == 0 { 0.0 } else { self.weights[(s.start.at.block as usize - 1).min(self.weights.len() - 1)] as f32 / all })
    }

    pub fn page(&self, i: usize) -> Option<Rc<Page>> {
        if let Some(laid) = self.laid.borrow().get(&i) {
            return Some(laid.page.clone());
        }
        let start = self.sheets.borrow().get(i)?.start;
        let page = Rc::new(self.set.page(&start, true));
        let mut laid = self.laid.borrow_mut();
        if laid.len() >= 14 {
            let mut far: Vec<usize> = laid.keys().copied().collect();
            far.sort_unstable_by_key(|k| std::cmp::Reverse(k.abs_diff(i)));
            far.iter().take(6).for_each(|k| _ = laid.remove(k));
        }
        laid.insert(i, Laid { page: page.clone(), node: None });
        Some(page)
    }

    /// Whether a page is laid out already.
    pub fn is_laid(&self, i: usize) -> bool {
        self.laid.borrow().contains_key(&i)
    }

    /// Draws one page at the origin. Without anything painted on it, the page is drawn once and shown again.
    pub fn draw(&self, i: usize, snapshot: &gtk::Snapshot, gallery: &Rc<Gallery>, paint: Option<Paint>) {
        let Some(page) = self.page(i) else { return };
        let find = |id| gallery.find(id);
        if let Some(paint) = paint {
            return page.draw(&Canvas::Screen(snapshot, &find), self.set.tone, paint);
        }
        if let Some(node) = self.laid.borrow().get(&i).and_then(|l| l.node.as_ref()) {
            return snapshot.append_node(node);
        }
        let own = gtk::Snapshot::new();
        page.draw(&Canvas::Screen(&own, &find), self.set.tone, &|_| vec![]);
        let Some(node) = own.to_node() else { return };
        snapshot.append_node(&node);
        if let Some(laid) = self.laid.borrow_mut().get_mut(&i).filter(|_| !gallery.waiting()) {
            laid.node = Some(node);
        }
    }

    /// The page on which some text is, and its place there.
    pub fn place(&self, para: u32, byte: u32) -> Option<(usize, Area)> {
        let doc = &self.set.doc;
        let home = doc.homes.get(para as usize).copied()?;
        let at = if home != u32::MAX {
            Cursor { block: home, byte: if matches!(doc.blocks[home as usize], Block::Para(p) if p == para) { byte } else { 0 }, ..Cursor::default() }
        } else {
            let n = doc.notes.iter().position(|n| {
                let mut has = false;
                obsidra_core::doc::each_para(n, &doc.paras, &mut |p| has |= p == para, 0);
                has
            })?;
            if self.set.reading.is_some() { Cursor { block: (doc.blocks.len() + n) as u32, ..Cursor::default() } } else { self.notes[n] }
        };
        let (mut low, mut high) = {
            let sheets = self.sheets.borrow();
            let key = |c: &Cursor| (c.block, c.byte, c.row);
            let low = sheets.partition_point(|s| key(&s.start.at) <= (at.block, at.byte, 0)).max(1) - 1;
            // A table may go on over many pages.
            let long = matches!(doc.blocks.get(at.block as usize), Some(Block::Table(_)));
            (low, if long { sheets.partition_point(|s| s.start.at.block <= at.block).max(low + 1) } else { low + 1 })
        };
        while low < high {
            let middle = (low + high) / 2;
            let page = self.page(middle)?;
            if let Some(area) = page.find(para, byte) {
                return Some((middle, area));
            }
            if high - low == 1 {
                break;
            }
            let first = page.items.iter().find_map(|i| if let Item::Text { para: p, .. } = i { doc.homes.get(*p as usize).filter(|h| **h == at.block).map(|_| *p) } else { None });
            if first.is_some_and(|f| f > para) { high = middle } else { low = middle + 1 }
        }
        Some((low.min(self.count().saturating_sub(1)), Area::new(0.0, 0.0, 1.0, 1.0)))
    }
}

fn units(v: f32) -> i32 {
    (v * pango::SCALE as f32) as i32
}

impl Page {
    pub fn find(&self, para: u32, byte: u32) -> Option<Area> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Text { x, y, layout, para: p, from, .. } if *p == para && *from <= byte && byte <= from + layout.text().len() as u32 => {
                let at = layout.index_to_pos((byte - from) as i32);
                let k = pango::SCALE as f32;
                Some(Area::new(x + at.x() as f32 / k, y + at.y() as f32 / k, (at.width() as f32 / k).abs(), at.height() as f32 / k))
            }
            _ => None,
        })
    }

    /// The place in the text nearest to a point, and the letter that the point is on.
    pub fn text_at(&self, px: f32, py: f32) -> Option<(u32, u32, Option<u32>)> {
        let mut best: Option<(f32, u32, u32, Option<u32>)> = None;
        for item in &self.items {
            let Item::Text { x, y, layout, para, from, .. } = item else { continue };
            let (w, h) = (layout.width().max(layout.size().0) as f32 / pango::SCALE as f32, layout.size().1 as f32 / pango::SCALE as f32);
            let off = |v: f32, a: f32, b: f32| if v < a { a - v } else { (v - b).max(0.0) };
            let far = off(px, *x, x + w) + off(py, *y, y + h) * 3.0;
            if best.is_some_and(|b| b.0 <= far) {
                continue;
            }
            let (inside, index, trailing) = layout.xy_to_index(units(px - x), units(py - y));
            let text = layout.text();
            let index = (index as usize).min(text.len());
            let next: usize = text[index..].chars().take(trailing as usize).map(char::len_utf8).sum();
            best = Some((far, *para, from + (index + next) as u32, (inside && far == 0.0).then_some(from + index as u32)));
        }
        best.map(|b| (b.1, b.2, b.3))
    }
}
