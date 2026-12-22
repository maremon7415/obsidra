//! A list model over plain Rust entries. GTK only asks for the rows on screen, and only
//! those become objects, so a folder of 100,000 files costs no more than one of 50.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use obsidra_core::Entry;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

mod item {
    use super::*;

    #[derive(Default)]
    pub struct FileItem {
        pub entry: RefCell<Option<Arc<Entry>>>,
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
        item.imp().entry.replace(Some(entry));
        item
    }

    pub fn entry(&self) -> Arc<Entry> {
        self.imp().entry.borrow().clone().expect("set in new")
    }
}

mod list {
    use super::*;

    #[derive(Default)]
    pub struct EntryList {
        pub entries: RefCell<Vec<Arc<Entry>>>,
        /// GTK expects the same object for a position for as long as it holds it.
        pub live: RefCell<HashMap<u32, glib::WeakRef<FileItem>>>,
        /// The list is its own selection: GtkMultiSelection makes an object of every selected
        /// row and walks all rows on a change, half a second for 100,000 files.
        pub picked: RefCell<Option<gtk::Bitset>>,
    }

    impl EntryList {
        pub fn picked(&self) -> gtk::Bitset {
            self.picked.borrow_mut().get_or_insert_with(gtk::Bitset::new_empty).clone()
        }

