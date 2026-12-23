//! Lists of files to take elsewhere: the names on the clipboard, or a table in a file.

use obsidra_core::{lang::{self, tr}, mark, t, tn};
use crate::pane::{Column, Order, written};
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::listing::{self, Form};
use obsidra_core::meta::{self, Need};
use obsidra_core::ops::{self, Control, Step, Undo};
use obsidra_core::{Cancel, Entry, below, text};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const FORMS: [(Form, &str, &str); 3] = [(Form::Text, mark!("Text"), "txt"), (Form::Csv, mark!("Spreadsheet (CSV)"), "csv"), (Form::Html, mark!("Web page"), "html")];
/// Rows of the preview.
const SHOWN: usize = 7;

pub fn copy_names(window: &Window) {
    let names: Vec<_> = window.pane().selected().iter().map(|e| e.display_name().into_owned()).collect();
    crate::clipboard::set_text(&names.join("\n"));
    window.toast(&if names.len() == 1 { t!("Name copied").into() } else { tn!("{n} name copied", "{n} names copied", n = names.len()) });
}

type Rows = Arc<Vec<Arc<Entry>>>;

/// What goes into the list, and how it is put in order.
#[derive(Clone)]
struct Job {
    entries: Rows,
    order: Order,
    columns: Vec<Column>,
    hidden: bool,
}

impl Job {
    fn of(window: &Window) -> Self {
        let pane = window.pane();
        let picked = pane.selected();
        let mut order = pane.order();
        order.group = Default::default();
        order.root = order.root.or_else(|| pane.location().folder().map(Path::to_owned));
        let mixed = pane.lists_many_folders();
        // The line a search found belongs to the search, not to the file.
        let columns = pane.columns().iter().map(|c| c.0).filter(|c| *c != Column::Line && (mixed || *c != Column::Folder)).collect();
        Job { entries: Arc::new(if picked.is_empty() { pane.entries() } else { picked.to_vec() }), order, columns, hidden: crate::settings::get().show_hidden }
    }

    /// With `deep` all files in the folders take the place of these.
    fn gather(&self, deep: bool, cancel: &Cancel) -> Vec<Arc<Entry>> {
        let is_folder = |e: &Entry| e.is_dir() && !e.is_link;
        let mut all: Vec<_> = self.entries.iter().filter(|e| !deep || !is_folder(e)).cloned().collect();
        if deep {
            let found = Mutex::new(vec![]);
            for folder in self.entries.iter().filter(|e| is_folder(e)) {
                // One that can not be read has no files to name.
                let _ = below::run(&folder.path(), self.hidden, cancel, &|some| found.lock().unwrap().extend(some.into_iter().map(Arc::new)));
            }
            all.extend(found.into_inner().unwrap());
        }
        let need = self.columns.iter().fold(self.order.need(), |n, c| n.and(c.need()));
        if need != Need::NOTHING {
            meta::learn(&all, need, None, cancel);
        }
        self.order.arrange(&mut all);
        all
    }

    fn head(&self) -> Vec<&'static str> {
        std::iter::once(t!("Name")).chain(self.columns.iter().map(|c| c.title(false))).collect()
    }

    fn row(&self, e: &Entry, exact: bool) -> Vec<String> {
        std::iter::once(e.display_name().into_owned()).chain(self.columns.iter().map(|c| written(*c, e, self.order.root.as_deref(), exact))).collect()
    }
}

/// Beside and then in place. What was there goes to the trash: the file dialog has asked.
fn save(to: &Path, contents: &str) -> std::io::Result<Vec<Step>> {
    let part = ops::temp_in(to.parent().ok_or(std::io::ErrorKind::NotFound)?);
    let work = || {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&part)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        if to.symlink_metadata().is_ok() {
            return ops::replace(&part, to, &Control::default());
        }
        std::fs::rename(&part, to)?;
        Ok(vec![Step::Made(to.into())])
    };
    work().inspect_err(|_| _ = std::fs::remove_file(&part))
}

