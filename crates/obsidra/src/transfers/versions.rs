//! What a file or folder was like before: a page to look at the versions, compare them and bring one back.

use obsidra_core::t;
use super::parts::{date, icon_button};
use super::{told, toast, what};
use crate::preview::Viewer;
use crate::tools::start_job;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::ops::Undo;
use obsidra_core::versions::{self, Found, From, Version};
use obsidra_core::{Cancel, Location, format, git, list};
use std::path::{Path, PathBuf};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

/// Pages of more would open slowly.
const AT_ONCE: usize = 40;

pub fn possible(window: &Window) -> bool {
    let pane = window.pane();
    pane.on_disk() && !pane.is_admin() && match pane.one_selected() {
        Some(e) => !e.is_link && !e.broken,
        None => pane.selected_count() == 0 && pane.location().folder().is_some(),
    }
}

pub fn show(window: &Window) {
    let Some(path) = super::here_or_selected(window).pop() else { return };
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let one = path.clone();
        let found = gio::spawn_blocking(move || versions::find(&one, &Cancel::default())).await.unwrap_or_default();
        if found.versions.is_empty() && found.closed.is_none() {
            return toast(&window, &t!("There are no earlier versions of {what}", what = what(&[path])), None);
        }
        super::properties::show_versions(&window, path, found);
    }));
}

/// Where versions out of git are looked at; gone with the page.
struct Private(PathBuf);

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn private() -> Private {
    thread_local!(static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
    Private(glib::user_runtime_dir().join("obsidra/versions").join(format!("{}-{}", std::process::id(), NEXT.replace(NEXT.get() + 1))))
}

struct Page {
    window: glib::WeakRef<Window>,
    dialog: glib::WeakRef<adw::Dialog>,
    path: PathBuf,
    is_dir: bool,
    private: Rc<Private>,
}

pub fn page(window: &Window, dialog: &adw::Dialog, path: &Path, found: Found) -> adw::PreferencesPage {
    // Versions of a folder come from snapshots alone, and those have no size.
    let is_dir = found.versions.first().is_some_and(|v| v.size.is_none() && matches!(v.from, From::Snapshot { .. }));
    let me = Rc::new(Page { window: window.downgrade(), dialog: dialog.downgrade(), path: path.into(), is_dir, private: Rc::new(private()) });
    let page = adw::PreferencesPage::new();
    if !found.versions.is_empty() {
        let group = adw::PreferencesGroup::builder().description(t!("What you bring back takes the place of what is there now, which goes to the trash. You can undo it.")).build();
        let mut all = found.versions.into_iter();
        for version in all.by_ref().take(AT_ONCE) {
            group.add(&me.row(version));
        }
        let rest: Vec<_> = all.collect();
        if !rest.is_empty() {
            let more = adw::ActionRow::builder().title(t!("Show older versions")).activatable(true).build();
            let rest = std::cell::RefCell::new(rest.into_iter());
            more.connect_activated(glib::clone!(#[strong] me, #[weak] group, move |more| {
                group.remove(more);
                let mut rest = rest.borrow_mut();
                for version in rest.by_ref().take(AT_ONCE) {
                    group.add(&me.row(version));
                }
                if rest.len() > 0 {
                    group.add(more);
                }
            }));
            group.add(&more);
        }
        page.add(&group);
    }
    if let Some(closed) = found.closed {
        let group = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title(t!("Some snapshots are closed to you")).subtitle(t!("Only the administrator can read them. Open their folder to look there by hand.")).build();
        let open = gtk::Button::builder().label(t!("Open as administrator")).css_classes(["pill-small"]).valign(gtk::Align::Center).build();
        open.connect_clicked(glib::clone!(#[strong] me, move |_| {
            let Some(window) = me.window.upgrade() else { return };
            me.close();
            window.pane().navigate_as_admin(&closed);
        }));
        row.add_suffix(&open);
        group.add(&row);
        page.add(&group);
    }
    page
}

