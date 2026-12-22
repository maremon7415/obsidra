//! For kinds without a reader of their own: what the quick look shows.

use super::{Frame, Reader};
use crate::preview::Viewer;
use adw::prelude::*;
use obsidra_core::Entry;
use std::rc::Rc;
use std::sync::Arc;

struct Glance(Rc<Viewer>);

pub fn make(_: &Rc<Frame>, entry: &Arc<Entry>) -> Rc<dyn Reader> {
    let viewer = Viewer::new(true);
    viewer.show(Some(entry.clone()));
    Rc::new(Glance(viewer))
}

impl Reader for Glance {
    fn widget(&self) -> gtk::Widget {
        self.0.widget.clone().upcast()
    }

    fn changed(&self) {
        self.0.again();
    }

    fn leave(&self) {
        self.0.show(None);
    }
}
