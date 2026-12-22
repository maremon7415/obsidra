//! Office documents, sheets and slides, books, web pages and Markdown, drawn by ourselves.

mod book;
mod chart;
mod draw;
mod fonts;
mod gallery;
mod pages;
mod plane;
mod setter;
mod sheet;
mod slides;

use super::{Group, Kind};
use gtk::prelude::*;
use serde::{Deserialize, Serialize};
use setter::Tone;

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
fn elsewhere() -> Vec<gtk::Widget> {
    vec![gtk::Button::builder().label("Open in another app").action_name("view.outside").css_classes(["flat", "elsewhere"]).valign(gtk::Align::Center).build().upcast()]
}
