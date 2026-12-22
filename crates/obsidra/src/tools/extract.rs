//! Extracting, opening files from inside archives, and asking for passwords.

use super::{is_archive, job, short};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::archive::{self, Extracted, Locked};
use obsidra_core::{Cancel, Location, format};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone)]
pub struct Wanted {
    file: PathBuf,
    /// None: everything.
    members: Option<Vec<PathBuf>>,
}

/// What Extract means right now: the selected archives, or what is selected inside the open one.
pub fn wanted(window: &Window) -> Vec<Wanted> {
    let picked = window.pane().selected();
    match window.pane().location() {
        Location::Trash => vec![],
        Location::Archive { file, inner } => {
            let members: Vec<PathBuf> = picked.iter().map(|e| inner.join(&e.name)).collect();
            // Nothing selected inside a folder of the archive: that folder.
            let members = if members.is_empty() && !inner.as_os_str().is_empty() { vec![inner] } else { members };
            vec![Wanted { file, members: (!members.is_empty()).then_some(members) }]
        }
        _ if picked.is_empty() || !picked.iter().all(|e| is_archive(e)) => vec![],
        _ => picked.iter().map(|e| Wanted { file: e.path(), members: None }).collect(),
    }
}

pub fn here(window: &Window) {
    for one in wanted(window) {
        let dest = one.file.parent().unwrap_or(Path::new("/")).to_owned();
        run(window, one, dest);
    }
}

pub fn to(window: &Window) {
    let all = wanted(window);
    let Some(first) = all.first() else { return };
    let start = first.file.parent().map(gio::File::for_path);
    let dialog = gtk::FileDialog::builder().title("Extract to").accept_label("Extract").modal(true).build();
    dialog.set_initial_folder(start.as_ref());
    let window = window.clone();
    glib::spawn_future_local(async move {
        // An error here is the person closing the dialog.
        let Ok(folder) = dialog.select_folder_future(Some(&window)).await else { return };
        match folder.path() {
            Some(dest) => all.into_iter().for_each(|one| run(&window, one, dest.clone())),
            None => window.toast("That place can't be extracted to. Pick a folder on this computer."),
        }
    });
}

fn run(window: &Window, one: Wanted, dest: PathBuf) {
    let name = one.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (again, folder) = (one.clone(), dest.clone());
    let places = format!("To {}", short(&dest));
    let work = move |cancel: &Cancel, tell: archive::OnProgress| archive::extract(&one.file, one.members.as_deref(), &dest, cancel, tell);
    job::start(window, format!("Extracting \u{201c}{name}\u{201d}"), places, work, move |window, done| match done {
        Ok(out) => finished(window, &out, &name),
        Err(e) if e.is::<Locked>() => {
            let file = again.file.clone();
            ask_password(window, &file, move |window| run(window, again, folder));
        }
        Err(e) => job::failed(window, &format!("\u{201c}{name}\u{201d} was not extracted"), &e),
    });
}

fn finished(window: &Window, out: &Extracted, name: &str) {
    let what = match &out.items[..] {
        [one] => format!("Extracted {}", one.file_name().unwrap_or_default().to_string_lossy()),
        many => format!("Extracted {}", format::count(many.len(), "item", "items")),
    };
    window.toast(&match out.skipped.len() {
        0 => what,
        n => format!("{what}. {} left out as unsafe or unreadable.", format::count(n, "item was", "items were")),
    });
    job::made(window, format!("Extract \u{201c}{name}\u{201d}"), &out.items);
}

/// Unpacks one file of an archive to a private temporary copy and hands over its path.
pub fn open_member(window: &Window, file: &Path, inner: &Path, then: impl FnOnce(&Window, PathBuf) + 'static) {
    let (file, inner) = (file.to_owned(), inner.to_owned());
    let name = inner.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (from, member) = (file.clone(), inner.clone());
    job::start(window, format!("Opening \u{201c}{name}\u{201d}"), String::new(), move |cancel, tell| archive::open_member(&from, &member, cancel, tell), move |window, done| match done {
        Ok(path) => then(window, path),
        Err(e) if e.is::<Locked>() => ask_password(window, &file.clone(), move |window| open_member(window, &file, &inner, then)),
        Err(e) => job::failed(window, &format!("\u{201c}{name}\u{201d} did not open"), &e),
    });
}

/// Asks until the password opens `file` or the person gives up, then calls `then`.
/// The password stays in memory, so every later use of the archive just works.
pub fn ask_password(window: &Window, file: &Path, then: impl FnOnce(&Window) + 'static) {
    let entry = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).placeholder_text("Password").build();
    let wrong = gtk::Label::builder().label("That password does not open it. Try again.").css_classes(["error", "caption"]).xalign(0.0).wrap(true).build();
    let told = gtk::Revealer::builder().child(&wrong).build();
    let open = gtk::Button::builder().label("Unlock").css_classes(["suggested-action", "pill"]).sensitive(false).halign(gtk::Align::Fill).build();
    let name = gtk::Label::builder().label(file.file_name().unwrap_or_default().to_string_lossy()).css_classes(["title-3"]).ellipsize(pango::EllipsizeMode::Middle).build();
    let hint = gtk::Label::builder().label("This archive is locked. Its password opens it until you close Obsidra.").css_classes(["soft"]).wrap(true).justify(gtk::Justification::Center).build();
    let lock = gtk::Image::builder().icon_name("system-lock-screen-symbolic").pixel_size(40).css_classes(["lock"]).margin_bottom(6).build();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_start(28).margin_end(28).margin_bottom(28).build();
    body.append(&lock);
    body.append(&name);
    body.append(&hint);
    entry.set_margin_top(14);
    open.set_margin_top(8);
    body.append(&entry);
    body.append(&told);
    body.append(&open);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    let dialog = adw::Dialog::builder().title("Password needed").content_width(380).child(&page).default_widget(&open).focus_widget(&entry).build();

    entry.connect_changed(glib::clone!(#[weak] open, #[weak] told, move |e| {
        open.set_sensitive(!e.text().is_empty());
        told.set_reveal_child(false);
    }));
    let file = file.to_owned();
    let then = Rc::new(Cell::new(Some(then)));
    open.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[weak]
        dialog,
        #[weak]
        entry,
        #[weak]
        told,
        #[weak]
        wrong,
        move |open| {
            let (file, password) = (file.clone(), entry.text().to_string());
            open.set_sensitive(false);
            open.set_label("Checking…");
            let then = then.clone();
            glib::spawn_future_local(glib::clone!(
                #[weak]
                open,
                async move {
                    let result = gio::spawn_blocking(move || archive::unlock(&file, &password)).await;
                    open.set_label("Unlock");
                    match result {
                        Ok(Ok(())) => {
                            dialog.close();
                            if let Some(then) = then.take() {
                                then(&window);
                            }
                        }
                        Ok(Err(e)) => {
                            wrong.set_label(&if e.is::<Locked>() { "That password does not open it. Try again.".into() } else { format!("{e:#}") });
                            told.set_reveal_child(true);
                            entry.grab_focus();
                            entry.select_region(0, -1);
                        }
                        Err(_) => told.set_reveal_child(true),
                    }
                }
            ));
        }
    ));
    dialog.present(Some(window));
}