        pub fn all(&self) -> gtk::Bitset {
            gtk::Bitset::new_range(0, self.entries.borrow().len() as u32)
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EntryList {
        const NAME: &'static str = "ObsidraEntryList";
        type Type = super::EntryList;
        type Interfaces = (gio::ListModel, gtk::SelectionModel);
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

mod selection {
    use super::list::EntryList;
    use super::*;

    // Everything comes down to `set_selection`: a new state for the rows in a mask.
    impl SelectionModelImpl for EntryList {
        fn selection_in_range(&self, _: u32, _: u32) -> gtk::Bitset {
            self.picked().copy()
        }

        fn is_selected(&self, at: u32) -> bool {
            self.picked().contains(at)
        }

        fn select_all(&self) -> bool {
            let all = self.all();
            self.set_selection(&all, &all)
        }

        fn unselect_all(&self) -> bool {
            self.set_selection(&gtk::Bitset::new_empty(), &self.all())
        }

        fn select_item(&self, at: u32, alone: bool) -> bool {
            self.select_range(at, 1, alone)
        }

        fn select_range(&self, at: u32, n: u32, alone: bool) -> bool {
            let rows = gtk::Bitset::new_range(at, n);
            self.set_selection(&rows, &if alone { self.all() } else { rows.copy() })
        }

        fn unselect_item(&self, at: u32) -> bool {
            self.unselect_range(at, 1)
        }

        fn unselect_range(&self, at: u32, n: u32) -> bool {
            self.set_selection(&gtk::Bitset::new_empty(), &gtk::Bitset::new_range(at, n))
        }

        fn set_selection(&self, selected: &gtk::Bitset, mask: &gtk::Bitset) -> bool {
            let new = selected.copy();
            new.intersect(mask);
            new.intersect(&self.all());
            let rest = self.picked();
            let changed = rest.copy();
            rest.subtract(mask);
            new.union(&rest);
            changed.difference(&new);
            self.picked.replace(Some(new));
            if !changed.is_empty() {
                self.obj().selection_changed(changed.minimum(), changed.maximum() - changed.minimum() + 1);
            }
            true
        }
    }
}

glib::wrapper! {
    pub struct EntryList(ObjectSubclass<list::EntryList>) @implements gio::ListModel, gtk::SelectionModel;
}

impl Default for EntryList {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// `removed` rows at `at` became `added` rows; `at` counts in the new listing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edit {
    pub at: usize,
    pub removed: usize,
    pub added: usize,
}

fn same_file(a: &Entry, b: &Entry) -> bool {
    a.name == b.name && (Arc::ptr_eq(&a.dir, &b.dir) || a.dir == b.dir)
}

/// The smallest changes from one sorted listing to another, so rows that stay keep their widget,
/// selection and place. A file that only changed its size or date is no edit at all.
pub fn diff(old: &[Arc<Entry>], new: &[Arc<Entry>]) -> Vec<Edit> {
    let start = old.iter().zip(new).take_while(|(a, b)| same_file(a, b)).count();
    let tail = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| same_file(a, b)).count();
    let (old, new) = (&old[start..old.len() - tail], &new[start..new.len() - tail]);
    let whole = vec![Edit { at: start, removed: old.len(), added: new.len() }];
    if old.is_empty() && new.is_empty() {
        return vec![];
    }
    if old.is_empty() || new.is_empty() {
        return whole;
    }
    let index = |l: &'_ [Arc<Entry>]| l.iter().map(|e| ((e.dir.clone(), e.name.clone()), e.clone())).collect::<HashMap<_, _>>();
    let (was, is) = (index(old), index(new));
    // Files that did not change keep their order; only new, gone and touched ones can break it.
    let loose = |e: &Arc<Entry>, other: &HashMap<_, Arc<Entry>>| other.get(&(e.dir.clone(), e.name.clone())) != Some(e);
    let (mut i, mut j, mut edits) = (0, 0, Vec::<Edit>::new());
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && same_file(&old[i], &new[j]) {
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let out = i < old.len() && (j == new.len() || loose(&old[i], &is));
        let came = !out && j < new.len() && (i == old.len() || loose(&new[j], &was));
        if !out && !came {
            return whole; // The order itself changed.
        }
        let at = start + j;
        match edits.last_mut() {
            Some(e) if e.at + e.added == at => (e.removed, e.added) = (e.removed + out as usize, e.added + came as usize),
            _ => edits.push(Edit { at, removed: out as usize, added: came as usize }),
        }
        (i, j) = (i + out as usize, j + came as usize);
    }
    if edits.len() > 100 { whole } else { edits }
}

impl EntryList {
    /// Moves to `new`; `edits` must come from `diff` between what is shown now and `new`.
    pub fn apply(&self, new: Vec<Arc<Entry>>, edits: &[Edit]) {
        let imp = self.imp();
        // GTK looks for each row that went among all that came, making an object of every one.
        // For big changes "all gone" and then "all new" skips that.
        let steps = edits.iter().flat_map(|e| if e.removed > 0 && e.added > 500 { [Edit { added: 0, ..*e }, Edit { removed: 0, ..*e }] } else { [*e, Edit { removed: 0, added: 0, ..*e }] });
        for Edit { at, removed, added } in steps.filter(|e| e.removed + e.added > 0) {
            imp.entries.borrow_mut().splice(at..at + removed, new[at..at + added].iter().cloned());
            let live = imp.live.take();
            imp.live.replace(
                live.into_iter()
                    .filter(|(p, w)| ((*p as usize) < at || *p as usize >= at + removed) && w.upgrade().is_some())
                    .map(|(p, w)| (if (p as usize) < at { p } else { (p as usize - removed + added) as u32 }, w))
                    .collect(),
            );
            imp.picked().splice(at as u32, removed as u32, added as u32);
            self.items_changed(at as u32, removed as u32, added as u32);
        }
        for (&at, item) in imp.live.borrow().iter() {
            if let Some(item) = item.upgrade() {
                item.imp().entry.replace(Some(new[at as usize].clone()));
            }
        }
        imp.entries.replace(new);
    }

    pub fn entries(&self) -> std::cell::Ref<'_, Vec<Arc<Entry>>> {
        self.imp().entries.borrow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidra_core::Kind;

    fn listing(names: &str) -> Vec<Arc<Entry>> {
        let dir: Arc<std::path::Path> = std::path::Path::new("/d").into();
        names
            .split_whitespace()
            .map(|n| {
                let (name, size) = n.split_once('=').unwrap_or((n, "0"));
                Arc::new(Entry { dir: dir.clone(), name: name.into(), kind: Kind::File, is_link: false, broken: false, size: size.parse().unwrap(), modified: 0, created: None, mode: 0, uid: 0, gid: 0 })
            })
            .collect()
    }

    /// Applies the edits the way GTK sees them and checks they lead to the new listing.
    fn check(old: &str, new: &str, edits: usize) {
        let (old, new) = (listing(old), listing(new));
        let found = diff(&old, &new);
        assert_eq!(found.len(), edits, "{found:?}");
        let list = EntryList::default();
        list.apply(old.clone(), &diff(&[], &old));
        let held = list.item(0);
        list.select_all();
        list.apply(new.clone(), &found);
        assert_eq!(*list.entries(), new);
        assert_eq!(list.n_items() as usize, new.len());
        drop(held);
        let fresh: usize = found.iter().map(|e| e.added).sum();
        assert_eq!(list.selection().size() as usize, new.len() - fresh);
        let mut plain = old;
        for e in found {
            plain.splice(e.at..e.at + e.removed, new[e.at..e.at + e.added].iter().cloned());
        }
        assert!(plain.iter().zip(&new).all(|(a, b)| same_file(a, b)) && plain.len() == new.len());
    }

    // One test, because GTK belongs to the thread that started it. Without a display there is nothing to test.
    #[test]
    fn list() {
        if gtk::init().is_err() {
            return eprintln!("skipped: no display");
        }
        edits_are_small();
        selecting();
    }

    fn selecting() {
        let list = EntryList::default();
        list.apply(listing("a b c d e"), &[Edit { at: 0, removed: 0, added: 5 }]);
        list.select_range(1, 3, true);
        list.unselect_item(2);
        assert!(list.is_selected(1) && !list.is_selected(2) && list.is_selected(3));
        list.select_item(9, false);
        list.select_item(4, true);
        assert_eq!((list.selection().size(), list.selection().minimum()), (1, 4));
    }

    fn edits_are_small() {
        check("a b c d", "a b c d", 0);
        check("a b=1 c d", "a b=2 c d", 0);
        check("a b c d", "a c d e", 2);
        check("a b c d e", "b x d e f", 3);
        check("a b c d=1", "d=2 a b c", 2);
        check("a b c", "c b a", 1);
        check("a", "b", 1);
        check("a b", "", 1);
    }
}