pub fn open(window: &Window) {
    let pane = window.pane();
    let here = pane.location();
    let title = match &pane.selected()[..] {
        [one] => one.display_name().into_owned(),
        _ => here.title(),
    };
    let job = Rc::new(Job::of(window));
    let has_folders = job.entries.iter().any(|e| e.is_dir() && !e.is_link);

    let forms = gtk::Box::builder().css_classes(["linked", "levels"]).homogeneous(true).build();
    let details = gtk::CheckButton::builder().label(t!("With the columns on screen")).active(true).build();
    let deep = gtk::CheckButton::builder().label(t!("All files in the folders")).visible(has_folders).build();
    let head = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["cleanup-head"]).build();
    head.append(&forms);
    let checks = gtk::Box::builder().spacing(18).build();
    checks.append(&details);
    checks.append(&deep);
    head.append(&checks);
    let table = gtk::Grid::builder().column_spacing(20).row_spacing(6).css_classes(["list-preview"]).build();
    table.update_property(&[gtk::accessible::Property::Label(t!("The first lines of the list"))]);
    let scroll = gtk::ScrolledWindow::builder().child(&table).vexpand(true).css_classes(["ops-slab", "list-slab"]).build();
    let sum = gtk::Label::builder().xalign(0.0).hexpand(true).wrap(true).css_classes(["soft"]).build();
    let go = gtk::Button::builder().label(t!("Save…")).css_classes(["suggested-action", "pill"]).valign(gtk::Align::Center).sensitive(false).build();
    let foot = gtk::Box::builder().spacing(12).css_classes(["tool-foot"]).build();
    foot.append(&sum);
    foot.append(&go);
    let whole = gtk::Box::new(gtk::Orientation::Vertical, 0);
    whole.append(&head);
    whole.append(&scroll);
    let page = adw::ToolbarView::builder().content(&whole).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Save list of files"), &title)).build());
    page.add_bottom_bar(&foot);
    let dialog = adw::Dialog::builder().title(t!("Save list of files")).content_width(640).content_height(480).child(&page).default_widget(&go).build();

    let form = Rc::new(Cell::new(0usize));
    let mut first: Option<gtk::ToggleButton> = None;
    for (i, (_, name, _)) in FORMS.iter().enumerate() {
        let button = gtk::ToggleButton::builder().label(tr(name)).active(i == 0).build();
        button.set_group(first.as_ref());
        first.get_or_insert(button.clone());
        button.connect_toggled(glib::clone!(#[strong] form, move |b| if b.is_active() { form.set(i) }));
        forms.append(&button);
    }

    let running: Rc<RefCell<Cancel>> = Rc::default();
    dialog.connect_closed(glib::clone!(#[strong] running, move |_| running.borrow().cancel()));
    // The list that is on screen: what is saved is what was shown.
    let ready: Rc<RefCell<Option<(Job, Rows)>>> = Rc::default();
    let refresh = Rc::new(glib::clone!(#[strong] job, #[strong] ready, #[strong] running, #[weak] details, #[weak] deep, #[weak] table, #[weak] sum, #[weak] go, move || {
        let mut job = job.as_ref().clone();
        if !details.is_active() {
            job.columns.clear();
        } else if deep.is_active() && !job.columns.contains(&Column::Folder) {
            job.columns.insert(0, Column::Folder);
        }
        let (inside, cancel) = (deep.is_active(), Cancel::default());
        running.replace(cancel.clone()).cancel();
        go.set_sensitive(false);
        glib::spawn_future_local(glib::clone!(#[strong] ready, async move {
            let (work, stop) = (job.clone(), cancel.clone());
            let Ok((all, rows)) = gio::spawn_blocking(move || {
                let all = work.gather(inside, &stop);
                let rows: Vec<_> = all.iter().take(SHOWN).map(|e| work.row(e, false)).collect();
                (all, rows)
            }).await else { return };
            if cancel.is_cancelled() {
                return;
            }
            while let Some(old) = table.first_child() {
                table.remove(&old);
            }
            for (y, row) in std::iter::once(job.head().iter().map(|h| h.to_string()).collect()).chain(rows).enumerate() {
                for (x, cell) in row.iter().enumerate() {
                    let class = if y == 0 { "heading" } else if x == 0 { "list-name" } else { "soft" };
                    table.attach(&gtk::Label::builder().label(cell).xalign(0.0).max_width_chars(34).ellipsize(pango::EllipsizeMode::Middle).css_classes([class]).build(), x as i32, y as i32, 1, 1);
                }
            }
            let more = all.len().saturating_sub(SHOWN);
            if more > 0 {
                table.attach(&gtk::Label::builder().label(t!("and {more} more", more = lang::number(more as u64))).xalign(0.0).css_classes(["soft", "caption"]).build(), 0, SHOWN as i32 + 1, 1, 1);
            }
            sum.set_label(&tn!("{n} line", "{n} lines", n = all.len()));
            go.set_sensitive(!all.is_empty());
            ready.replace(Some((job, Arc::new(all))));
        }));
    }));
    for check in [&details, &deep] {
        check.connect_toggled(glib::clone!(#[strong] refresh, move |_| refresh()));
    }
    refresh();

    let folder = here.folder().map(Path::to_owned);
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        let (kind, _, ending) = FORMS[form.get()];
        let Some((job, all)) = ready.borrow().clone() else { return };
        let title = title.clone();
        let ask = gtk::FileDialog::builder().title(t!("Save list of files")).initial_name(format!("{}.{ending}", title.replace('/', "-"))).modal(true).build();
        if let Some(dir) = folder.as_ref().filter(|d| text::may_write(d)) {
            ask.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
        glib::spawn_future_local(glib::clone!(#[weak] window, #[weak] dialog, async move {
            let Ok(chosen) = ask.save_future(Some(&window)).await else { return };
            dialog.close();
            let Some(to) = chosen.path() else { return window.toast(t!("Files can only be saved in folders of this computer")) };
            finish(&window, job, all, kind, title, to).await;
        }));
    }));
    dialog.present(Some(window));
    go.grab_focus();
}

