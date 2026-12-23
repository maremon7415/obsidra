//! Pages saved as pictures or as a new PDF.

use obsidra_core::{t, tn};
use super::Paged;
use crate::chooser::{self, What};
use crate::pages::{self, Answer, Ask, Put, layout};
use crate::thumbs::sandbox::Desk;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::{archive, format};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Dots to an inch.
const FINE: f64 = 200.0;

/// Which pages; None when there is no wish any more. The numbers are places in the file.
async fn ask_pages(reader: &Rc<Paged>, title: &str, text: &str, yes: &str) -> Option<Vec<usize>> {
    let frame = reader.frame.upgrade()?;
    let count = reader.view.count();
    let field = gtk::Entry::builder().text(if count == 1 { "1".into() } else { format!("1-{count}") }).activates_default(true).build();
    field.update_property(&[gtk::accessible::Property::Label(t!("Pages"))]);
    let now = gtk::Button::builder().label(t!("This page")).build();
    let page = reader.view.now() + 1;
    now.connect_clicked(glib::clone!(#[weak] field, move |_| field.set_text(&page.to_string())));
    let line = gtk::Box::builder().spacing(8).build();
    field.set_hexpand(true);
    line.append(&field);
    line.append(&now);
    let dialog = adw::AlertDialog::builder().heading(title).body(text).extra_child(&line).default_response("yes").close_response("no").build();
    dialog.add_responses(&[("no", t!("Cancel")), ("yes", yes)]);
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    field.connect_changed(glib::clone!(#[weak] dialog, move |f| {
        let good = layout::ranges(&f.text(), count).is_some();
        dialog.set_response_enabled("yes", good);
        if good { f.remove_css_class("error") } else { f.add_css_class("error") }
    }));
    adw::prelude::AdwDialogExt::set_focus(&dialog, Some(&field));
    let answer = dialog.choose_future(Some(&frame.window)).await;
    layout::ranges(&field.text(), count).filter(|_| answer == "yes")
}

fn stem(reader: &Paged) -> Option<String> {
    Some(reader.frame.upgrade()?.path().file_stem()?.to_string_lossy().into_owned())
}

pub fn pictures(reader: &Rc<Paged>) {
    let reader = reader.clone();
    glib::spawn_future_local(async move {
        let Some(pages) = ask_pages(&reader, t!("Save pages as pictures"), t!("Each page becomes a PNG file. Write pages as “1-3, 7”."), t!("Choose a folder…")).await else { return };
        let Some(frame) = reader.frame.upgrade() else { return };
        let question = chooser::Ask { what: What::Folder, title: t!("Save the pictures in").into(), accept: t!("_Save here").into(), app: "obsidra:pages".into(), ..Default::default() };
        if let Some(folder) = chooser::ask(&frame.window, question).await.and_then(|a| a.path()) {
            save_pictures(&reader, pages, folder).await;
        }
    });
}

pub async fn save_pictures(reader: &Rc<Paged>, pages: Vec<usize>, folder: PathBuf) {
    let (Some(frame), Some(name), Some(book)) = (reader.frame.upgrade(), stem(reader), reader.book.borrow().clone()) else { return };
    let digits = reader.view.count().to_string().len();
    let all = pages.len();
    let mut saved = 0;
    let mut why = None;
    for (i, page) in pages.into_iter().enumerate() {
        // The window was closed or shows something else.
        if !reader.book.borrow().as_ref().is_some_and(|b| Rc::ptr_eq(b, &book)) {
            return;
        }
        reader.busy.replace(Some(t!("Saving page {number} of {all}", number = i + 1, all)));
        frame.refresh();
        let Some([w, h]) = reader.view.paper(page).map(|s| s.map(f64::from)) else { continue };
        // Comics have no inches, only a height that all pages share.
        let scale = (if reader.kind == pages::Kind::Comic { 2.0 } else { FINE / 72.0 }).min((pages::PIXELS as f64 * 0.9 / (w * h)).sqrt());
        let put = Put { x: 0, y: 0, w: (w * scale).round().max(1.0) as u32, h: (h * scale).round().max(1.0) as u32 };
        let (Answer::Picture { .. }, rgb) = book.ask(30, Ask::Draw { page, turn: reader.view.turn(), scale: scale as f32, put }).answer().await else { continue };
        let file = OsString::from(format!("{name} {:0digits$}.png", page + 1));
        let folder = folder.clone();
        let write = gio::spawn_blocking(move || {
            let png = gdk::MemoryTexture::new(put.w as i32, put.h as i32, gdk::MemoryFormat::R8g8b8, &glib::Bytes::from_owned(rgb), put.w as usize * 3).save_to_png_bytes();
            write_new(&folder, &file, &png)
        });
        match write.await {
            Ok(Ok(())) => saved += 1,
            Ok(Err(e)) => {
                why = Some(e.to_string());
                break;
            }
            Err(_) => {}
        }
    }
    reader.busy.take();
    frame.refresh();
    frame.toast(&match why {
        Some(why) => t!("The pictures could not be saved: {why}", why),
        None if saved < all => t!("{saved} of {all} pages were saved. The others can’t be drawn.", saved, all),
        None => tn!("Saved {n} picture in “{folder}”", "Saved {n} pictures in “{folder}”", n = saved, folder = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy()),
    });
}

/// Under a name that is free, and never half a file.
fn write_new(folder: &Path, name: &std::ffi::OsStr, bytes: &[u8]) -> std::io::Result<()> {
    let name = if folder.join(name).symlink_metadata().is_err() { name.to_owned() } else { archive::free_name(folder, name) };
    let part = folder.join(format!(".{}.{}.part", name.to_string_lossy(), std::process::id()));
    std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, folder.join(name))).inspect_err(|_| _ = std::fs::remove_file(&part))
}

