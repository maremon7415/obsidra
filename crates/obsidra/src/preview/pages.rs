//! Files made of pages, in the quick look and at the side: the same view as in the reader, with less around it.

use obsidra_core::t;
use crate::pages::layout::{Fit, Look};
use crate::pages::view::{Sheets, Told};
use crate::pages::{Book, Target};
use crate::ui;
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;

/// The pages, what turns them, and the view itself, to be stopped when something else is shown.
pub fn widget(book: Book, sizes: Vec<[f32; 2]>, fit: Fit) -> (gtk::Widget, super::Turn, Sheets) {
    let view = Sheets::new(Look::default(), fit);
    // The keys belong to the list of files.
    view.set_focusable(false);
    let many = sizes.len() > 1;
    let book = Rc::new(book);
    view.show(&book, sizes);
    let over = gtk::Overlay::builder().child(&gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build()).build();
    let label = gtk::Label::builder().css_classes(["numeric"]).build();
    let pill = gtk::Box::builder().css_classes(["pager"]).halign(gtk::Align::Center).valign(gtk::Align::End).build();
    let button = |icon, name, by| {
        let button = ui::icon_button(icon, name);
        button.connect_clicked(glib::clone!(#[weak] view, move |_| view.step(by)));
        button
    };
    pill.append(&button("go-up-symbolic", t!("Previous page"), -1));
    pill.append(&label);
    pill.append(&button("go-down-symbolic", t!("Next page"), 1));
    if many {
        over.add_overlay(&pill);
    }
    view.on_told(glib::clone!(#[weak] view, #[weak] label, move |told| match told {
        Told::Moved => label.set_label(&t!("{now} of {all}", now = view.now() + 1, all = view.count())),
        Told::Follow(Target::Page { page, y }) => view.go(page, y as f64, true),
        // Links to elsewhere are for the reader, which asks first.
        _ => {}
    }));
    glib::spawn_future_local(glib::clone!(#[weak] view, async move {
        let more = book.more(8).await;
        // The view has let go of it when another file is shown.
        if Rc::strong_count(&book) > 1 && !more.sizes.is_empty() {
            view.resize(more.sizes);
        }
    }));
    let turn: super::Turn = Rc::new(glib::clone!(#[weak] view, move |by| view.step(by as isize)));
    (over.upcast(), turn, view)
}
