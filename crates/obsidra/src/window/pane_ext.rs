//! What the shell asks of a pane beyond moving around.

use crate::pane::Pane;
use adw::subclass::prelude::*;
use obsidra_core::{Entry, Location};
use std::sync::Arc;

pub trait PaneExt {
    /// Where Back leads.
    fn came_from(&self) -> Option<Location>;
    /// The rows as shown.
    fn shown(&self) -> Vec<Arc<Entry>>;
}

impl PaneExt for Pane {
    fn came_from(&self) -> Option<Location> {
        self.root_pane().imp().back.borrow().last().cloned()
    }

    fn shown(&self) -> Vec<Arc<Entry>> {
        self.imp().list.entries().clone()
    }
}
