//! What music files say about themselves, for one file or many at once.

use obsidra_core::{lang::tr, mark, t};
use super::{start, what};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::ops::{self, Request};
use obsidra_core::songs::{self, COVER, Change, Cover, FIELDS, Field, Song};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const NAMES: [&str; 7] = [mark!("Title"), mark!("Artist"), mark!("Album"), mark!("Album artist"), mark!("Genre"), mark!("Track"), mark!("Year")];
/// More files than this are changed without asking each what it says now.
const ASKED: usize = 500;

/// What all of them say alike; None where they differ.
fn common(all: &[Song]) -> [Option<String>; 7] {
    std::array::from_fn(|i| all.iter().all(|s| s.fields[i] == all[0].fields[i]).then(|| all[0].fields[i].clone()))
}

/// A picture of a sensible size, or none.
fn texture(bytes: &[u8]) -> Option<gdk::Texture> {
    // A small file can say it is a picture of a billion points.
    let size = imagesize::blob_size(bytes).ok()?;
    if size.width.saturating_mul(size.height) > 50_000_000 {
        return None;
    }
    gdk::Texture::from_bytes(&glib::Bytes::from(bytes)).ok()
}

fn read_cover(path: &Path) -> Result<(Vec<u8>, gdk::Texture), String> {
    let (bytes, _) = obsidra_core::text::read(path, COVER).map_err(|e| if e.raw_os_error() == Some(27) { t!("This picture is too big for a cover. Take one of up to 10 MB.").to_owned() } else { ops::explain(&e) })?;
    let picture = texture(&bytes).filter(|_| bytes.starts_with(b"\xff\xd8") || bytes.starts_with(b"\x89PNG"));
    picture.map(|p| (bytes, p)).ok_or_else(|| t!("This picture can not be a cover. Take a JPEG or PNG file.").into())
}

pub fn can_edit(w: &Window) -> bool {
    super::on_disk(w) && !w.pane().is_admin() && w.pane().selected().iter().all(|e| !e.is_dir() && songs::can_edit(&e.display_name()))
}

pub fn show(window: &Window, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let some: Vec<_> = paths.iter().take(ASKED).cloned().collect();
        let read = gio::spawn_blocking(move || {
            let all: Vec<_> = some.iter().map(|p| songs::read(p)).collect::<Result<_, _>>()?;
            let alike = all.iter().all(|s: &Song| s.cover == all[0].cover);
            let picture = all[0].cover.as_deref().filter(|_| alike).and_then(texture);
            std::io::Result::Ok((common(&all), alike, all[0].cover.is_some(), picture))
        }).await;
        match read {
            Ok(Ok((fields, alike, has, picture))) => build(&window, paths, fields, picture, if !alike { t!("Several covers") } else if has { t!("Cover") } else { t!("No cover") }),
            Ok(Err(e)) => window.toast(&t!("The details of {what} could not be read: {why}", what = what(&paths), why = ops::explain(&e))),
            Err(_) => {}
        }
    }));
}

