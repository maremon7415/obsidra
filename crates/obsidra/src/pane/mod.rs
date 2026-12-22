//! One listing: a place, its history, its rows and what is selected.

use crate::actions::Action;
use crate::model::{EntryList, FileItem};
use crate::settings;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use obsidra_core::{Cancel, Entry, Location, load, sort};
use std::cell::{Cell, RefCell};
use std::sync::{Arc, OnceLock};

pub const ACTIONS: &[Action] = &[
    Action { name: "back", label: "Back", group: "Go", icon: "go-previous-symbolic", keys: &["<Alt>Left"], run: |w| w.pane().back(), enabled: Some(|w| w.pane().can_back()) },
    Action { name: "forward", label: "Forward", group: "Go", icon: "go-next-symbolic", keys: &["<Alt>Right"], run: |w| w.pane().forward(), enabled: Some(|w| w.pane().can_forward()) },
    Action { name: "up", label: "Parent folder", group: "Go", icon: "go-up-symbolic", keys: &["<Alt>Up", "BackSpace"], run: |w| w.pane().up(), enabled: Some(|w| w.pane().location().parent().is_some()) },
    Action { name: "reload", label: "Reload", group: "Go", icon: "view-refresh-symbolic", keys: &["F5", "<Ctrl>r"], run: |w| w.pane().reload(), enabled: None },
];

mod imp {
    use super::*;

    pub struct Pane {
        pub at: RefCell<Location>,
        pub back: RefCell<Vec<Location>>,
        pub forward: RefCell<Vec<Location>>,
        pub list: EntryList,
        pub selection: gtk::MultiSelection,
        pub loading: RefCell<Cancel>,
        pub busy: Cell<bool>,
    }

    impl Default for Pane {
        fn default() -> Self {
            let list = EntryList::default();
            Pane {
                at: RefCell::new(Location::Home),
                back: RefCell::default(),
                forward: RefCell::default(),
                selection: gtk::MultiSelection::new(Some(list.clone())),
                list,
                loading: RefCell::default(),
                busy: Cell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Pane {
        const NAME: &'static str = "ObsidraPane";
        type Type = super::Pane;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for Pane {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: OnceLock<Vec<glib::subclass::Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                ["location-changed", "selection-changed", "loaded"].map(|s| glib::subclass::Signal::builder(s).build()).into()
            })
        }
    }
    impl WidgetImpl for Pane {}
    impl BinImpl for Pane {}
}

glib::wrapper! {
    pub struct Pane(ObjectSubclass<imp::Pane>) @extends adw::Bin, gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Pane {
    pub fn new(at: &Location) -> Self {
        let pane: Self = glib::Object::new();
        pane.build();
        pane.imp().at.replace(at.clone());
        pane.reload();
        pane
    }

    fn build(&self) {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, li| {
            li.downcast_ref::<gtk::ListItem>().unwrap().set_child(Some(&gtk::Label::builder().xalign(0.0).build()));
        });
        factory.connect_bind(|_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().unwrap();
            let entry = li.item().and_downcast::<FileItem>().unwrap().entry().clone();
            li.child().and_downcast::<gtk::Label>().unwrap().set_label(&entry.display_name());
        });
        let view = gtk::ListView::new(Some(self.imp().selection.clone()), Some(factory));
        view.connect_activate(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_, at| {
                let entry = pane.imp().list.entries()[at as usize].clone();
                if entry.is_dir() {
                    pane.navigate(&Location::Path(entry.path()));
                }
            }
        ));
        self.imp().selection.connect_selection_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_, _, _| pane.emit_by_name::<()>("selection-changed", &[])
        ));
        self.set_child(Some(&gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build()));
    }

    pub fn location(&self) -> Location {
        self.imp().at.borrow().clone()
    }

    /// What is selected, in the order it is shown.
    pub fn selected(&self) -> Vec<Arc<Entry>> {
        let imp = self.imp();
        let set = imp.selection.selection();
        let entries = imp.list.entries();
        (0..set.size() as u32).filter_map(|i| entries.get(set.nth(i) as usize).cloned()).collect()
    }

    pub fn select_rows(&self, rows: &[u32]) {
        let all = gtk::Bitset::new_range(0, self.imp().list.n_items());
        let set = gtk::Bitset::new_empty();
        rows.iter().for_each(|&r| _ = set.add(r));
        self.imp().selection.set_selection(&set, &all);
    }

    pub fn navigate(&self, to: &Location) {
        let imp = self.imp();
        if *imp.at.borrow() == *to {
            return self.reload();
        }
        let from = imp.at.replace(to.clone());
        imp.back.borrow_mut().push(from);
        imp.forward.borrow_mut().clear();
        self.arrived();
    }

    pub fn can_back(&self) -> bool {
        !self.imp().back.borrow().is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.imp().forward.borrow().is_empty()
    }

    pub fn back(&self) {
        self.step(&self.imp().back, &self.imp().forward);
    }

    pub fn forward(&self) {
        self.step(&self.imp().forward, &self.imp().back);
    }

    fn step(&self, from: &RefCell<Vec<Location>>, onto: &RefCell<Vec<Location>>) {
        let Some(to) = from.borrow_mut().pop() else { return };
        onto.borrow_mut().push(self.imp().at.replace(to));
        self.arrived();
    }

    pub fn up(&self) {
        if let Some(up) = self.location().parent() {
            self.navigate(&up);
        }
    }

    fn arrived(&self) {
        self.imp().list.replace(vec![]);
        self.emit_by_name::<()>("location-changed", &[]);
        self.reload();
    }

    /// Reads the place again on a worker thread; a newer call drops an older one's result.
    pub fn reload(&self) {
        let imp = self.imp();
        let cancel = Cancel::default();
        imp.loading.replace(cancel.clone()).cancel();
        let at = self.location();
        let prefs = settings::get();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let stop = cancel.clone();
                let read = gio::spawn_blocking(move || {
                    let all = std::sync::Mutex::new(vec![]);
                    let done = load::load(&at, &stop, &|b| all.lock().unwrap().extend(b));
                    let mut all: Vec<Arc<Entry>> = all.into_inner().unwrap().into_iter().filter(|e| prefs.show_hidden || !e.is_hidden()).map(Arc::new).collect();
                    sort::sort(&mut all, prefs.sort);
                    done.map(|()| all)
                })
                .await;
                if cancel.is_cancelled() {
                    return;
                }
                if let Ok(Ok(all)) = read {
                    pane.imp().list.replace(all);
                }
                pane.emit_by_name::<()>("loaded", &[]);
            }
        ));
    }

    pub fn connect(&self, signal: &str, f: impl Fn(&Self) + 'static) {
        self.connect_local(signal, false, move |v| {
            f(&v[0].get::<Self>().unwrap());
            None
        });
    }
}
