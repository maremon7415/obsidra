//! What a pane shows when it has no rows to show.

use obsidra_core::{lang::tr, t, tn};
use super::Pane;
use crate::icons::{self, Icon};
use crate::settings::ViewMode;
use crate::window::Window;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;
use obsidra_core::search::How;
use obsidra_core::{Location, tags};
use std::path::{Path, PathBuf};

/// Why a place could not be read.
#[derive(Debug)]
pub struct Failure {
    icon: Icon,
    title: String,
    text: String,
    pub missing: bool,
    /// An archive that needs its password first.
    pub locked: bool,
    /// Root could look inside.
    denied: bool,
    /// The nearest folder above that still exists.
    pub parent: Option<PathBuf>,
}

impl Failure {
    /// Runs on the worker: it looks at the disk.
    pub fn new(at: &Location, error: &anyhow::Error) -> Self {
        let kind = error.downcast_ref::<std::io::Error>().map(|e| e.kind());
        let parent = at.folder().and_then(|p| p.ancestors().skip(1).find(|a| a.is_dir())).map(Path::to_owned);
        let locked = error.is::<obsidra_core::archive::Locked>();
        let (icon, title, text) = match kind {
            // What is wrong with the words is all there is to say.
            None if matches!(at, Location::Search { .. }) => (Icon::Hollow, t!("This search can’t be done").into(), format!("{error:#}")),
            _ if locked => (Icon::Locked, t!("“{name}” is locked", name = at.title()), t!("Its password shows what is inside.").into()),
            Some(std::io::ErrorKind::PermissionDenied) => {
                (Icon::Locked, t!("You can’t look inside this folder").into(), t!("It belongs to someone else, or its permissions keep you out. Its owner can give you access.").into())
            }
            Some(std::io::ErrorKind::NotFound) => (Icon::Broken, t!("This folder is gone").into(), t!("It was moved, renamed or deleted, or the drive it is on is not connected.").into()),
            Some(std::io::ErrorKind::NotADirectory) => (Icon::Unknown, t!("This is not a folder").into(), t!("Open the folder it is in to get to it.").into()),
            _ => (Icon::Broken, t!("“{name}” can’t be opened", name = at.title()), format!("{error:#}")),
        };
        Failure { icon, title, text, missing: kind == Some(std::io::ErrorKind::NotFound), locked, denied: kind == Some(std::io::ErrorKind::PermissionDenied) && at.folder().is_some(), parent }
    }

    pub fn crash() -> Self {
        Failure { icon: Icon::Broken, title: t!("This place can’t be shown").into(), text: t!("Reading it failed unexpectedly. Try again.").into(), missing: false, locked: false, denied: false, parent: None }
    }

    pub fn helper(at: &Location, why: String) -> Self {
        Failure { icon: Icon::Locked, title: t!("“{name}” can’t be opened as administrator", name = at.title()), text: why, missing: false, locked: false, denied: true, parent: None }
    }
}

pub fn is_denied(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
}

type Press = Box<dyn Fn(&Pane)>;

impl Pane {
    pub(super) fn show_waiting(&self) {
        self.imp().stage.set_visible_child_name("waiting");
    }

    /// Picks between the rows and a message.
    pub(super) fn show_state(&self) {
        let imp = self.imp();
        if imp.strip.borrow().is_some() {
            return;
        }
        let empty = imp.list.n_items() == 0;
        if imp.failure.borrow().is_none() && !empty {
            return imp.stage.set_visible_child_name("list");
        }
        if imp.busy.get() {
            return;
        }
        // It scrolls in a low window, above the terminal for example.
        let message = self.message().map(|m| gtk::ScrolledWindow::builder().child(&m).hscrollbar_policy(gtk::PolicyType::Never).focusable(false).build());
        imp.state.set_child(message.as_ref());
        imp.stage.set_visible_child_name("state");
    }

