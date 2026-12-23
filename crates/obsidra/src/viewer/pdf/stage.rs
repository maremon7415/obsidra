//! The pages in full screen, one at a time on black.

use obsidra_core::t;
use super::Paged;
use crate::pages::layout::{Fit, Look};
use crate::pages::view::{Sheets, Told};
use crate::pages::Target;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

pub fn open(reader: &Rc<Paged>) {
    let (Some(frame), Some(book)) = (reader.frame.upgrade(), reader.book.borrow().clone()) else { return };
    let view = Sheets::new(Look { stage: true, cover: false, ..reader.view.look() }, Fit::Page);
    let hold = gtk::ScrolledWindow::builder().child(&view).hscrollbar_policy(gtk::PolicyType::External).vscrollbar_policy(gtk::PolicyType::External).build();
    let window = gtk::Window::builder().application(&frame.window.application().expect("belongs to the app")).transient_for(&frame.window).destroy_with_parent(true).title(t!("Presentation")).child(&hold).css_classes(["stage"]).build();
    view.show(&book, reader.view.sizes());
    view.set_turn(reader.view.turn());
    view.go(reader.view.now(), 0.0, false);
    view.on_told(glib::clone!(#[weak] view, move |told| if let Told::Follow(Target::Page { page, .. }) = told { view.go(page, 0.0, false) }));

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(#[weak] window, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
        if !matches!(key, gdk::Key::Escape | gdk::Key::F5 | gdk::Key::F11 | gdk::Key::q) {
            return glib::Propagation::Proceed;
        }
        window.close();
        glib::Propagation::Stop
    }));
    window.add_controller(keys);

    // The pointer goes away when it is still.
    let timer = Rc::new(RefCell::new(None::<glib::SourceId>));
    let motion = gtk::EventControllerMotion::new();
    let clock = timer.clone();
    motion.connect_motion(glib::clone!(#[weak] view, move |_, _, _| {
        if let Some(old) = clock.take() {
            old.remove();
        }
        let done = clock.clone();
        clock.replace(Some(glib::timeout_add_local_once(Duration::from_millis(1800), glib::clone!(#[weak] view, move || {
            done.take();
            view.set_cursor_from_name(Some("none"));
        }))));
    }));
    view.add_controller(motion);

    let app = frame.window.application();
    // Zero when nobody listens.
    let awake = app.as_ref().map(|a| a.inhibit(Some(&window), gtk::ApplicationInhibitFlags::IDLE, Some(t!("A presentation is on the screen")))).filter(|id| *id != 0);
    window.connect_unmap(glib::clone!(#[weak] view, #[weak] reader, move |_| {
        if let (Some(app), Some(awake)) = (&app, awake) {
            app.uninhibit(awake);
        }
        if let Some(timer) = timer.take() {
            timer.remove();
        }
        reader.view.go(view.now(), 0.0, false);
        view.stop();
    }));
    window.fullscreen();
    window.present();
    view.grab_focus();
}
