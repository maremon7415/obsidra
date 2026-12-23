//! The pictures of a document: read and decoded in the background when they come on the screen, and let go again.

use crate::thumbs::{self, Image};
use gtk::{gdk, gio, glib};
use obsidra_core::doc::Doc;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Longest edge that is decoded; pages show pictures smaller than that.
const EDGE: i32 = 2400;
const BUDGET: usize = 192 << 20;

enum State {
    Coming,
    Here(gdk::Texture, usize, Cell<u32>),
    Broken,
}

pub struct Gallery {
    doc: Arc<Doc>,
    have: RefCell<HashMap<u32, State>>,
    clock: Cell<u32>,
    came: Box<dyn Fn()>,
}

impl Gallery {
    /// `came` is called when a picture can be drawn.
    pub fn new(doc: Arc<Doc>, came: impl Fn() + 'static) -> Rc<Self> {
        Rc::new(Gallery { doc, have: RefCell::default(), clock: Cell::default(), came: Box::new(came) })
    }

    pub fn find(self: &Rc<Self>, id: u32) -> Option<gdk::Texture> {
        self.clock.set(self.clock.get().wrapping_add(1));
        match self.have.borrow().get(&id) {
            Some(State::Here(texture, _, used)) => {
                used.set(self.clock.get());
                return Some(texture.clone());
            }
            Some(_) => return None,
            None => {}
        }
        self.have.borrow_mut().insert(id, State::Coming);
        let doc = self.doc.clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = gallery)] self, async move {
            let image = gio::spawn_blocking(move || load(&doc, id).as_ref().and_then(thumbs::raw)).await.ok().flatten();
            gallery.keep(id, image);
            (gallery.came)();
        }));
        None
    }

    /// Whether anything is still on its way.
    pub fn waiting(&self) -> bool {
        self.have.borrow().values().any(|s| matches!(s, State::Coming))
    }

    fn keep(&self, id: u32, image: Option<Image>) {
        let mut have = self.have.borrow_mut();
        let Some(image) = image else {
            have.insert(id, State::Broken);
            return;
        };
        have.insert(id, State::Here(image.texture(), image.weight(), Cell::new(self.clock.get())));
        let mut all: Vec<(u32, u32, usize)> = have.iter().filter_map(|(id, s)| if let State::Here(_, size, used) = s { Some((used.get(), *id, *size)) } else { None }).collect();
        let mut sum: usize = all.iter().map(|a| a.2).sum();
        all.sort_unstable();
        // What a page is showing now is the youngest and stays.
        for (_, old, size) in all.iter().take(all.len().saturating_sub(12)) {
            if sum <= BUDGET {
                break;
            }
            have.remove(old);
            sum -= size;
        }
    }
}

pub fn load(doc: &Doc, id: u32) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    thumbs::from_bytes(&doc.picture_bytes(id)?, EDGE)
}
