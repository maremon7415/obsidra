//! Paper: the print dialog, and pictures and text put on pages. Other readers draw their own pages.

use super::Frame;
use adw::prelude::*;
use gtk::{cairo, gdk, glib, pango};
use obsidra_core::t;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

/// Between the edge of the paper and what is on it, in millimetres.
const EDGE: f64 = 15.0;
/// Points for a pixel, as on a screen of 96 dots an inch. Small pictures are not blown up any further.
const PIXEL: f64 = 0.75;
/// Below the text, for its name and the page number.
const FOOT: f64 = 24.0;
/// Lines put on pages at once; between two of these steps the window is alive.
const STEP: usize = 400;

/// Asks how to print, and prints.
pub fn run(op: &gtk::PrintOperation, frame: &Rc<Frame>) {
    op.set_job_name(&frame.path().file_name().unwrap_or_default().to_string_lossy());
    op.set_embed_page_setup(true);
    op.set_unit(gtk::Unit::Points);
    op.set_allow_async(true);
    op.set_show_progress(true);
    let toast = Rc::downgrade(frame);
    op.connect_done(move |op, result| if result == gtk::PrintOperationResult::Error && let Some(frame) = toast.upgrade() {
        let why = op.error().map(|e| e.to_string()).unwrap_or_default();
        frame.toast(&t!("The file was not printed. {why}", why));
    });
    // Test runs can't use the dialog.
    let file = if cfg!(debug_assertions) { std::env::var_os("OBSIDRA_PRINT_TO") } else { None };
    let how = if let Some(file) = &file {
        op.set_export_filename(file);
        gtk::PrintOperationAction::Export
    } else {
        gtk::PrintOperationAction::PrintDialog
    };
    // It runs a main loop of its own, which a future must not start.
    let (op, frame) = (op.clone(), frame.clone());
    glib::idle_add_local_once(move || if let Err(e) = op.run(how, Some(&frame.window)) {
        frame.toast(&t!("The file was not printed. {e}", e));
    });
}

/// A sheet of paper, upright or lying, with room at its edges.
pub fn paper(wide: bool) -> gtk::PageSetup {
    let setup = gtk::PageSetup::new();
    setup.set_orientation(if wide { gtk::PageOrientation::Landscape } else { gtk::PageOrientation::Portrait });
    setup.set_top_margin(EDGE, gtk::Unit::Mm);
    setup.set_bottom_margin(EDGE, gtk::Unit::Mm);
    setup.set_left_margin(EDGE, gtk::Unit::Mm);
    setup.set_right_margin(EDGE, gtk::Unit::Mm);
    setup
}

/// One picture on one page, as large as fits. `size` is its own; the texture may hold fewer or more pixels.
pub fn picture(frame: &Rc<Frame>, picture: &gdk::Texture, size: (i32, i32), grows: bool) {
    let mut from = gdk::TextureDownloader::new(picture);
    from.set_format(if cfg!(target_endian = "little") { gdk::MemoryFormat::B8g8r8a8Premultiplied } else { gdk::MemoryFormat::A8r8g8b8Premultiplied });
    let (bytes, row) = from.download_bytes();
    let (w, h) = (picture.width(), picture.height());
    let Ok(picture) = cairo::ImageSurface::create_for_data(bytes.to_vec(), cairo::Format::ARgb32, w, h, row as i32) else { return };
    let op = gtk::PrintOperation::new();
    op.set_n_pages(1);
    op.set_default_page_setup(Some(&paper(size.0 > size.1)));
    op.connect_draw_page(move |_, context, _| {
        let cr = context.cairo_context();
        let (pw, ph, sw, sh) = (context.width(), context.height(), f64::from(size.0), f64::from(size.1));
        let fit = (pw / sw).min(ph / sh);
        let fit = if grows { fit } else { fit.min(PIXEL) };
        cr.translate((pw - sw * fit) / 2.0, (ph - sh * fit) / 2.0);
        cr.scale(sw * fit / f64::from(w), sh * fit / f64::from(h));
        let _ = cr.set_source_surface(&picture, 0.0, 0.0).and_then(|()| cr.paint());
    });
    run(&op, frame);
}

/// Rows of one line of the text: where it is, the first of them, how many.
type Piece = (Range<usize>, i32, i32);