pub fn extract(reader: &Rc<Paged>) {
    let reader = reader.clone();
    glib::spawn_future_local(async move {
        let Some(frame) = reader.frame.upgrade() else { return };
        let Some(tool) = glib::find_program_in_path("qpdf") else { return frame.toast(t!("Install qpdf to save some pages as a new PDF")) };
        let Some(pages) = ask_pages(&reader, t!("Save some pages as a new PDF"), t!("This file stays as it is. Write pages as “1-3, 7”."), t!("Save as…")).await else { return };
        let Some(name) = stem(&reader) else { return };
        let source = frame.path();
        let question = chooser::Ask { what: What::Save, title: t!("Save the pages as").into(), name: Some(t!("{name}, some pages.pdf", name).into()), folder: source.parent().map(Into::into), ..Default::default() };
        let Some(target) = chooser::ask(&frame.window, question).await.and_then(|a| a.path()) else { return };
        if target == source {
            return frame.toast(t!("Choose another name: this file is the one the pages come from"));
        }
        let shown = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let done = gio::spawn_blocking(move || take_pages(&tool, &source, &pages, &target)).await;
        frame.toast(&match done {
            Ok(Ok(())) => t!("Saved “{shown}”", shown),
            Ok(Err(why)) => t!("The pages could not be saved: {why}", why),
            Err(_) => t!("The pages could not be saved").into(),
        });
    });
}

pub fn take_pages(tool: &Path, source: &Path, pages: &[usize], target: &PathBuf) -> anyhow::Result<()> {
    use anyhow::Context;
    let desk = Desk::new().context(t!("there is no room to work in"))?;
    let list = pages.iter().map(|p| (p + 1).to_string()).collect::<Vec<_>>().join(",");
    let args = [source.into(), "--pages".into(), ".".into(), list.into(), "--".into(), desk.at("made.pdf").into()];
    // It ends with 3 when it only has something to remark, so the file decides.
    desk.run(tool, &args, source, &|| false);
    let made = desk.made("made.pdf").context(t!("qpdf can’t read this file"))?;
    let folder = target.parent().context(t!("that is no place for a file"))?;
    let part = folder.join(format!(".{}.{}.part", target.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let write = || -> anyhow::Result<()> {
        std::fs::copy(&made, &part)?;
        if target.symlink_metadata().is_ok() {
            // The file dialog has asked; the old one goes to the trash.
            obsidra_core::ops::replace(&part, target, &Default::default())?;
        } else {
            std::fs::rename(&part, target)?;
        }
        Ok(())
    };
    write().inspect_err(|_| _ = std::fs::remove_file(&part))
}
