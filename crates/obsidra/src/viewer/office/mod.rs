//! Office documents, sheets and slides, books, web pages and Markdown, drawn by ourselves.

#![allow(clippy::type_complexity)]

mod book;
mod chart;
mod draw;
mod fonts;
mod gallery;
pub mod pages;
mod plane;
mod setter;
pub mod sheet;
mod slides;

use obsidra_core::t;
use super::{Frame, Group, Kind, Reader};
use gtk::prelude::*;
use serde::{Deserialize, Serialize};
use obsidra_core::doc;
use setter::Tone;
use std::path::Path;
use std::rc::{Rc, Weak};

pub const KINDS: &[Kind] = &[Kind {
    group: Group::Documents,
    ends: obsidra_core::doc::DOCUMENTS,
    mimes: &["application/vnd.openxmlformats-officedocument.wordprocessingml.document", "application/vnd.oasis.opendocument.text", "application/msword", "application/msword-template", "application/rtf", "application/epub+zip", "text/html", "text/markdown"],
    make: pages::make,
}, Kind {
    group: Group::Documents,
    ends: obsidra_core::doc::SHEETS,
    mimes: &["application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "application/vnd.ms-excel", "application/vnd.oasis.opendocument.spreadsheet", "text/csv", "text/tab-separated-values"],
    make: sheet::make,
}, Kind {
    group: Group::Documents,
    ends: obsidra_core::doc::DECKS,
    mimes: &["application/vnd.openxmlformats-officedocument.presentationml.presentation", "application/vnd.ms-powerpoint", "application/vnd.oasis.opendocument.presentation"],
    make: slides::make,
}];

/// How the user likes to read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shown {
    /// Office documents as one column instead of pages. Books and web pages always start that way.
    pub column: bool,
    /// The paper of the column; None follows the light or dark of the app.
    pub tone: Option<Tone>,
    /// The headings beside the text.
    pub contents: bool,
}

impl Default for Shown {
    fn default() -> Self {
        Shown { column: false, tone: None, contents: true }
    }
}

/// For what can only be read here: a word at the bottom that leads to a program that can change it.
pub fn elsewhere() -> Vec<gtk::Widget> {
    vec![gtk::Button::builder().label(t!("Open in another app")).action_name("view.outside").css_classes(["flat", "elsewhere"]).valign(gtk::Align::Center).build().upcast()]
}

/// Says why there is nothing to see: in the window's own way, or in place of the document in a quick look.
pub fn fail(frame: Option<Rc<Frame>>, stage: &gtk::Stack, what: &str, why: doc::Trouble) {
    if let Some(frame) = frame {
        return frame.fail(what, &why.to_string());
    }
    let label = gtk::Label::builder().label(why.to_string()).wrap(true).justify(gtk::Justification::Center).max_width_chars(40).css_classes(["soft", "nothing"]).build();
    stage.add_named(&label, Some("nothing"));
    stage.set_visible_child(&label);
}

fn among(path: &Path, kinds: &[&str]) -> bool {
    path.extension().is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// Whether there is a reader for a name.
pub fn knows(path: &Path) -> bool {
    [doc::DOCUMENTS, doc::SHEETS, doc::DECKS].iter().any(|k| among(path, k))
}

/// The document without a window of its own, for the quick look, and what goes on by pages, slides or sheets.
/// It lives as long as its widget has a place.
pub fn glance(path: &Path) -> (gtk::Widget, Rc<dyn Fn(i32)>) {
    let path_of = path.to_path_buf();
    let (reader, turn): (Rc<dyn Reader>, Rc<dyn Fn(i32)>) = if among(path, doc::DECKS) {
        let slides = slides::Slides::new(Weak::new(), path_of);
        let weak = Rc::downgrade(&slides);
        (slides, Rc::new(move |by| if let Some(s) = weak.upgrade() { s.by(by as i64) }))
    } else if among(path, doc::SHEETS) {
        let sheets = sheet::Sheets::new(Weak::new(), path_of);
        let weak = Rc::downgrade(&sheets);
        (sheets, Rc::new(move |by| if let Some(s) = weak.upgrade() { s.turn(by) }))
    } else {
        let pages = pages::Pages::new(Weak::new(), path_of);
        let weak = Rc::downgrade(&pages);
        (pages, Rc::new(move |by| if let Some(p) = weak.upgrade() { p.turn(by) }))
    };
    (hold(reader), turn)
}

/// The widget of a reader without a window, which lives as long as its widget has a place.
pub fn hold(reader: Rc<dyn Reader>) -> gtk::Widget {
    let widget = reader.widget();
    // The keys belong to the list of files.
    widget.set_focusable(false);
    widget.set_can_focus(false);
    let hold = std::cell::RefCell::new(Some(reader));
    widget.connect_parent_notify(move |w| if w.parent().is_none() { hold.take(); });
    widget
}

/// The first page, slide or cells, for a thumbnail. Runs in a process of its own.
pub fn first(path: &Path, px: i32) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    if among(path, doc::DECKS) {
        slides::first_slide(path, px)
    } else if among(path, doc::SHEETS) {
        sheet::first_cells(path, px)
    } else {
        pages::first_page(path, px)
    }
}

/// Files whose first page says more than an icon. Books have covers, and text is drawn as text.
pub fn has_page(ext: &str) -> bool {
    [doc::DOCUMENTS, doc::SHEETS, doc::DECKS].iter().any(|k| k.contains(&ext)) && !matches!(ext, "epub" | "md" | "markdown" | "mkd" | "html" | "htm" | "xhtml" | "csv" | "tsv" | "tab")
}
