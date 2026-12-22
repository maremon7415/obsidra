//! What the shell asks of a pane beyond moving around.

use crate::pane::Pane;
use adw::subclass::prelude::*;
use obsidra_core::Entry;
use std::sync::Arc;

pub trait PaneExt {
    /// The rows as shown.
    fn shown(&self) -> Vec<Arc<Entry>>;
}

impl PaneExt for Pane {
    fn shown(&self) -> Vec<Arc<Entry>> {
        self.imp().list.entries().clone()
    }
}
