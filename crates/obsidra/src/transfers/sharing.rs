//! The page on which a folder is shared with the computers of the network, through Samba.

use obsidra_core::{lang::tr, mark, t};
use super::parts::{icon_button, label};
use super::toast;
use crate::cloud::windows;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::smb::{self, Folder};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const MISSING: &str = mark!("Install Samba to share folders with Windows, macOS and other computers in this network. Everything else works without it.");

// The folders that carry the mark in the file list.
thread_local!(static KNOWN: RefCell<Vec<Folder>> = const { RefCell::new(vec![]) });

pub fn is_shared(path: &Path) -> bool {
    KNOWN.with_borrow(|k| k.iter().any(|f| f.path == path))
}

/// Asks Samba once, after the first window is up.
pub fn begin() {
    thread_local!(static ASKED: Cell<bool> = const { Cell::new(false) });
    if !ASKED.replace(true) {
        glib::spawn_future_local(refresh());
    }
}

/// None when Samba is not there.
async fn refresh() -> Result<Option<Vec<Folder>>, String> {
    let found = run(smb::list).await?;
    let now = found.clone().unwrap_or_default();
    if KNOWN.replace(now.clone()) != now {
        windows().flat_map(|w| w.panes()).for_each(|p| p.redraw());
    }
    Ok(found)
}

async fn run<T: Send + 'static>(work: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Result<T, String> {
    gio::spawn_blocking(work).await.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem.")))).map_err(|e| format!("{e:#}"))
}

struct Page {
    path: PathBuf,
    on: adw::SwitchRow,
    name: adw::EntryRow,
    write: adw::SwitchRow,
    guests: adw::SwitchRow,
    more: adw::PreferencesGroup,
    reach: adw::PreferencesGroup,
    links: [gtk::Label; 2],
    warning: gtk::Label,
    problem: gtk::Label,
    /// What Samba has now.
    now: RefCell<Option<Folder>>,
    /// The rows are being set to what is, not by the person.
    quiet: Cell<bool>,
}

