//! The rows of a pane in the order they are shown, and which of them are selected. Plain Rust
//! entries: only what is on screen ever becomes a widget, so 100,000 files cost no more than 50.

use gtk::glib;
use gtk::subclass::prelude::*;
use gtk::prelude::*;
use obsidra_core::Entry;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct EntryList {
        pub entries: RefCell<Vec<Arc<Entry>>>,
        pub picked: RefCell<Option<gtk::Bitset>>,
        /// The files behind `picked`, once someone asked. Every action asks when the selection changes.
        pub selected: RefCell<Option<Rc<Vec<Arc<Entry>>>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EntryList {
        const NAME: &'static str = "ObsidraEntryList";
        type Type = super::EntryList;
    }

    impl ObjectImpl for EntryList {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: OnceLock<Vec<glib::subclass::Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![glib::subclass::Signal::builder("selection-changed").build()])
        }
    }
}

glib::wrapper! {
    pub struct EntryList(ObjectSubclass<imp::EntryList>);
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

impl Edit {
    /// Where a row of the old listing is now; None when it went.
    pub fn moves(self, row: u32) -> Option<u32> {
        let (at, end) = (self.at as u32, (self.at + self.removed) as u32);
        if row < at { Some(row) } else if row < end { None } else { Some(row - self.removed as u32 + self.added as u32) }
    }

    /// The same, and for a row that went the place of what came after it.
    pub fn near(self, row: u32) -> u32 {
        self.moves(row).unwrap_or_else(|| self.at as u32 + (row - self.at as u32).min(self.added as u32))
    }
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
        let picked = self.selection();
        for e in edits {
            picked.splice(e.at as u32, e.removed as u32, e.added as u32);
        }
        self.imp().selected.take();
        self.imp().entries.replace(new);
    }

    pub fn entries(&self) -> std::cell::Ref<'_, Vec<Arc<Entry>>> {
        self.imp().entries.borrow()
    }

    pub fn n_items(&self) -> u32 {
        self.entries().len() as u32
    }

    pub fn selection(&self) -> gtk::Bitset {
        self.imp().picked.borrow_mut().get_or_insert_with(gtk::Bitset::new_empty).clone()
    }

    /// The selected files in the order they are shown.
    pub fn selected(&self) -> Rc<Vec<Arc<Entry>>> {
        self.imp().selected.borrow_mut().get_or_insert_with(|| {
            let (set, entries) = (self.selection(), self.entries());
            let Some((iter, first)) = gtk::BitsetIter::init_first(&set) else { return Rc::default() };
            Rc::new(std::iter::once(first).chain(iter).filter_map(|i| entries.get(i as usize).cloned()).collect())
        }).clone()
    }

    pub fn is_selected(&self, at: u32) -> bool {
        self.selection().contains(at)
    }

    pub fn all(&self) -> gtk::Bitset {
        gtk::Bitset::new_range(0, self.n_items())
    }

    pub fn select_all(&self) {
        self.set_selection(&self.all());
    }

    pub fn unselect_all(&self) {
        self.set_selection(&gtk::Bitset::new_empty());
    }

    /// Selects exactly these rows.
    pub fn set_selection(&self, rows: &gtk::Bitset) {
        let new = rows.copy();
        new.intersect(&self.all());
        if !new.equals(&self.selection()) {
            self.imp().picked.replace(Some(new));
            self.imp().selected.take();
            self.emit_by_name::<()>("selection-changed", &[]);
        }
    }

    pub fn connect_selection_changed(&self, f: impl Fn() + 'static) {
        self.connect_local("selection-changed", false, move |_| {
            f();
            None
        });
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

    /// Applies the edits and checks they lead to the new listing, with every row that stayed followed to its place.
    fn check(old: &str, new: &str, edits: usize) {
        let (old, new) = (listing(old), listing(new));
        let found = diff(&old, &new);
        assert_eq!(found.len(), edits, "{found:?}");
        let mut plain = old.clone();
        for e in &found {
            plain.splice(e.at..e.at + e.removed, new[e.at..e.at + e.added].iter().cloned());
        }
        assert!(plain.iter().zip(&new).all(|(a, b)| same_file(a, b)) && plain.len() == new.len());
        for (row, was) in old.iter().enumerate() {
            if let Some(now) = found.iter().try_fold(row as u32, |row, e| e.moves(row)) {
                assert!(same_file(was, &new[now as usize]));
            }
        }
    }

    #[test]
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

    #[test]
    fn near_what_went() {
        // The last of three deleted rows: the first one behind them, not two further.
        let gone = Edit { at: 2, removed: 3, added: 0 };
        assert_eq!([1, 2, 4, 5].map(|r| gone.near(r)), [1, 2, 2, 2]);
        // Renamed in its place.
        assert_eq!(Edit { at: 2, removed: 1, added: 1 }.near(2), 2);
    }

    #[test]
    fn selecting() {
        if gtk::init().is_err() {
            return eprintln!("skipped: no display");
        }
        let list = EntryList::default();
        list.apply(listing("a b c d e"), &[Edit { at: 0, removed: 0, added: 5 }]);
        list.set_selection(&gtk::Bitset::new_range(3, 9));
        assert_eq!(list.selection().size(), 2);
        let names = || list.selected().iter().map(|e| e.display_name().into_owned()).collect::<String>();
        assert_eq!(names(), "de");
        list.apply(listing("a b x c d e"), &[Edit { at: 2, removed: 0, added: 1 }]);
        assert!(!list.is_selected(3) && list.is_selected(4) && list.is_selected(5));
        assert_eq!(names(), "de");
        list.unselect_all();
        assert!(list.selection().is_empty() && list.selected().is_empty());
    }
}
