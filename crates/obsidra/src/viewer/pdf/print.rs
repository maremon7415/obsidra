//! Prints pages, drawn by the same processes as on the screen.

use obsidra_core::t;
use super::Paged;
use crate::pages::{Answer, Ask, Put};
use adw::prelude::*;
use gtk::{cairo, glib};
use std::rc::Rc;

/// Dots to an inch, where the page is not so large that they are too many.
const FINE: f64 = 300.0;
const PIXELS: f64 = 36_000_000.0;

pub fn run(reader: &Rc<Paged>) {
    start(reader, gtk::PrintOperationAction::PrintDialog, None);
}

/// `file` is for the test script, which can't use the dialog.
pub fn start(reader: &Rc<Paged>, how: gtk::PrintOperationAction, file: Option<&std::path::Path>) {
    let Some(frame) = reader.frame.upgrade() else { return };
    let print = gtk::PrintOperation::new();
    let name = frame.path().file_name().unwrap_or_default().to_string_lossy().into_owned();
    print.set_job_name(&name);
    print.set_n_pages(reader.view.count() as i32);
    print.set_current_page(reader.view.now() as i32);
    print.set_embed_page_setup(true);
    print.set_allow_async(true);
    print.set_show_progress(true);
    if let Some(file) = file {
        print.set_export_filename(file);
    }
    let view = reader.view.clone();
    let sizes: Vec<[f32; 2]> = (0..reader.view.count()).filter_map(|n| reader.view.paper(n)).collect();
    print.connect_request_page_setup(glib::clone!(#[strong] sizes, move |_, _, page, setup| {
        if sizes.get(page as usize).is_some_and(|s| s[0] > s[1]) {
            setup.set_orientation(gtk::PageOrientation::Landscape);
        }
    }));
    print.connect_draw_page(move |print, context, page| {
        let Some([w, h]) = sizes.get(page as usize).map(|s| s.map(f64::from)) else { return };
        let scale = (FINE / 72.0).min((PIXELS / (w * h)).sqrt());
        let put = Put { x: 0, y: 0, w: (w * scale).round().max(1.0) as u32, h: (h * scale).round().max(1.0) as u32 };
        let Some((book, page, turn)) = view.drawn(page as usize) else { return };
        let job = book.ask(5, Ask::Draw { page, turn, scale: scale as f32, put });
        // The page is finished when it is drawn, and the window goes on meanwhile.
        print.set_defer_drawing();
        let (print, context) = (print.clone(), context.clone());
        glib::spawn_future_local(async move {
            if let (Answer::Picture { .. }, rgb) = job.answer().await && let Some(picture) = surface(put, &rgb) {
                let cr = context.cairo_context();
                let fit = (context.width() / w).min(context.height() / h);
                cr.translate((context.width() - w * fit) / 2.0, (context.height() - h * fit) / 2.0);
                cr.scale(w * fit / put.w as f64, h * fit / put.h as f64);
                let _ = cr.set_source_surface(&picture, 0.0, 0.0).and_then(|()| cr.paint());
            }
            print.draw_page_finish();
        });
    });
    let toast = Rc::downgrade(&frame);
    print.connect_done(move |print, result| if result == gtk::PrintOperationResult::Error && let Some(frame) = toast.upgrade() {
        let why = print.error().map(|e| e.to_string()).unwrap_or_default();
        frame.toast(&t!("The file was not printed. {why}", why));
    });
    // It runs a main loop of its own, in which futures only go on when it was not started by one.
    glib::idle_add_local_once(move || if let Err(e) = print.run(how, Some(&frame.window)) {
        frame.toast(&t!("The file was not printed. {e}", e));
    });
}

fn surface(put: Put, rgb: &[u8]) -> Option<cairo::ImageSurface> {
    let mut picture = cairo::ImageSurface::create(cairo::Format::Rgb24, put.w as i32, put.h as i32).ok()?;
    let stride = picture.stride() as usize;
    {
        let mut data = picture.data().ok()?;
        for (to, from) in data.chunks_mut(stride).zip(rgb.chunks(put.w as usize * 3)) {
            for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<3>().0) {
                to.copy_from_slice(&u32::from_be_bytes([0, from[0], from[1], from[2]]).to_ne_bytes());
            }
        }
    }
    Some(picture)
}
