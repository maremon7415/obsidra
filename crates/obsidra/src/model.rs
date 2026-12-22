//! A list model over plain Rust entries. GTK only asks for the rows on screen, and only
//! those become objects, so a folder of 100,000 files costs no more than one of 50.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use obsidra_core::Entry;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

mod item {
    use super::*;

    #[derive(Default)]
    pub struct FileItem {
        pub entry: OnceCell<Arc<Entry>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileItem {
        const NAME: &'static str = "ObsidraFileItem";
        type Type = super::FileItem;
    }

    impl ObjectImpl for FileItem {}
}

glib::wrapper! {
    pub struct FileItem(ObjectSubclass<item::FileItem>);
}

impl FileItem {
    fn new(entry: Arc<Entry>) -> Self {
        let item: Self = glib::Object::new();
        let _ = item.imp().entry.set(entry);
        item
    }

    pub fn entry(&self) -> &Arc<Entry> {
        self.imp().entry.get().expect("set in new")
    }
}

mod list {
    use super::*;

    #[derive(Default)]
    pub struct EntryList {
        pub entries: RefCell<Vec<Arc<Entry>>>,
        /// GTK expects the same object for a position for as long as it holds it.
        pub live: RefCell<HashMap<u32, glib::WeakRef<FileItem>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EntryList {
        const NAME: &'static str = "ObsidraEntryList";
        type Type = super::EntryList;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for EntryList {}

    impl ListModelImpl for EntryList {
        fn item_type(&self) -> glib::Type {
            FileItem::static_type()
        }

        fn n_items(&self) -> u32 {
            self.entries.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let mut live = self.live.borrow_mut();
            if let Some(item) = live.get(&position).and_then(|w| w.upgrade()) {
                return Some(item.upcast());
            }
            let item = FileItem::new(self.entries.borrow().get(position as usize)?.clone());
            if live.len() > 4096 {
                live.retain(|_, w| w.upgrade().is_some());
            }
            live.insert(position, item.downgrade());
            Some(item.upcast())
        }
    }
}

glib::wrapper! {
    pub struct EntryList(ObjectSubclass<list::EntryList>) @implements gio::ListModel;
}

impl Default for EntryList {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl EntryList {
    /// Swaps in a new, already sorted listing. Rows that are the same at the start and the end are
    /// left alone, so one new file is one new row and the scroll position stays put.
    pub fn replace(&self, new: Vec<Arc<Entry>>) {
        let (start, removed, added) = {
            let old = self.imp().entries.borrow();
            let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            let tail = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
            (start, old.len() - start - tail, new.len() - start - tail)
        };
        self.imp().entries.replace(new);
        if removed == 0 && added == 0 {
            return;
        }
        self.imp().live.borrow_mut().retain(|&at, w| (at as usize) < start && w.upgrade().is_some());
        // Items past the change get new objects on the next request.
        self.items_changed(start as u32, removed as u32, added as u32);
    }

    pub fn entries(&self) -> std::cell::Ref<'_, Vec<Arc<Entry>>> {
        self.imp().entries.borrow()
    }
}
