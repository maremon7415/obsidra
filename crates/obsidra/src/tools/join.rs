//! One PDF out of several, and out of pictures.

use super::{job, picked_files, short};
use crate::chooser::Filter;
use crate::pages::write::{Leaf, Plan};
use crate::pages::{Book, Kind, Opened};
use crate::thumbs::{self, sandbox::Desk};
use crate::ui;
use crate::viewer::picture::load;
use crate::window::Window;
use adw::prelude::*;
use anyhow::Context;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::archive::{self, Progress};
use obsidra_core::{Cancel, convert, paper, t, tn};
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// More files than this are no document.
const MOST: usize = 500;

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn is_pdf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

fn is_picture(path: &Path) -> bool {
    convert::kind(&name(path)) == Some(convert::Kind::Picture)
}

/// PDFs and pictures.
pub fn filter() -> Filter {
    Filter { name: t!("PDFs and pictures").into(), rules: vec![(1, "application/pdf".into()), (1, "image/*".into())] }
}

fn files(window: &Window, fits: fn(&Path) -> bool) -> Vec<PathBuf> {
    if window.pane().selected().iter().any(|e| e.is_dir()) {
        return vec![];
    }
    let files = picked_files(window);
    if files.len() <= MOST && files.iter().all(|f| fits(f)) { files } else { vec![] }
}

pub fn can_join(window: &Window) -> bool {
    let files = files(window, |f| is_pdf(f) || is_picture(f));
    files.len() > 1 && files.iter().any(|f| is_pdf(f))
}

pub fn can_make(window: &Window) -> bool {
    !files(window, is_picture).is_empty()
}

pub fn join(window: &Window) {
    dialog(window, files(window, |f| is_pdf(f) || is_picture(f)));
}

pub fn make(window: &Window) {
    match &files(window, is_picture)[..] {
        [] => {}
        [one] => {
            let (one, dir) = (one.clone(), one.parent().unwrap_or(Path::new("/")).to_owned());
            let called = Path::new(&name(&one)).with_extension("pdf").into_os_string();
            run(window, vec![one], dir, called);
        }
        many => dialog(window, many.to_vec()),
    }
}

/// The new file, once every part was read.
fn write(files: &[PathBuf], to: &Path, cancel: &Cancel, tell: archive::OnProgress) -> anyhow::Result<()> {
    let desk = Desk::new().context(t!("There is no room to work in."))?;
    let mut plan = Plan::default();
    for (at, file) in files.iter().enumerate() {
        anyhow::ensure!(!cancel.is_cancelled(), t!("Stopped."));
        tell(Progress { done: at as u64, total: files.len() as u64 + 1, name: name(file) });
        let count = if is_pdf(file) {
            match Book::new(file, Kind::Pdf, None).open_now(&|| cancel.is_cancelled()) {
                Opened::Ready(sizes) => sizes.len(),
                Opened::Locked { .. } => anyhow::bail!(t!("“{name}” needs a password. Leave it out, or save a copy without a password first.", name = name(file))),
                _ => anyhow::bail!(t!("“{name}” can’t be read. It may be damaged.", name = name(file))),
            }
        } else {
            1
        };
        let from = if is_pdf(file) {
            file.clone()
        } else {
            let made = desk.at(&format!("{at}.pdf"));
            paper::of_picture(file, &made, load::pixels, cancel).with_context(|| t!("“{name}” can’t be read", name = name(file)))?;
            made
        };
        plan.leaves.extend((0..count).map(|page| Leaf { file: at, page, turn: 0 }));
        plan.files.push((from, String::new()));
        plan.names.push(file.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    }
    tell(Progress { done: files.len() as u64, total: files.len() as u64 + 1, name: name(to) });
    plan.save(Some(to), cancel).map(|_| ())
}

fn run(window: &Window, files: Vec<PathBuf>, dir: PathBuf, called: OsString) {
    let title = t!("Making “{name}”", name = called.to_string_lossy());
    let work = move |cancel: &Cancel, tell: archive::OnProgress| {
        let to = dir.join(archive::free_name(&dir, &called));
        write(&files, &to, cancel, tell).map(|()| to)
    };
    job::start(window, title, String::new(), work, |window, made| match made {
        Ok(to) => {
            window.toast(&t!("Made “{name}”", name = name(&to)));
            job::made(window, t!("Make a PDF").into(), &[to]);
        }
        Err(e) => job::failed(window, t!("The PDF was not made"), &e),
    });
}

fn dialog(window: &Window, files: Vec<PathBuf>) {
    let Some(dir) = files.first().and_then(|f| f.parent()).map(Path::to_owned) else { return };
    let order = Rc::new(RefCell::new(files.clone()));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list", "join-list"]).build();
    let field = adw::EntryRow::builder().title(t!("Name")).text(t!("{name}, joined", name = files[0].file_stem().unwrap_or_default().to_string_lossy())).activates_default(true).build();
    let names = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    names.append(&field);
    let go = gtk::Button::builder().label(t!("Make the PDF")).css_classes(["suggested-action", "pill"]).build();

    let check = Rc::new(glib::clone!(#[weak] go, #[weak] field, #[strong] order, move || {
        let text = field.text();
        go.set_sensitive(!order.borrow().is_empty() && !text.trim().is_empty() && !text.contains('/'));
    }));
    field.connect_changed(glib::clone!(#[strong] check, move |_| check()));

    for file in files {
        list.append(&row(&file, &list, &order, &check));
    }
    let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(420).vexpand(true).css_classes(["join-scroll"]).build();
    let hint = gtk::Label::builder().label(t!("Drag the files into the order they should have.")).xalign(0.0).wrap(true).css_classes(["soft"]).build();
    let place = gtk::Label::builder().label(t!("Saves to {place}", place = short(&dir))).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).css_classes(["soft"]).build();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_start(24).margin_end(24).margin_bottom(24).build();
    for part in [hint.upcast_ref::<gtk::Widget>(), scroll.upcast_ref(), names.upcast_ref(), place.upcast_ref(), go.upcast_ref()] {
        body.append(part);
    }
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder().title(t!("Join into one PDF")).content_width(480).child(&page).default_widget(&go).focus_widget(&go).build();
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        let called = format!("{}.pdf", field.text().trim().trim_end_matches(".pdf"));
        run(&window, order.borrow().clone(), dir.clone(), called.into());
        dialog.close();
    }));
    dialog.present(Some(window));
}