impl Page {
    fn row(self: &Rc<Self>, version: Version) -> adw::ActionRow {
        let me = self;
        let version = Rc::new(version);
        let about = match &version.from {
            From::Git { who, subject, .. } => format!("{subject} \u{b7} {who}"),
            From::Snapshot { taken, .. } => match (taken, version.size) {
                (_, None) => t!("Snapshot").into(),
                (Some(taken), Some(size)) => t!("{size} · snapshot of {when}", size = format::size(size), when = date(*taken)),
                (None, Some(size)) => t!("{size} · snapshot", size = format::size(size)),
            },
        };
        let when = date(version.when);
        let row = adw::ActionRow::builder().title(&when).subtitle(glib::markup_escape_text(&about)).subtitle_lines(2).activatable(true).tooltip_text(if me.is_dir { t!("Open this version") } else { t!("Look at this version") }).build();
        row.connect_activated(glib::clone!(#[strong] me, #[strong] version, move |_| me.look(&version, false)));
        if !me.is_dir {
            let compare = icon_button("obsidra-compare-files-symbolic", &t!("Compare the version of {when} with now", when));
            compare.connect_clicked(glib::clone!(#[strong] me, #[strong] version, move |_| me.look(&version, true)));
            row.add_suffix(&compare);
        }
        let copy = icon_button("obsidra-duplicate-symbolic", &t!("Bring back the version of {when} as a copy", when));
        copy.connect_clicked(glib::clone!(#[strong] me, #[strong] version, move |_| me.bring(&version, true)));
        row.add_suffix(&copy);
        let back = gtk::Button::builder().label(t!("Bring back")).css_classes(["pill-small"]).tooltip_text(t!("Put the version of {when} in the place of the one now", when)).valign(gtk::Align::Center).build();
        back.connect_clicked(glib::clone!(#[strong] me, #[strong] version, move |_| me.bring(&version, false)));
        row.add_suffix(&back);
        row
    }

    fn close(&self) {
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.close();
        }
    }

    fn look(&self, version: &Version, compare: bool) {
        let (Some(window), Some(dialog)) = (self.window.upgrade(), self.dialog.upgrade()) else { return };
        if self.is_dir && let From::Snapshot { path, .. } = &version.from {
            self.close();
            return window.open_tab(&Location::Path(path.clone()));
        }
        look_at(&dialog, self.path.clone(), self.private.clone(), version.clone(), date(version.when), compare);
    }

    fn bring(&self, version: &Version, copy: bool) {
        let Some(window) = self.window.upgrade() else { return };
        self.close();
        let stamp = |t: Option<glib::DateTime>| t.and_then(|t| t.format("%Y-%m-%d %H.%M").ok()).map_or_else(|| t!("earlier").into(), String::from);
        let mark = if copy { stamp(glib::DateTime::from_unix_local(version.when).ok()) } else { t!("replaced").into() };
        let (version, path, name) = (version.clone(), self.path.clone(), what(std::slice::from_ref(&self.path)));
        let label = t!("Bring back {name}", name);
        let places = path.parent().unwrap_or(&path).display().to_string();
        if copy {
            let work = move |c: &_| version.beside(&path, &mark, c);
            return start_job(&window, label.clone(), places, work, move |window, done| match done {
                Ok(made) => super::remember(window, Undo { label, steps: vec![obsidra_core::ops::Step::Made(made)] }),
                Err(e) => crate::tools::job_failed(window, t!("This version was not brought back"), &e),
            });
        }
        let work = move |c: &_| version.back(&path, &mark, c);
        start_job(&window, label.clone(), places, work, move |window, done| match done {
            Ok((steps, None)) => told(window, &t!("The earlier version of {name} is back", name), Undo { label, steps }),
            Ok((_, Some(kept))) => told(window, &t!("The earlier version is back. The one before is kept as {what}.", what = what(&[kept])), Undo { label, steps: vec![] }),
            Err(e) => crate::tools::job_failed(window, t!("This version was not brought back"), &e),
        });
    }
}

/// The changes of a file since the last commit, like those between two versions.
pub fn show_changes(window: &Window, path: PathBuf) {
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let one = path.clone();
        match gio::spawn_blocking(move || git::last(&one)).await.ok().flatten() {
            Some((root, blob)) => {
                let version = Version { when: 0, size: None, from: From::Git { root, blob, who: String::new(), subject: String::new() } };
                look_at(&window, path, Rc::new(private()), version, t!("Last commit").into(), true);
            }
            None => window.toast(t!("This file is not in a commit yet")),
        }
    }));
}

/// Shows a version, or what became of it.
fn look_at(on: &impl IsA<gtk::Widget>, path: PathBuf, private: Rc<Private>, version: Version, when: String, compare: bool) {
    let viewer = Viewer::new(false);
    let header = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(&if compare { t!("{when} and now", when) } else { when.clone() }, &path.file_name().unwrap_or_default().to_string_lossy())).build();
    if compare {
        for (icon, name, by) in [("go-previous-symbolic", t!("Previous difference"), -1), ("go-next-symbolic", t!("Next difference"), 1)] {
            let button = icon_button(icon, name);
            button.connect_clicked(glib::clone!(#[weak] viewer, move |_| _ = viewer.turn(by)));
            header.pack_start(&button);
        }
    }
    let content = adw::ToolbarView::builder().content(&viewer.widget).build();
    content.add_top_bar(&header);
    let look = adw::Dialog::builder().title(t!("Earlier version")).content_width(900).content_height(680).child(&content).build();
    let stop = Cancel::default();
    // The old file lives in there for as long as it is looked at.
    let held = Cell::new(Some(private.clone()));
    look.connect_closed(glib::clone!(#[strong] viewer, #[strong] stop, move |_| {
        stop.cancel();
        held.take();
        viewer.show(None);
    }));
    look.present(Some(on));
    glib::spawn_future_local(async move {
        let dir = private.0.clone();
        let read = gio::spawn_blocking(move || {
            let file = version.file(path.file_name().unwrap_or_default(), &dir, &stop)?;
            let entry = |p: &Path| list::entry_for(p).map(Arc::new).ok_or_else(|| anyhow::anyhow!(t!("This version is no longer there.")));
            Ok::<_, anyhow::Error>((entry(&file)?, entry(&path)?))
        }).await;
        match read {
            Ok(Ok((then, now))) if compare => viewer.compare(then, now, [when, t!("Now").into()]),
            Ok(Ok((then, _))) => viewer.show(Some(then)),
            Ok(Err(e)) => content.set_content(Some(&trouble(&format!("{e:#}")))),
            Err(_) => content.set_content(Some(&trouble(t!("Obsidra ran into an unexpected problem.")))),
        }
        drop(private);
    });
}

fn trouble(why: &str) -> adw::StatusPage {
    adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title(t!("This version can't be shown")).description(glib::markup_escape_text(why)).css_classes(["compact"]).build()
}
