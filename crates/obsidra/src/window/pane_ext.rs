//! What the shell asks of a pane beyond moving around. A method of the same name on `Pane`
//! itself wins over the one here, so each of these can be deleted once the pane has its own.

use crate::pane::Pane;
use crate::settings::ViewMode;
use adw::prelude::*;
use adw::subclass::prelude::*;
use obsidra_core::{Entry, Location, sort::Sort};
use std::ffi::OsString;
use std::sync::Arc;

#[allow(dead_code)]
pub trait PaneExt {
    fn set_view(&self, view: ViewMode);
    fn set_sort(&self, sort: Sort);
    fn entry_count(&self) -> usize;
    fn select_names(&self, names: &[OsString]);
    fn focus_list(&self);
    /// Goes somewhere without adding a step to the history.
    fn replace(&self, to: &Location);
    /// Where Back leads.
    fn came_from(&self) -> Option<Location>;
    /// The rows as shown.
    fn shown(&self) -> Vec<Arc<Entry>>;
}

impl PaneExt for Pane {
    fn set_view(&self, _: ViewMode) {}

    fn set_sort(&self, _: Sort) {
        self.reload();
    }

    fn entry_count(&self) -> usize {
        self.imp().list.entries().len()
    }

    fn select_names(&self, names: &[OsString]) {
        let rows: Vec<u32> = self.imp().list.entries().iter().enumerate().filter(|(_, e)| names.contains(&e.name)).map(|(i, _)| i as u32).collect();
        self.select_rows(&rows);
    }

    fn focus_list(&self) {
        self.child_focus(gtk::DirectionType::TabForward);
    }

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