#[derive(Default)]
struct Pages {
    layout: Option<pango::Layout>,
    done: Vec<Vec<Piece>>,
    /// Bytes of the text that are on pages.
    at: usize,
    /// How far down the last page is filled.
    down: f64,
}

/// Plain text in the usual fixed font, black on white, with name and page number below.
pub fn text(frame: &Rc<Frame>, text: String) {
    let op = gtk::PrintOperation::new();
    op.set_default_page_setup(Some(&paper(false)));
    let (text, pages) = (Rc::new(text), Rc::new(RefCell::new(Pages::default())));
    op.connect_begin_print(glib::clone!(#[strong] pages, move |_, context| {
        let layout = context.create_pango_layout();
        layout.set_font_description(Some(&pango::FontDescription::from_string("Monospace 9")));
        layout.set_width((context.width() * f64::from(pango::SCALE)) as i32);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_text("    ");
        let mut tabs = pango::TabArray::new(1, false);
        tabs.set_tab(0, pango::TabAlign::Left, layout.size().0);
        layout.set_tabs(Some(&tabs));
        *pages.borrow_mut() = Pages { layout: Some(layout), done: vec![vec![]], ..Pages::default() };
    }));
    op.connect_paginate(glib::clone!(#[strong] pages, #[strong] text, move |op, context| {
        let mut pages = pages.borrow_mut();
        let more = pages.fill(&text, context.height() - FOOT);
        if !more {
            op.set_n_pages(pages.done.len() as i32);
        }
        !more
    }));
    let name = frame.path().file_name().unwrap_or_default().to_string_lossy().into_owned();
    op.connect_draw_page(move |_, context, n| {
        let pages = pages.borrow();
        let (Some(layout), Some(page)) = (&pages.layout, pages.done.get(n as usize)) else { return };
        let cr = context.cairo_context();
        let mut down = 0.0;
        for (line, first, rows) in page {
            layout.set_text(&text[line.clone()]);
            for row in (*first..first + rows).filter_map(|i| layout.line_readonly(i)) {
                let (up, high) = measure(&row);
                cr.move_to(0.0, down + up);
                pangocairo::functions::show_layout_line(&cr, &row);
                down += high;
            }
        }
        let foot = context.create_pango_layout();
        foot.set_font_description(Some(&pango::FontDescription::from_string("Sans 8")));
        cr.set_source_rgb(0.4, 0.4, 0.4);
        foot.set_ellipsize(pango::EllipsizeMode::Middle);
        foot.set_width((context.width() * 0.75 * f64::from(pango::SCALE)) as i32);
        foot.set_text(&name);
        cr.move_to(0.0, context.height() - 10.0);
        pangocairo::functions::show_layout(&cr, &foot);
        foot.set_width(-1);
        foot.set_text(&t!("Page {page} of {count}", page = n + 1, count = pages.done.len()));
        cr.move_to(context.width() - f64::from(foot.pixel_size().0), context.height() - 10.0);
        pangocairo::functions::show_layout(&cr, &foot);
    });
    run(&op, frame);
}

/// From the top of a row to its base line, and to the next row.
fn measure(row: &pango::LayoutLine) -> (f64, f64) {
    let all = row.extents().1;
    (f64::from(-all.y()) / f64::from(pango::SCALE), f64::from(all.height()) / f64::from(pango::SCALE))
}

impl Pages {
    /// Puts the next lines on pages of this height. False when there are none left.
    fn fill(&mut self, text: &str, high: f64) -> bool {
        let Some(layout) = self.layout.clone() else { return false };
        for _ in 0..STEP {
            let Some(rest) = text.get(self.at..).filter(|r| !r.is_empty()) else { return false };
            let end = rest.find('\n').unwrap_or(rest.len());
            let line = self.at..self.at + end;
            self.at += (end + 1).min(rest.len());
            layout.set_text(&text[line.clone()]);
            for i in 0..layout.line_count() {
                let Some(row) = layout.line_readonly(i) else { break };
                let tall = measure(&row).1;
                if self.down + tall > high && self.down > 0.0 {
                    self.done.push(vec![]);
                    self.down = 0.0;
                }
                self.down += tall;
                let page = self.done.last_mut().expect("there is always one");
                match page.last_mut() {
                    Some((l, _, rows)) if *l == line => *rows += 1,
                    _ => page.push((line.clone(), i, 1)),
                }
            }
        }
        true
    }
}