fn build(window: &Window, paths: Vec<PathBuf>, old: [Option<String>; 7], picture: Option<gdk::Texture>, cover_says: &str) {
    let many = paths.len() > 1;
    let art = gtk::Picture::builder().paintable(&picture.map_or_else(|| gdk::Paintable::new_empty(1, 1), |t| t.upcast())).content_fit(gtk::ContentFit::Cover).build();
    let says = gtk::Label::builder().label(cover_says).css_classes(["soft"]).visible(cover_says != t!("Cover")).build();
    let face = gtk::Overlay::builder().child(&gtk::Box::builder().build()).width_request(168).height_request(168).overflow(gtk::Overflow::Hidden).css_classes(["ops-slab", "song-cover"]).halign(gtk::Align::Center).build();
    // Laid over, not inside: a big picture must not make the dialog big.
    face.add_overlay(&art);
    face.add_overlay(&says);
    let choose = gtk::Button::builder().label(t!("Choose…")).build();
    choose.update_property(&[gtk::accessible::Property::Label(t!("Choose a picture for the cover"))]);
    let remove = gtk::Button::builder().label(t!("Remove")).sensitive(cover_says != t!("No cover")).build();
    remove.update_property(&[gtk::accessible::Property::Label(t!("Remove the cover"))]);
    let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
    buttons.append(&choose);
    buttons.append(&remove);
    let left = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).valign(gtk::Align::Start).build();
    left.append(&face);
    left.append(&buttons);

    let grid = gtk::Grid::builder().row_spacing(8).column_spacing(12).hexpand(true).build();
    let status = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft"]).build();
    // A title and a number belong to one song.
    let shown: Vec<usize> = (0..FIELDS.len()).filter(|&i| !many || !matches!(FIELDS[i], Field::Title | Field::Track)).collect();
    let entries: Rc<Vec<(usize, gtk::Entry)>> = Rc::new(shown.iter().enumerate().map(|(y, &i)| {
        let entry = gtk::Entry::builder().hexpand(true).activates_default(true).text(old[i].as_deref().unwrap_or_default()).build();
        if old[i].is_none() {
            entry.set_placeholder_text(Some(t!("Several, they stay as they are")));
        }
        grid.attach(&gtk::Label::builder().label(tr(NAMES[i])).xalign(1.0).css_classes(["soft"]).mnemonic_widget(&entry).build(), 0, y as i32, 1, 1);
        grid.attach(&entry, 1, y as i32, 1, 1);
        (i, entry)
    }).collect());

    let sides = gtk::Box::builder().spacing(22).build();
    sides.append(&left);
    sides.append(&grid);
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["ops-bulk"]).build();
    body.append(&sides);
    body.append(&status);
    let apply = gtk::Button::builder().label(t!("Save")).css_classes(["suggested-action"]).sensitive(false).build();
    let cancel = gtk::Button::with_label(t!("Cancel"));
    let title = match &paths[..] {
        [one] => ops::name_of(one).to_string_lossy().into_owned(),
        all => t!("Music details of {what}", what = what(all)),
    };
    let header = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).title_widget(&adw::WindowTitle::new(&title, "")).build();
    header.pack_start(&cancel);
    header.pack_end(&apply);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title(t!("Music details")).content_width(600).child(&page).default_widget(&apply).focus_widget(&entries[0].1).build();
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));

    let cover: Rc<RefCell<Option<Cover>>> = Rc::default();
    let change = Rc::new(glib::clone!(#[strong] entries, #[strong] cover, move || Change {
        fields: entries.iter().filter(|(i, e)| old[*i].as_deref().unwrap_or_default() != e.text()).map(|(i, e)| (FIELDS[*i], e.text().to_string())).collect(),
        cover: cover.borrow().clone(),
    }));
    let refresh = Rc::new(glib::clone!(#[strong] entries, #[strong] change, #[weak] status, #[weak] apply, move || {
        let mut wrong = None;
        for (i, entry) in entries.iter() {
            let why = songs::problem(FIELDS[*i], entry.text().trim());
            if why.is_some() { entry.add_css_class("error") } else { entry.remove_css_class("error") }
            wrong = wrong.or(why);
        }
        status.set_label(wrong.unwrap_or(t!("The music stays the same. The files as they were go to the trash.")));
        apply.set_sensitive(wrong.is_none() && change() != Change::default());
    }));
    entries.iter().for_each(|(_, e)| _ = e.connect_changed(glib::clone!(#[strong] refresh, move |_| refresh())));
    refresh();

    remove.connect_clicked(glib::clone!(#[strong] cover, #[strong] refresh, #[weak] art, #[weak] says, move |b| {
        cover.replace(Some(Cover::Remove));
        art.set_paintable(Some(&gdk::Paintable::new_empty(1, 1)));
        says.set_label(t!("No cover"));
        says.set_visible(true);
        b.set_sensitive(false);
        refresh();
    }));
    let folder = paths[0].parent().map(Path::to_owned);
    choose.connect_clicked(glib::clone!(#[weak] window, #[weak] status, #[weak] remove, move |_| {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(t!("Pictures")));
        filter.add_mime_type("image/jpeg");
        filter.add_mime_type("image/png");
        let ask = gtk::FileDialog::builder().title(t!("Choose a picture for the cover")).default_filter(&filter).modal(true).build();
        ask.set_initial_folder(folder.as_ref().map(gio::File::for_path).as_ref());
        glib::spawn_future_local(glib::clone!(#[strong] cover, #[strong] refresh, #[weak] art, #[weak] says, async move {
            let Ok(chosen) = ask.open_future(Some(&window)).await else { return };
            let Some(path) = chosen.path() else { return };
            match gio::spawn_blocking(move || read_cover(&path)).await {
                Ok(Ok((bytes, picture))) => {
                    cover.replace(Some(Cover::Put(bytes)));
                    art.set_paintable(Some(&picture));
                    says.set_visible(false);
                    remove.set_sensitive(true);
                    refresh();
                }
                Ok(Err(why)) => status.set_label(&why),
                Err(_) => {}
            }
        }));
    }));
    apply.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        dialog.close();
        start(&window, Request::Songs { files: paths.clone(), change: change() });
    }));
    dialog.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_songs_have_in_common() {
        let song = |title: &str, artist: &str| Song { fields: std::array::from_fn(|i| [title, artist].get(i).unwrap_or(&"").to_string()), cover: None };
        let both = common(&[song("One", "Ann"), song("Two", "Ann")]);
        assert_eq!((both[0].as_deref(), both[1].as_deref(), both[2].as_deref()), (None, Some("Ann"), Some("")));
    }
}