/// Moves a row, and its file with it.
fn shift(list: &gtk::ListBox, order: &RefCell<Vec<PathBuf>>, from: i32, to: i32) {
    let count = order.borrow().len() as i32;
    let Some(row) = list.row_at_index(from).filter(|_| from != to && (0..count).contains(&to)) else { return };
    let focus = row.focus_child().is_some() || row.has_focus();
    list.remove(&row);
    list.insert(&row, to);
    if focus {
        row.grab_focus();
    }
    let mut order = order.borrow_mut();
    let file = order.remove(from as usize);
    order.insert(to as usize, file);
}

fn row(file: &Path, list: &gtk::ListBox, order: &Rc<RefCell<Vec<PathBuf>>>, check: &Rc<impl Fn() + 'static>) -> gtk::ListBoxRow {
    let line = gtk::Box::builder().spacing(12).build();
    let picture = gtk::Picture::builder().width_request(44).height_request(56).content_fit(gtk::ContentFit::ScaleDown).can_shrink(true).css_classes(["join-page"]).build();
    let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
    let shown = name(file);
    words.append(&gtk::Label::builder().label(&shown).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).tooltip_text(&shown).build());
    let about = gtk::Label::builder().label(if is_pdf(file) { " " } else { t!("Picture") }).xalign(0.0).css_classes(["caption", "soft"]).build();
    words.append(&about);
    let away = ui::icon_button("window-close-symbolic", t!("Leave this one out"));
    for part in [picture.upcast_ref::<gtk::Widget>(), words.upcast_ref(), away.upcast_ref()] {
        line.append(part);
    }
    let row = gtk::ListBoxRow::builder().child(&line).activatable(false).build();
    row.update_property(&[gtk::accessible::Property::Label(&shown), gtk::accessible::Property::Description(t!("Alt with the up and down arrows moves it"))]);

    away.connect_clicked(glib::clone!(#[weak] row, #[weak] list, #[strong] order, #[strong] check, move |_| {
        order.borrow_mut().remove(row.index() as usize);
        list.remove(&row);
        check();
    }));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(#[weak] row, #[weak] list, #[strong] order, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
        let by = match key {
            gdk::Key::Up => -1,
            gdk::Key::Down => 1,
            _ => return glib::Propagation::Proceed,
        };
        if !mods.contains(gdk::ModifierType::ALT_MASK) {
            return glib::Propagation::Proceed;
        }
        shift(&list, &order, row.index(), row.index() + by);
        glib::Propagation::Stop
    }));
    row.add_controller(keys);

    let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
    drag.connect_prepare(glib::clone!(#[weak] row, #[upgrade_or] None, move |source, x, y| {
        source.set_icon(Some(&gtk::WidgetPaintable::new(Some(&row))), x as i32, y as i32);
        Some(gdk::ContentProvider::for_value(&row.to_value()))
    }));
    drag.connect_drag_begin(glib::clone!(#[weak] row, move |_, _| row.add_css_class("lifted")));
    drag.connect_drag_end(glib::clone!(#[weak] row, move |_, _, _| row.remove_css_class("lifted")));
    row.add_controller(drag);
    // The others make room while it is over them, so the list always looks as it is going to be.
    let target = gtk::DropTarget::new(gtk::ListBoxRow::static_type(), gdk::DragAction::MOVE);
    target.set_preload(true);
    let over = glib::clone!(#[weak] row, #[weak] list, #[strong] order, #[upgrade_or] gdk::DragAction::empty(), move |target: &gtk::DropTarget, _: f64, y: f64| {
        if let Some(lifted) = target.value().and_then(|v| v.get::<gtk::ListBoxRow>().ok()).filter(|l| l.parent() == row.parent() && l != &row) {
            let (from, to) = (lifted.index(), row.index());
            // Only once it is past the middle, or two rows would change places all the time.
            let past = if from < to { y > f64::from(row.height()) / 2.0 } else { y < f64::from(row.height()) / 2.0 };
            if past {
                shift(&list, &order, from, to);
            }
        }
        gdk::DragAction::MOVE
    });
    target.connect_enter(over.clone());
    target.connect_motion(over);
    target.connect_drop(|_, _, _, _| true);
    row.add_controller(target);

    let file = file.to_owned();
    glib::spawn_future_local(glib::clone!(#[weak] picture, #[weak] about, async move {
        let from = file.clone();
        if let Ok(Some(png)) = gio::spawn_blocking(move || thumbs::png(&from, 128)).await {
            picture.set_paintable(gdk::Texture::from_bytes(&glib::Bytes::from_owned(png)).ok().as_ref());
        }
        if !is_pdf(&file) {
            return;
        }
        let opened = Book::new(&file, Kind::Pdf, None).open("").await;
        about.set_label(&match opened {
            Opened::Ready(sizes) => tn!("{n} page", "{n} pages", n = sizes.len()),
            Opened::Locked { .. } => t!("Needs a password, so it can’t be joined").into(),
            _ => t!("Can’t be read. It may be damaged.").into(),
        });
    }));
    row
}
