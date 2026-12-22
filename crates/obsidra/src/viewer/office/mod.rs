//! Office documents, sheets and slides, books, web pages and Markdown, drawn by ourselves.

mod book;
mod chart;
mod draw;
mod fonts;
mod gallery;
mod pages;
mod plane;
mod setter;

use super::{Group, Kind};
use serde::{Deserialize, Serialize};
use setter::Tone;

pub const KINDS: &[Kind] = &[Kind {
    group: Group::Documents,
    ends: obsidra_core::doc::DOCUMENTS,
    mimes: &["application/vnd.openxmlformats-officedocument.wordprocessingml.document", "application/vnd.oasis.opendocument.text", "application/msword", "application/rtf", "application/epub+zip", "text/html", "text/markdown"],
    make: pages::make,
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
