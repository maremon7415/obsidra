//! What the shell asks of a pane beyond moving around.

use crate::pane::Pane;
use adw::prelude::*;
use adw::subclass::prelude::*;
use obsidra_core::{Entry, Location};
use std::sync::Arc;

pub trait PaneExt {
    /// Goes somewhere without adding a step to the history.
    fn replace(&self, to: &Location);
    /// Where Back leads.
    fn came_from(&self) -> Option<Location>;
    /// The rows as shown.
    fn shown(&self) -> Vec<Arc<Entry>>;
}

impl PaneExt for Pane {
    fn replace(&self, to: &Location) {
        self.imp().at.replace(to.clone());
        self.emit_by_name::<()>("location-changed", &[]);
        self.reload();
    }

    fn came_from(&self) -> Option<Location> {
        self.imp().back.borrow().last().cloned()
    }

    fn shown(&self) -> Vec<Arc<Entry>> {
        self.imp().list.entries().clone()
    }
}
