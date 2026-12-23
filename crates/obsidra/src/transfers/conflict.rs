//! "This is already there": the old and the new side by side, and what to do.

use obsidra_core::{t, tn};
use super::parts::{date, icon_button, picture};
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use obsidra_core::ops::{Answer, Choice, Conflict};
use obsidra_core::{Entry, format, list};
use std::rc::Rc;

pub async fn ask(window: &Window, conflict: &Conflict, many: bool) -> Choice {
    let name = conflict.old.display_name().into_owned();
    let place = conflict.old.dir.file_name().map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned());
    let merge = conflict.can_merge();
    let all = match (merge, conflict.moving) {
        (true, _) if conflict.packed => t!("Do this for all folders in this archive"),
        (false, _) if conflict.packed => t!("Do this for all files in this archive"),
        (true, true) => t!("Do this for all folders in this move"),
        (true, false) => t!("Do this for all folders in this copy"),
        (false, true) => t!("Do this for all files in this move"),
        (false, false) => t!("Do this for all files in this copy"),
    };

    let heading = gtk::Label::builder().label(t!("“{name}” is already in {place}", name, place)).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).css_classes(["title-3"]).build();
    let same = !merge && (conflict.new.size, conflict.new.modified) == (conflict.old.size, conflict.old.modified);
    let hint = match () {
        _ if merge => t!("Merging puts both together and asks again about files with the same name."),
        _ if same => t!("They have the same size and date, so they are probably the same file."),
        _ => t!("A replaced file goes to the trash when the drive has one."),
    };
    let hint = gtk::Label::builder().label(hint).wrap(true).justify(gtk::Justification::Center).css_classes(["soft"]).build();

    let cards = gtk::Box::builder().spacing(10).homogeneous(true).build();
    cards.append(&card(t!("Already there"), &conflict.old, &conflict.new, merge));
    cards.append(&card(if conflict.packed { t!("In the archive") } else if conflict.moving { t!("Being moved") } else { t!("Being copied") }, &conflict.new, &conflict.old, merge));

    let for_all = gtk::CheckButton::builder().label(all).halign(gtk::Align::Start).build();
    for_all.set_visible(many || merge);

    let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
    let (tx, rx) = async_channel::bounded(1);
    let tx = Rc::new(tx);
    let mut options = vec![(t!("Skip"), Answer::Skip), (t!("Keep both"), Answer::KeepBoth), (t!("Replace"), Answer::Replace)];
    if merge {
        options.push((t!("Merge"), Answer::Merge));
    }
    let main = options.len() - 1;
    let dialog = adw::Dialog::builder().title(t!("Name already in use")).content_width(540).follows_content_size(false).build();
    for (i, (text, answer)) in options.into_iter().enumerate() {
        let button = gtk::Button::builder().label(text).css_classes(["ops-answer"]).build();
        if i == main {
            button.add_css_class("suggested-action");
            dialog.set_default_widget(Some(&button));
        }
        button.connect_clicked(glib::clone!(#[strong] tx, #[weak] for_all, #[weak] dialog, move |_| {
            let _ = tx.try_send(Choice { answer, for_all: for_all.is_active() });
            dialog.close();
        }));
        buttons.append(&button);
    }

    let close = icon_button("window-close-symbolic", if conflict.packed { t!("Cancel") } else if conflict.moving { t!("Cancel the move") } else { t!("Cancel the copy") });
    close.set_halign(gtk::Align::End);
    close.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));

    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(16).css_classes(["ops-conflict"]).build();
    let top = gtk::Box::new(gtk::Orientation::Vertical, 6);
    top.append(&heading);
    top.append(&hint);
    body.append(&top);
    body.append(&cards);
    body.append(&for_all);
    body.append(&buttons);
    let overlay = gtk::Overlay::builder().child(&body).build();
    close.set_valign(gtk::Align::Start);
    close.set_margin_top(8);
    close.set_margin_end(8);
    overlay.add_overlay(&close);
    dialog.set_child(Some(&overlay));
    // Escape and the close button cancel the whole job; nothing has been touched yet.
    dialog.connect_closed(move |_| _ = tx.try_send(Choice { answer: Answer::Cancel, for_all: false }));
    dialog.present(Some(window));
    rx.recv().await.unwrap_or(Choice { answer: Answer::Cancel, for_all: false })
}

fn card(title: &str, entry: &Entry, other: &Entry, folders: bool) -> gtk::Box {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).css_classes(["ops-slab", "ops-card"]).build();
    card.append(&gtk::Label::builder().label(title).css_classes(["soft", "caption-heading"]).build());
    card.append(&picture(&entry.path(), entry.is_dir(), 112));
    let line = |text: &str, badge: Option<&str>| {
        let row = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
        row.append(&gtk::Label::new(Some(text)));
        if let Some(badge) = badge {
            row.append(&gtk::Label::builder().label(badge).css_classes(["ops-badge"]).build());
        }
        row
    };
    if entry.is_dir() {
        let count = gtk::Label::new(Some(t!("Folder")));
        card.append(&count);
        let path = entry.path();
        glib::spawn_future_local(async move {
            if let Ok(Ok(found)) = gtk::gio::spawn_blocking(move || list::list_dir(&path)).await {
                count.set_label(&tn!("{n} item", "{n} items", n = found.len()));
            }
        });
    } else {
        // Two sizes that only differ in the last bytes would read the same.
        let near = !other.is_dir() && entry.size != other.size && format::size(entry.size) == format::size(other.size);
        let size = if near { super::exact_size(entry.size) } else { format::size(entry.size) };
        card.append(&line(&size, (!folders && !other.is_dir() && entry.size > other.size).then_some(t!("Larger"))));
    }
    let when = line(&date(entry.modified), (!folders && entry.modified > other.modified).then_some(t!("Newer")));
    card.append(&when);
    card
}