async fn finish(window: &Window, job: Job, all: Rows, form: Form, title: String, to: PathBuf) {
    let name = ops::name_of(&to).to_string_lossy().into_owned();
    let done = gio::spawn_blocking(move || {
        // A spreadsheet can add up bytes, and nobody can add up "1.5 KB".
        let rows: Vec<_> = all.iter().map(|e| job.row(e, form == Form::Csv)).collect();
        save(&to, &listing::write(form, &title, &job.head(), &rows))
    }).await;
    match done {
        Ok(Ok(steps)) => transfers::told(window, &t!("Saved “{name}”", name), Undo { label: t!("Save “{name}”", name), steps }),
        Ok(Err(e)) => window.toast(&t!("The list was not saved: {why}", why = ops::explain(&e))),
        Err(_) => window.toast(t!("The list was not saved")),
    }
}

/// The whole folder with everything in it, without the dialogs: for the script.
#[cfg(debug_assertions)]
pub fn save_now(window: &Window, to: PathBuf) {
    let mut job = Job::of(window);
    job.columns.insert(0, Column::Folder);
    let form = FORMS.iter().find(|f| to.extension().is_some_and(|e| e == f.2)).map_or(Form::Text, |f| f.0);
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let work = job.clone();
        let Ok(all) = gio::spawn_blocking(move || work.gather(true, &Cancel::default())).await else { return };
        finish(&window, job, Arc::new(all), form, t!("List").into(), to).await;
    }));
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_list_lands_in_one_piece() {
        let t = tempfile::tempdir().unwrap();
        let to = t.path().join("list.txt");
        assert_eq!(super::save(&to, "one").unwrap(), [super::Step::Made(to.clone())]);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "one");
        assert!(super::save(&t.path().join("no/list.txt"), "x").is_err());
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 1);
    }
}