    fn message(&self) -> Option<gtk::Widget> {
        let imp = self.imp();
        let mut buttons: Vec<(&str, bool, Press)> = vec![];
        let at = self.location();
        let (icon, title, text) = if let Some(f) = &*imp.failure.borrow() {
            if f.locked {
                buttons.push((t!("Enter password"), true, Box::new(|p| p.unlock())));
            } else if let (true, false, Some(dir)) = (f.denied, self.is_choosing(), at.folder().map(Path::to_owned)) {
                buttons.push((t!("Open as administrator"), true, Box::new(move |p| p.navigate_as_admin(&dir))));
            // Words with a mistake stay wrong however often they are tried.
            } else if f.missing || !matches!(at, Location::Search { .. }) {
                buttons.push((t!("Try again"), true, Box::new(|p| p.reload())));
            }
            if let Some(parent) = f.parent.clone() {
                buttons.push((t!("Go to the folder above"), false, Box::new(move |p| p.navigate(&Location::Path(parent.clone())))));
            }
            (f.icon, f.title.clone(), f.text.clone())
        } else if !imp.filter.borrow().is_empty() {
            buttons.push((t!("Clear the filter"), true, Box::new(|p| p.set_filter(""))));
            (Icon::Hollow, t!("No name here contains “{text}”", text = imp.filter.borrow()), t!("The filter only looks at this folder.").into())
        } else {
            match &at {
                Location::Home => return None,
                Location::Search { query, contents, root, how } => {
                    if !contents {
                        let deeper = Location::Search { root: root.clone(), query: query.clone(), contents: true, how: *how };
                        buttons.push((t!("Look inside files too"), true, Box::new(move |p| p.navigate(&deeper))));
                    }
                    if !how.everywhere {
                        let wider = Location::Search { root: root.clone(), query: query.clone(), contents: *contents, how: How { everywhere: true, ..*how } };
                        buttons.push((t!("Search everywhere"), *contents, Box::new(move |p| p.navigate(&wider))));
                    }
                    let text = if *contents { t!("No text file or document here has these words in it.") } else { t!("Try fewer letters, or search inside the files.") };
                    (Icon::Hollow, t!("Nothing found for “{query}”", query), text.into())
                }
                Location::Trash => (Icon::Hollow, t!("The trash is empty").into(), t!("Files you delete wait here until you empty it.").into()),
                Location::Tag(tag) => {
                    let name = if tags::TAGS.contains(&tag.as_str()) { tr(tag).to_lowercase() } else { format!("“{tag}”") };
                    (Icon::Hollow, t!("Nothing is tagged {name}", name), t!("Right-click a file and pick a colour to find it here.").into())
                }
                Location::Recent => (Icon::Hollow, t!("Nothing opened lately").into(), t!("Files you open show up here.").into()),
                Location::Path(_) if self.view() != ViewMode::Photos && let Some((title, text)) = self.window().and_then(|w| w.chooser()?.nothing(imp.all.borrow().iter().any(|e| !e.is_hidden()))) => (Icon::Hollow, title, text),
                Location::Path(_) | Location::Below(_) if self.view() == ViewMode::Photos => {
                    buttons.push((t!("Show all files"), true, Box::new(|p| p.set_view(ViewMode::Details))));
                    (Icon::Image, t!("No photos or videos here").into(), t!("This view shows pictures and films by the day they were taken.").into())
                }
                Location::Below(_) => (Icon::Hollow, t!("No files below here").into(), t!("Neither this folder nor any folder in it has files to show.").into()),
                Location::Archive { .. } => (Icon::Hollow, t!("Nothing in here").into(), t!("This part of the archive has no files.").into()),
                Location::Path(_) => {
                    let hidden = imp.all.borrow().len();
                    if hidden > 0 {
                        buttons.push((t!("Show hidden files"), true, Box::new(|p| p.act("toggle-hidden"))));
                        let what = tn!("{n} hidden file", "{n} hidden files", n = hidden);
                        (Icon::Hollow, t!("Only hidden files here").into(), t!("This folder holds {what}.", what))
                    } else {
                        if self.knows("new-folder") {
                            buttons.push((t!("New folder"), false, Box::new(|p| p.act("new-folder"))));
                        }
                        if crate::clipboard::can_paste() {
                            buttons.push((t!("Paste here"), false, Box::new(|p| p.act("paste"))));
                        }
                        (Icon::Hollow, t!("Nothing here yet").into(), t!("Drop files in, or start something new.").into())
                    }
                }
            }
        };
        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).halign(gtk::Align::Center).css_classes(["pane-state"]).build();
        // A column has room for the words, not for the rest.
        let column = imp.host.upgrade().is_some();
        if column {
            buttons.clear();
        }
        let big = if column { 48 } else if matches!(icon, Icon::Hollow | Icon::Unknown | Icon::Image) { 128 } else { 64 };
        let art = icons::texture(icon, big * self.scale_factor(), &self.accent(), adw::StyleManager::default().is_dark());
        let art = gtk::Image::builder().paintable(&art).pixel_size(big).accessible_role(gtk::AccessibleRole::Presentation).build();
        page.append(&art);
        page.append(&gtk::Label::builder().label(title).css_classes([if column { "heading" } else { "title-3" }]).wrap(true).justify(gtk::Justification::Center).build());
        page.append(&gtk::Label::builder().label(text).css_classes(["soft"]).wrap(true).max_width_chars(46).justify(gtk::Justification::Center).build());
        if !buttons.is_empty() {
            let row = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).css_classes(["pane-state-buttons"]).build();
            for (label, main, press) in buttons {
                let button = gtk::Button::with_label(label);
                button.add_css_class("pill");
                if main {
                    button.add_css_class("suggested-action");
                }
                button.connect_clicked(glib::clone!(
                    #[weak(rename_to = pane)]
                    self,
                    move |_| press(&pane)
                ));
                row.append(&button);
            }
            page.append(&row);
        }
        Some(page.upcast())
    }

    pub(super) fn act(&self, name: &str) {
        let _ = self.activate_action(&format!("win.{name}"), None);
    }

    pub(super) fn knows(&self, name: &str) -> bool {
        self.root().and_downcast::<Window>().is_some_and(|w| w.lookup_action(name).is_some())
    }
}

/// Rows to come, for places that take a while.
pub fn skeleton() -> gtk::Widget {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["bones"]).build();
    // An endless animation keeps the whole window awake, seen or not.
    page.connect_map(|page| page.add_css_class("alive"));
    page.connect_unmap(|page| page.remove_css_class("alive"));
    page.update_property(&[gtk::accessible::Property::Label(t!("Loading"))]);
    for width in [180, 260, 140, 220, 300, 170, 240, 130, 200, 280] {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&gtk::Box::builder().width_request(24).height_request(22).css_classes(["bone"]).build());
        for (w, end) in [(width, false), (90, true), (54, false)] {
            let bar = gtk::Box::builder().width_request(w).height_request(10).valign(gtk::Align::Center).css_classes(["bone"]).build();
            if end {
                bar.set_hexpand(true);
                bar.set_halign(gtk::Align::End);
            }
            row.append(&bar);
        }
        page.append(&row);
    }
    // Cut off at the edges: it must not keep a pane from getting narrow.
    gtk::ScrolledWindow::builder().child(&page).hscrollbar_policy(gtk::PolicyType::External).vscrollbar_policy(gtk::PolicyType::External).can_target(false).build().upcast()
}