pub fn page(window: &Window, path: &Path) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let first = adw::PreferencesGroup::new();
    let on = adw::SwitchRow::builder().title(t!("Share this folder")).subtitle(t!("Computers in this network can open it")).sensitive(false).build();
    first.add(&on);
    let problem = label("", &["ops-verdict", "ops-problem"]);
    problem.set_visible(false);
    problem.set_wrap(true);
    problem.set_ellipsize(gtk::pango::EllipsizeMode::None);
    first.add(&problem);
    page.add(&first);

    let more = adw::PreferencesGroup::builder().visible(false).build();
    let name = adw::EntryRow::builder().title(t!("Name in the network")).show_apply_button(true).build();
    let write = adw::SwitchRow::builder().title(t!("Others can change files")).subtitle(t!("Add, change and delete. When off, they can only read.")).build();
    let guests = adw::SwitchRow::builder().title(t!("Open to everyone")).subtitle(t!("When off, people sign in with a Samba name and password of this computer")).build();
    more.add(&name);
    more.add(&write);
    more.add(&guests);
    page.add(&more);

    let reach = adw::PreferencesGroup::builder().title(t!("How others find it")).visible(false).build();
    let links = [("Windows", t!("Copy the address for Windows")), ("macOS and Linux", t!("Copy the address for macOS and Linux"))].map(|(title, hint)| {
        let row = super::properties::line(title, "");
        let value = label("", &["soft"]);
        value.set_selectable(true);
        value.set_can_focus(false);
        row.add_suffix(&value);
        let copy = icon_button("edit-copy-symbolic", hint);
        copy.connect_clicked(glib::clone!(#[weak] value, move |b| b.clipboard().set_text(&value.label())));
        row.add_suffix(&copy);
        reach.add(&row);
        value
    });
    let warning = label("", &["ops-verdict", "soft"]);
    warning.set_wrap(true);
    warning.set_ellipsize(gtk::pango::EllipsizeMode::None);
    reach.add(&warning);
    page.add(&reach);

    let me = Rc::new(Page { path: path.to_path_buf(), on, name, write, guests, more, reach, links, warning, problem, now: RefCell::default(), quiet: Cell::new(true) });
    me.on.connect_active_notify(glib::clone!(#[weak] me, #[weak] window, move |_| me.changed(&window)));
    me.write.connect_active_notify(glib::clone!(#[weak] me, #[weak] window, move |_| me.changed(&window)));
    me.guests.connect_active_notify(glib::clone!(#[weak] me, #[weak] window, move |_| me.changed(&window)));
    me.name.connect_apply(glib::clone!(#[weak] me, #[weak] window, move |_| me.changed(&window)));
    glib::spawn_future_local(glib::clone!(#[strong] me, async move { me.show().await }));
    // The rows know it weakly; it lives as long as the page.
    page.connect_destroy(move |_| _ = &me);
    page
}

impl Page {
    /// Asks Samba and shows what it says.
    async fn show(&self) {
        let path = self.path.clone();
        let real = gio::spawn_blocking(move || path.canonicalize().unwrap_or(path)).await.unwrap_or_else(|_| self.path.clone());
        let all = match refresh().await {
            Ok(Some(all)) => all,
            Ok(None) => return self.on.set_subtitle(tr(MISSING)),
            Err(why) => return self.on.set_subtitle(&glib::markup_escape_text(&why)),
        };
        let mine = all.iter().find(|f| f.path == real).cloned();
        self.quiet.set(true);
        self.on.set_active(mine.is_some());
        self.on.set_sensitive(true);
        self.more.set_visible(mine.is_some());
        self.reach.set_visible(mine.is_some());
        let face = mine.clone().unwrap_or_else(|| Folder { name: smb::name_for(&real, &all), path: real.clone(), guests: false, writable: false });
        self.name.set_text(&face.name);
        self.write.set_active(face.writable);
        self.guests.set_active(face.guests);
        self.now.replace(mine.clone());
        self.quiet.set(false);
        let Some(mine) = mine else { return };
        let host = glib::host_name();
        self.links[0].set_label(&format!("\\\\{host}\\{}", mine.name));
        self.links[1].set_label(&format!("smb://{host}/{}", glib::Uri::escape_string(&mine.name, None, false)));
        let asked = mine.clone();
        let (running, closed) = gio::spawn_blocking(move || (smb::is_running(), asked.guests.then(|| smb::closed_to_others(&asked.path, asked.writable)).flatten())).await.unwrap_or((true, None));
        self.warning.set_label(&match closed {
            _ if !running => t!("The Samba service does not run on this computer, so nobody can open the folder yet.").into(),
            Some(folder) => t!("The permissions of “{folder}” do not let everyone in like this. You can change them on its Permissions page.", folder = folder.display()),
            None => String::new(),
        });
        self.warning.set_visible(!self.warning.label().is_empty());
    }

    /// Does what the rows say now.
    fn changed(self: &Rc<Self>, window: &Window) {
        if self.quiet.get() {
            return;
        }
        // One change at a time; the rows come back when it is done.
        self.quiet.set(true);
        self.on.set_sensitive(false);
        self.more.set_sensitive(false);
        let before = self.now.borrow().clone();
        let (me, window, path) = (self.clone(), window.clone(), self.path.clone());
        let wanted = self.on.is_active().then(|| Folder { name: self.name.text().trim().into(), path: PathBuf::new(), guests: self.guests.is_active(), writable: self.write.is_active() });
        glib::spawn_future_local(async move {
            let on = wanted.is_some();
            let done = run(move || {
                if let Some(folder) = &wanted {
                    smb::share(&Folder { path: path.canonicalize()?, ..folder.clone() })?;
                }
                // With a new name the old one goes, after the new one works.
                match before {
                    Some(old) if wanted.is_none_or(|w| !w.name.eq_ignore_ascii_case(&old.name)) => smb::unshare(&old.name),
                    _ => Ok(()),
                }
            }).await;
            me.problem.set_visible(done.is_err());
            match done {
                Err(why) => me.problem.set_label(&why),
                Ok(()) if !on => toast(&window, t!("The folder is no longer shared"), None),
                Ok(()) => {}
            }
            me.show().await;
            me.more.set_sensitive(true);
        });
    }
}
