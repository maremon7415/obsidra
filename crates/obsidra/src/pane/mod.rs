//! One listing: a place, its history, its rows and what is selected.

mod board;
mod cell;
mod columns;
mod dnd;
mod facts;
mod header;
mod layout;
pub mod look;
mod miller;
mod open;
mod pick;
mod rename;
mod state;
mod swipe;
mod view;

use obsidra_core::{lang::tr, mark, t};
pub use columns::{Column, Columns, standard as standard_columns};
pub use facts::{Order, kind, owner, permissions, written};
pub use look::Look;
pub use open::{GROUPS, app_dialog, column_action, content_type, open_copy, open_files, sort_name, start_app};

use crate::actions::Action;
use crate::clipboard;
use crate::model::{self, Edit, EntryList};
use crate::settings::{self, ViewMode};
use crate::{thumbs, watch};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::git::{self, Git, Status};
use obsidra_core::group::{Group, GroupBy};
use obsidra_core::meta::{self, Need};
use obsidra_core::sort::{Sort, SortBy};
use obsidra_core::{Cancel, Entry, Location, below, list, load, ops, tags, trash};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const GIT_REST: Duration = Duration::from_secs(2);
const ICON_SIZES: [i32; 7] = [48, 64, 80, 96, 128, 176, 256];

const fn action(name: &'static str, label: &'static str, group: &'static str, icon: &'static str, keys: &'static [&'static str], run: fn(&crate::window::Window), enabled: Option<fn(&crate::window::Window) -> bool>) -> Action {
    Action { name, label, group, icon, keys, run, enabled }
}

pub const ACTIONS: &[Action] = &[
    action("back", mark!("Back"), mark!("Go"), "go-previous-symbolic", &["<Alt>Left"], |w| w.pane().back(), Some(|w| w.pane().can_back())),
    action("forward", mark!("Forward"), mark!("Go"), "go-next-symbolic", &["<Alt>Right"], |w| w.pane().forward(), Some(|w| w.pane().can_forward())),
    action("up", mark!("Parent folder"), mark!("Go"), "go-up-symbolic", &["<Alt>Up", "BackSpace"], |w| w.pane().up(), Some(|w| w.pane().location().parent().is_some())),
    action("reload", mark!("Reload"), mark!("Go"), "view-refresh-symbolic", &["F5", "<Ctrl>r"], |w| w.pane().reload(), None),
    action("open", mark!("Open"), mark!("Files"), "document-open-symbolic", &["<Alt>Down"], |w| w.pane().open_selected(), Some(some)),
    action("open-new-tab", mark!("Open in new tab"), mark!("Files"), "obsidra-tab-symbolic", &["<Ctrl>Return"], |w| w.pane().open_in_tabs(), Some(|w| w.pane().only_folders())),
    action("open-with", mark!("Open with other app…"), mark!("Files"), "obsidra-open-with-symbolic", &["<Ctrl><Shift>o"], |w| w.pane().choose_app(), Some(|w| w.pane().one_selected().is_some_and(|e| !e.is_dir()))),
    action("cut", mark!("Cut"), mark!("Edit"), "edit-cut-symbolic", &["<Ctrl>x"], |w| w.pane().copy_selected(true), Some(changeable)),
    action("copy", mark!("Copy"), mark!("Edit"), "edit-copy-symbolic", &["<Ctrl>c"], |w| if w.pane().on_disk() { w.pane().copy_selected(false) } else { crate::tools::copy_packed(w) }, Some(|w| some(w) && w.pane().location() != Location::Home)),
    action("paste", mark!("Paste"), mark!("Edit"), "edit-paste-symbolic", &["<Ctrl>v"], |w| if let Some(to) = paste_target(w) { clipboard::paste(w, &to) }, Some(|w| paste_target(w).is_some() && clipboard::can_paste())),
    action("paste-into", mark!("Paste into folder"), mark!("Edit"), "obsidra-paste-into-symbolic", &[], |w| if let Some(e) = w.pane().one_selected() { clipboard::paste(w, &e.path()) }, Some(|w| (w.pane().on_disk() || paste_target(w).is_some()) && w.pane().one_selected().is_some_and(|e| e.is_dir()) && clipboard::can_paste())),
    action("copy-path", mark!("Copy path"), mark!("Edit"), "obsidra-copy-path-symbolic", &["<Ctrl><Shift>c"], |w| w.pane().copy_path(), None),
    action("copy-names", mark!("Copy names"), mark!("Edit"), "obsidra-copy-names-symbolic", &["<Ctrl><Alt>n"], crate::tools::copy_names, Some(some)),
    action("rename", mark!("Rename"), mark!("Edit"), "obsidra-rename-symbolic", &["F2"], |w| w.pane().rename_selected(), Some(|w| changeable(w) || some(w) && crate::tools::packed_folder(w).is_some())),
    action("select-all", mark!("Select all"), mark!("Edit"), "edit-select-all-symbolic", &["<Ctrl>a"], |w| w.pane().imp().list.select_all(), None),
    action("invert-selection", mark!("Invert selection"), mark!("Edit"), "obsidra-select-invert-symbolic", &["<Ctrl><Shift>i"], |w| w.pane().invert_selection(), None),
    action("select-pattern", mark!("Select by name…"), mark!("Edit"), "obsidra-select-pattern-symbolic", &["<Ctrl>s"], |w| w.pane().ask_pattern(), Some(|w| w.pane().entry_count() > 0)),
    action("select-same-kind", mark!("Select all of this type"), mark!("Edit"), "obsidra-select-kind-symbolic", &["<Ctrl><Shift>a"], |w| w.pane().select_same_kind(), Some(some)),
    action("view-details", mark!("Details"), mark!("View"), "view-list-symbolic", &["<Ctrl>1"], |w| w.pane().set_view(ViewMode::Details), None),
    action("view-grid", mark!("Grid"), mark!("View"), "view-grid-symbolic", &["<Ctrl>2"], |w| w.pane().set_view(ViewMode::Grid), None),
    action("view-compact", mark!("Compact"), mark!("View"), "obsidra-compact-symbolic", &["<Ctrl>3"], |w| w.pane().set_view(ViewMode::Compact), None),
    action("view-columns", mark!("Columns"), mark!("View"), "obsidra-columns-symbolic", &["<Ctrl><Shift>4"], |w| w.pane().set_view(ViewMode::Columns), None),
    action("view-photos", mark!("Photos"), mark!("View"), "obsidra-photos-symbolic", &["<Ctrl><Shift>5"], |w| w.pane().set_view(ViewMode::Photos), None),
    action("zoom-in", mark!("Larger icons"), mark!("View"), "zoom-in-symbolic", &["<Ctrl>plus", "<Ctrl>equal", "<Ctrl>KP_Add"], |w| w.pane().zoom(1), Some(|w| w.pane().can_zoom())),
    action("zoom-out", mark!("Smaller icons"), mark!("View"), "zoom-out-symbolic", &["<Ctrl>minus", "<Ctrl>KP_Subtract"], |w| w.pane().zoom(-1), Some(|w| w.pane().can_zoom())),
    action("zoom-reset", mark!("Normal icon size"), mark!("View"), "zoom-original-symbolic", &["<Ctrl>0"], |w| w.pane().zoom(0), Some(|w| w.pane().can_zoom())),
    action("toggle-hidden", mark!("Show or hide hidden files"), mark!("View"), "obsidra-hidden-symbolic", &["<Ctrl>h"], |_| settings::update(|s| s.show_hidden ^= true), None),
    action("sort-name", mark!("Sort by name"), mark!("View"), "obsidra-sort-name-symbolic", &[], |w| w.pane().sort_by(SortBy::Name), None),
    action("sort-modified", mark!("Sort by date"), mark!("View"), "obsidra-sort-date-symbolic", &[], |w| w.pane().sort_by(SortBy::Modified), None),
    action("sort-type", mark!("Sort by type"), mark!("View"), "obsidra-sort-type-symbolic", &[], |w| w.pane().sort_by(SortBy::Type), None),
    action("sort-size", mark!("Sort by size"), mark!("View"), "obsidra-sort-size-symbolic", &[], |w| w.pane().sort_by(SortBy::Size), None),
    action("sort-match", mark!("Sort by best match"), mark!("View"), "obsidra-sort-match-symbolic", &[], |w| w.pane().sort_by(SortBy::Match), Some(|w| w.pane().is_everywhere())),
    action("sort-reverse", mark!("Reverse the order"), mark!("View"), "obsidra-sort-reverse-symbolic", &[], |w| w.pane().change_sort(|s| s.descending ^= true), None),
    action("fold-groups", mark!("Fold or unfold all groups"), mark!("View"), "obsidra-fold-symbolic", &[], |w| w.pane().board().fold_all(!w.pane().board().is_folded()), Some(|w| w.pane().board().groups() > 0)),
    action("everything-below", mark!("Everything below"), mark!("View"), "obsidra-below-symbolic", &["<Ctrl><Shift>b"], |w| w.pane().toggle_below(), Some(|w| w.pane().location().folder().is_some() && !w.pane().is_admin())),
    action("folder-sizes", mark!("Measure folder sizes"), mark!("View"), "obsidra-folder-sizes-symbolic", &[], |w| w.pane().toggle_folder_sizes(), Some(|w| w.pane().location().folder().is_some())),
    action("show-in-folder", mark!("Show in its folder"), mark!("Files"), "obsidra-show-in-folder-symbolic", &["<Ctrl><Alt>Return"], |w| if let Some(e) = w.pane().one_selected() { w.show_in_folder(&e.path()) }, Some(|w| w.pane().lists_many_folders() && w.pane().location() != Location::Trash && w.pane().one_selected().is_some())),
    action("filter", mark!("Filter this folder"), mark!("Edit"), "obsidra-filter-symbolic", &["<Ctrl>i"], |w| w.pane().open_filter(), None),
];

fn some(w: &crate::window::Window) -> bool {
    w.pane().selected_count() > 0
}

fn paste_target(w: &crate::window::Window) -> Option<PathBuf> {
    w.pane().location().folder().map(Path::to_owned).or_else(|| crate::tools::packed_folder(w))
}

/// Cut and rename need real files outside the trash.
fn changeable(w: &crate::window::Window) -> bool {
    some(w) && w.pane().on_disk() && w.pane().location() != Location::Trash
}

/// Answers on a worker thread.
pub type Only = Arc<dyn Fn(&Entry) -> bool + Send + Sync>;

type Lines = Arc<Mutex<HashMap<PathBuf, Box<str>>>>;

/// Which way the content moves in.
#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    In,
    Out,
}

mod imp {
    use super::*;

    pub struct Pane {
        pub at: RefCell<Location>,
        pub back: RefCell<Vec<Location>>,
        pub forward: RefCell<Vec<Location>>,
        /// What was selected in the places this pane has left.
        pub left: RefCell<HashMap<Location, Vec<OsString>>>,
        pub list: EntryList,
        /// Everything read from the disk; the list shows it filtered and sorted.
        pub all: RefCell<Arc<Vec<Arc<Entry>>>>,
        pub loading: RefCell<Cancel>,
        pub busy: Cell<bool>,
        /// The generation that is being sorted now, or 0.
        pub sorting_out: Cell<u64>,
        /// Something changed while it was sorted, and whether every file has been looked into.
        pub sort_again: Cell<Option<bool>>,
        pub generation: Cell<u64>,
        /// Set from leaving a place until the rows of the next one are in.
        pub arriving: Cell<Option<Way>>,
        pub announce: Cell<bool>,
        pub failure: RefCell<Option<state::Failure>>,
        /// What the user may not do or read here goes through the helper that runs as root.
        pub admin: Cell<bool>,
        pub admin_bar: gtk::Revealer,
        pub monitors: RefCell<HashMap<PathBuf, gio::FileMonitor>>,
        pub live: RefCell<Option<glib::SourceId>>,
        /// What the disk told about since the last look at it; None when that could be anything.
        pub touched: RefCell<Option<HashSet<PathBuf>>>,
        pub check: Cell<u64>,
        /// The folder is on another computer.
        pub far: Cell<bool>,
        pub last_load: Cell<Duration>,
        pub last_sort: Cell<Duration>,
        /// Names to select as soon as they appear.
        pub expected: RefCell<HashSet<OsString>>,

        pub view: Cell<ViewMode>,
        pub sort: Cell<Sort>,
        pub group: Cell<GroupBy>,
        pub columns: RefCell<Columns>,
        pub filter: RefCell<String>,
        pub icon_size: Cell<i32>,
        pub thumbnails: Cell<bool>,
        /// The preferences these rows were last shown with.
        pub prefs: RefCell<Arc<settings::Settings>>,
        /// Out of sight nothing is done: the preferences have changed, from these, or the disk has.
        pub behind: RefCell<Option<Arc<settings::Settings>>>,
        pub stale: Cell<bool>,
        pub check_boxes: Cell<bool>,
        pub line: Cell<i32>,
        /// And from its top to the foot of its letters.
        pub base: Cell<i32>,
        pub board: OnceCell<board::Board>,
        pub thumbs_due: Cell<bool>,
        pub cut: RefCell<std::rc::Rc<HashSet<PathBuf>>>,
        pub tags: RefCell<HashMap<PathBuf, Vec<u8>>>,
        /// Files whose tags were read since the last load.
        pub tags_read: RefCell<HashSet<PathBuf>>,
        /// Trash only: where each file came from.
        pub origins: RefCell<HashMap<PathBuf, PathBuf>>,
        /// Search inside files only: the line that has the words. The search under way adds to it.
        pub lines: RefCell<Lines>,
        pub git: RefCell<Git>,
        pub git_busy: Cell<bool>,
        /// Which folder git was asked about last, and when.
        pub git_asked: RefCell<Option<(PathBuf, Instant)>>,
        pub git_due: Cell<bool>,
        /// Files on screen are being looked into.
        pub learning: Cell<bool>,
        /// Reads all files to put them in order; folder sizes on their way.
        pub sorting: RefCell<Cancel>,
        pub measuring: RefCell<Option<Cancel>>,
        pub work_bar: OnceCell<std::rc::Rc<facts::WorkBar>>,
        /// The columns view: what holds the columns, and for a column the pane it is in.
        pub strip: RefCell<Option<std::rc::Rc<miller::Strip>>>,
        pub host: glib::WeakRef<super::Pane>,
        /// Which files are worth showing at all, where someone is to choose one.
        pub only: RefCell<Option<Only>>,
        /// Select the first row when the rows come in.
        pub first: Cell<bool>,
        pub paste: RefCell<Option<(gdk::Clipboard, glib::SignalHandlerId)>>,

        pub header: RefCell<Option<header::Header>>,
        pub stage: gtk::Stack,
        pub scroller: gtk::ScrolledWindow,
        pub state: adw::Bin,
        pub filter_bar: gtk::Revealer,
        pub filter_text: gtk::Text,
        pub filter_count: gtk::Label,
        pub typed: RefCell<(String, Option<Instant>)>,
        pub turn: Cell<bool>,
        pub renaming: RefCell<Option<rename::Renaming>>,
        pub drop: RefCell<dnd::Hover>,
        pub dragged: RefCell<Rc<dnd::Dragged>>,
        pub choices: RefCell<Option<gio::SimpleActionGroup>>,
        /// How these rows compare with the other pane.
        pub marks: RefCell<HashMap<OsString, crate::compare::Mark>>,
    }

    impl Default for Pane {
        fn default() -> Self {
            let list = EntryList::default();
            let prefs = settings::get();
            Pane {
                at: RefCell::new(Location::Home),
                back: RefCell::default(),
                forward: RefCell::default(),
                left: RefCell::default(),
                list,
                all: RefCell::default(),
                loading: RefCell::default(),
                busy: Cell::default(),
                sorting_out: Cell::default(),
                sort_again: Cell::default(),
                generation: Cell::default(),
                arriving: Cell::default(),
                announce: Cell::default(),
                failure: RefCell::default(),
                admin: Cell::default(),
                admin_bar: gtk::Revealer::new(),
                monitors: RefCell::default(),
                live: RefCell::default(),
                touched: RefCell::new(Some(HashSet::new())),
                check: Cell::default(),
                far: Cell::default(),
                last_load: Cell::default(),
                last_sort: Cell::default(),
                expected: RefCell::default(),
                view: Cell::new(prefs.view),
                sort: Cell::new(prefs.sort),
                group: Cell::new(prefs.group),
                columns: RefCell::new(prefs.columns.clone()),
                filter: RefCell::default(),
                icon_size: Cell::new(prefs.icon_size),
                thumbnails: Cell::new(prefs.thumbnails),
                check_boxes: Cell::new(prefs.check_boxes),
                prefs: RefCell::new(prefs),
                behind: RefCell::default(),
                stale: Cell::default(),
                line: Cell::new(18),
                base: Cell::new(14),
                board: OnceCell::new(),
                thumbs_due: Cell::default(),
                cut: RefCell::new(clipboard::cut_files()),
                tags: RefCell::default(),
                tags_read: RefCell::default(),
                origins: RefCell::default(),
                lines: RefCell::default(),
                git: RefCell::default(),
                git_busy: Cell::default(),
                git_asked: RefCell::default(),
                git_due: Cell::default(),
                learning: Cell::default(),
                sorting: RefCell::default(),
                measuring: RefCell::default(),
                work_bar: OnceCell::new(),
                strip: RefCell::default(),
                host: glib::WeakRef::default(),
                only: RefCell::default(),
                first: Cell::default(),
                paste: RefCell::default(),
                header: RefCell::default(),
                stage: gtk::Stack::new(),
                scroller: gtk::ScrolledWindow::new(),
                state: adw::Bin::new(),
                filter_bar: gtk::Revealer::new(),
                filter_text: gtk::Text::new(),
                filter_count: gtk::Label::new(None),
                typed: RefCell::default(),
                turn: Cell::default(),
                renaming: RefCell::default(),
                drop: RefCell::default(),
                dragged: RefCell::default(),
                choices: RefCell::default(),
                marks: RefCell::default(),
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
            SIGNALS.get_or_init(|| ["location-changed", "selection-changed", "loaded"].map(|s| glib::subclass::Signal::builder(s).build()).into())
        }

        fn dispose(&self) {
            self.loading.borrow().cancel();
            self.sorting.borrow().cancel();
            if let Some(work) = self.measuring.take() {
                work.cancel();
            }
            if let Some(timer) = self.live.take() {
                timer.remove();
            }
            if let Some((board, id)) = self.paste.take() {
                board.disconnect(id);
            }
            thumbs::request(self.obj().owner(), vec![], false);
        }
    }
    impl WidgetImpl for Pane {
        fn unmap(&self) {
            thumbs::request(self.obj().owner(), vec![], false);
            self.parent_unmap();
        }

        fn map(&self) {
            self.parent_map();
            self.obj().catch_up();
            self.obj().wake_thumbnails();
        }
    }
    impl BinImpl for Pane {}
}

glib::wrapper! {
    pub struct Pane(ObjectSubclass<imp::Pane>) @extends adw::Bin, gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Places and history.
impl Pane {
    /// `later`: nothing is read before it is on the screen.
    pub fn new(at: &Location, later: bool) -> Self {
        let pane: Self = glib::Object::new();
        pane.imp().at.replace(at.clone());
        pane.take_look();
        pane.build();
        pane.imp().arriving.set(Some(Way::In));
        if later {
            pane.imp().stale.set(true);
        } else if !pane.open_strip(vec![]) {
            pane.load();
        }
        pane
    }

    /// It is on the screen: does what was put off while it was not.
    fn catch_up(&self) {
        let imp = self.imp();
        self.follow_preferences();
        // The columns look after themselves.
        if imp.stale.take() && imp.strip.borrow().is_none() && (imp.arriving.get().is_none() || !self.open_strip(vec![])) {
            self.load();
        }
    }

    /// One column of the columns view: it stays with its folder, and going elsewhere is up to `host`.
    fn column_of(host: &Pane, at: &Location) -> Self {
        let pane: Self = glib::Object::new();
        let imp = pane.imp();
        imp.at.replace(at.clone());
        imp.host.set(Some(host));
        imp.view.set(ViewMode::Columns);
        imp.only.replace(host.imp().only.borrow().clone());
        if let Some(names) = host.imp().left.borrow().get(at) {
            imp.left.borrow_mut().insert(at.clone(), names.clone());
        }
        pane.take_look();
        pane.build();
        imp.arriving.set(Some(Way::In));
        pane.load();
        pane
    }

    /// The pane with the history: this one, or the one that holds this column.
    pub fn root_pane(&self) -> Pane {
        self.imp().host.upgrade().unwrap_or_else(|| self.clone())
    }

    /// The pane commands act on: this one, or its column in use.
    pub fn acting(&self) -> Pane {
        self.imp().strip.borrow().as_ref().and_then(|s| s.pane()).unwrap_or_else(|| self.clone())
    }

    /// Puts the columns in place of the rows, when that is how this place is looked at.
    fn open_strip(&self, picked: Vec<OsString>) -> bool {
        let imp = self.imp();
        if self.view() != ViewMode::Columns || imp.host.upgrade().is_some() || self.location() == Location::Home {
            return false;
        }
        // Nothing of the plain listing runs on behind the columns.
        imp.loading.borrow().cancel();
        imp.monitors.take();
        imp.all.take();
        imp.failure.take();
        imp.busy.set(false);
        imp.arriving.set(None);
        imp.generation.set(imp.generation.get() + 1);
        // What is still sorted there is of no use here.
        imp.sorting_out.take();
        imp.sort_again.take();
        let removed = imp.list.n_items() as usize;
        self.apply(vec![], &[Edit { at: 0, removed, added: 0 }], vec![]);
        let strip = miller::Strip::new(self);
        imp.stage.add_named(&strip.scroller, Some("columns"));
        imp.stage.set_visible_child_name("columns");
        imp.strip.replace(Some(strip.clone()));
        strip.go(&self.location(), picked);
        true
    }

    fn close_strip(&self) {
        if let Some(strip) = self.imp().strip.take() {
            strip.close();
            self.imp().stage.set_visible_child_name("waiting");
            self.imp().stage.remove(&strip.scroller);
        }
    }

    /// Another column is in use: one step in the history, with nothing to load.
    fn moved_to(&self, to: Location) {
        let imp = self.imp();
        let from = imp.at.replace(to);
        if from != *imp.at.borrow() {
            imp.back.borrow_mut().push(from);
            imp.forward.borrow_mut().clear();
            self.emit_by_name::<()>("location-changed", &[]);
        }
        self.emit_by_name::<()>("selection-changed", &[]);
    }

    fn across(&self, right: bool) -> bool {
        let strip = self.root_pane().imp().strip.borrow().clone();
        strip.is_some_and(|s| s.across(right))
    }

    /// Goes somewhere without adding a step to the history.
    pub fn replace(&self, to: &Location) {
        let root = self.root_pane();
        let from = root.imp().at.replace(to.clone());
        if root.imp().strip.borrow().is_some() {
            return root.arrived(&from);
        }
        root.use_sort(look::sort(to));
        root.columns_changed();
        root.emit_by_name::<()>("location-changed", &[]);
        root.load();
    }

    pub fn location(&self) -> Location {
        self.imp().at.borrow().clone()
    }

    pub fn navigate(&self, to: &Location) {
        if let Some(host) = self.imp().host.upgrade() {
            return host.navigate(to);
        }
        let imp = self.imp();
        if *imp.at.borrow() == *to {
            return self.acting().reload();
        }
        self.leave();
        let from = imp.at.replace(to.clone());
        // Coming up, the folder we were in is the one to go on from.
        if let (Some(old), Some(new)) = (from.folder(), to.folder())
            && let Ok(rest) = old.strip_prefix(new)
            && let Some(child) = rest.components().next()
        {
            imp.left.borrow_mut().insert(to.clone(), vec![child.as_os_str().to_owned()]);
        }
        imp.back.borrow_mut().push(from.clone());
        imp.forward.borrow_mut().clear();
        self.arrived(&from);
    }

    pub fn is_admin(&self) -> bool {
        self.imp().admin.get()
    }

    /// From here on as administrator, until the pane leaves the folders or the user ends it.
    pub fn navigate_as_admin(&self, to: &Path) {
        let pane = self.root_pane();
        pane.set_admin(true);
        if pane.imp().strip.borrow().is_some() {
            pane.close_strip();
            pane.use_view(ViewMode::Details);
        }
        pane.navigate(&Location::Path(to.into()));
    }

    /// Every column would ask for the password on its own, so an administrator gets a list.
    /// Everything below has no folders to open columns for.
    fn allowed(&self, view: ViewMode) -> ViewMode {
        let no_photos = || self.window().is_some_and(|w| w.chooser().is_some_and(|c| c.for_folders()));
        match view {
            ViewMode::Columns if self.is_admin() || self.is_flat() => ViewMode::Details,
            ViewMode::Photos if no_photos() => ViewMode::Grid,
            view => view,
        }
    }

    /// The view a folder was last seen in. Photos hide all other files, so where one is to be chosen they are not the start.
    fn remembered(&self, view: Option<ViewMode>) -> ViewMode {
        match self.allowed(view.unwrap_or(settings::get().view)) {
            ViewMode::Photos if self.is_choosing() => ViewMode::Grid,
            view => view,
        }
    }

    /// For a pane made before its window knew what it is for.
    pub fn look_again(&self) {
        let view = self.remembered(Some(self.view()));
        if view != self.view() {
            self.use_view(view);
        }
    }

    pub(super) fn set_admin(&self, on: bool) {
        self.imp().admin.set(on);
        self.imp().admin_bar.set_reveal_child(on);
        if on { self.add_css_class("as-admin") } else { self.remove_css_class("as-admin") }
        self.emit_by_name::<()>("selection-changed", &[]);
    }

    pub fn can_back(&self) -> bool {
        !self.root_pane().imp().back.borrow().is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.root_pane().imp().forward.borrow().is_empty()
    }

    pub fn back(&self) {
        let root = self.root_pane();
        root.step(&root.imp().back, &root.imp().forward);
    }

    pub fn forward(&self) {
        let root = self.root_pane();
        root.step(&root.imp().forward, &root.imp().back);
    }

    fn step(&self, from: &RefCell<Vec<Location>>, onto: &RefCell<Vec<Location>>) {
        let Some(to) = from.borrow_mut().pop() else { return };
        self.leave();
        let old = self.imp().at.replace(to);
        onto.borrow_mut().push(old.clone());
        self.arrived(&old);
    }

    pub fn up(&self) {
        if let Some(up) = self.location().parent() {
            self.navigate(&up);
        }
    }

    fn leave(&self) {
        let imp = self.imp();
        let from = self.acting();
        from.stop_renaming();
        if from.imp().arriving.get().is_none() {
            let names = from.names_picked();
            let mut left = imp.left.borrow_mut();
            if left.len() >= 1000 {
                left.clear();
            }
            left.insert(self.location(), names);
        }
    }

    fn arrived(&self, from: &Location) {
        let imp = self.imp();
        let to = self.location();
        if self.is_admin() && to.folder().is_none() {
            self.set_admin(false);
        }
        let look = look::get(&to);
        let view = self.remembered(look.view);
        let strip = imp.strip.borrow().clone();
        if let Some(strip) = strip {
            if to != Location::Home && !self.is_admin() && !self.is_flat() && (view == ViewMode::Columns || strip.holds(&to)) {
                let picked = imp.left.borrow_mut().remove(&to).unwrap_or_default();
                strip.go(&to, picked);
                return self.emit_by_name::<()>("location-changed", &[]);
            }
            self.close_strip();
            imp.view.set(view);
            self.dress();
        } else if view == ViewMode::Columns && to != Location::Home {
            imp.view.set(view);
            self.dress();
            let picked = imp.left.borrow_mut().remove(&to).unwrap_or_default();
            _ = self.open_strip(picked);
            return self.emit_by_name::<()>("location-changed", &[]);
        }
        let out = match (from.folder(), to.folder()) {
            (Some(old), Some(new)) => old.starts_with(new),
            _ => from.parent().as_ref() == Some(&to),
        };
        imp.arriving.set(Some(if out { Way::Out } else { Way::In }));
        // The old rows stay until the new ones are in, but nothing may act on them any more.
        imp.list.unselect_all();
        self.stop_measuring();
        imp.monitors.take();
        imp.expected.take();
        imp.git.take();
        imp.tags.take();
        imp.origins.take();
        imp.all.take();
        self.close_filter_quietly();
        self.use_sort(look::sort(&to));
        self.emit_by_name::<()>("location-changed", &[]);
        self.load();
    }

    pub fn is_everywhere(&self) -> bool {
        matches!(&*self.imp().at.borrow(), Location::Search { how, .. } if how.everywhere)
    }

    /// There is a newer list of all files. Searches inside files take too long to begin again.
    pub fn list_renewed(&self) {
        if self.is_everywhere() && !matches!(&*self.imp().at.borrow(), Location::Search { contents: true, .. }) {
            if self.is_mapped() { self.load() } else { self.imp().stale.set(true) }
        }
    }

    /// Reads the place again; what is selected stays selected.
    pub fn reload(&self) {
        if let Some(dir) = self.location().folder() {
            meta::forget(dir);
            facts::forget_sizes(dir);
        }
        self.load();
    }

    /// After a job that changed these folders, or no one knows which.
    pub fn reload_after(&self, touched: Option<&HashSet<PathBuf>>) {
        let imp = self.imp();
        if let (Some(touched), Location::Path(dir)) = (touched, self.location())
            // A folder also changes its date with what is in it.
            && !touched.iter().any(|t| *t == dir || t.parent() == Some(&dir))
            // The disk tells about anything else, which a share does not always do.
            && !imp.far.get()
            && imp.monitors.borrow().contains_key(&dir)
        {
            return;
        }
        if self.is_mapped() {
            return self.reload();
        }
        if let Some(dir) = self.location().folder() {
            meta::forget(dir);
        }
        imp.stale.set(true);
    }

    /// Reads on a worker thread; a newer call drops an older one's result.
    fn load(&self) {
        let imp = self.imp();
        let cancel = Cancel::default();
        imp.stale.set(false);
        imp.touched.replace(Some(HashSet::new()));
        imp.loading.replace(cancel.clone()).cancel();
        if let Some(timer) = imp.live.take() {
            timer.remove();
        }
        imp.busy.set(true);
        let at = self.location();
        let admin = self.is_admin();
        if imp.arriving.get().is_some() {
            // Only a slow disk ever gets to see this.
            glib::timeout_add_local_once(
                Duration::from_millis(150),
                glib::clone!(
                    #[weak(rename_to = pane)]
                    self,
                    #[strong]
                    cancel,
                    move || {
                        if !cancel.is_cancelled() && pane.imp().busy.get() && pane.imp().arriving.get().is_some() {
                            pane.show_waiting();
                        }
                    }
                ),
            );
        }
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let found = Arc::new(Mutex::new(Vec::<Arc<Entry>>::new()));
                let origins = Arc::new(Mutex::new(HashMap::new()));
                let lines = Lines::default();
                let asked = as_asked(&at);
                let hidden = settings::get().show_hidden;
                let folders = Arc::new(Mutex::new(vec![]));
                let mut task = gio::spawn_blocking(glib::clone!(
                    #[strong]
                    found,
                    #[strong]
                    cancel,
                    #[strong]
                    at,
                    #[strong]
                    origins,
                    #[strong]
                    folders,
                    #[strong]
                    lines,
                    move || {
                        let started = Instant::now();
                        let stamp = at.folder().and_then(changed_at);
                        let far = at.folder().is_some_and(obsidra_core::far::is_far);
                        let take = |mut batch: Vec<Entry>, found_lines| {
                            lines.lock().unwrap().extend(found_lines);
                            // Unfinished copies are nobody's business, shown hidden files or not.
                            batch.retain(|e| !e.name.as_encoded_bytes().starts_with(ops::TEMP.as_bytes()));
                            if at == Location::Trash {
                                let mut origins = origins.lock().unwrap();
                                for e in &mut batch {
                                    if let Some(info) = trash::info(&e.path()) {
                                        // In the trash the date that matters is the day it was thrown away.
                                        e.modified = info.deleted.unwrap_or(e.modified);
                                        origins.insert(e.path(), info.original);
                                    }
                                }
                            }
                            found.lock().unwrap().extend(batch.into_iter().map(Arc::new));
                        };
                        let done = if let Location::Below(root) = &at { below::run(root, hidden, &cancel, &|batch| take(batch, Default::default())).map(|w| *folders.lock().unwrap() = w.folders) } else { load::load(&asked, &cancel, &take) };
                        let read = match done {
                            // Only where it is needed, so that a change in an open folder does not ask for a password.
                            Err(e) if admin && state::is_denied(&e) => match crate::transfers::rows_as_admin(at.folder().unwrap_or(Path::new("/")), &cancel) {
                                Ok(rows) => {
                                    let rows = rows.into_iter().filter(|e| !e.name.as_encoded_bytes().starts_with(ops::TEMP.as_bytes()));
                                    found.lock().unwrap().extend(rows.map(Arc::new));
                                    Ok((None, far))
                                }
                                Err(crate::transfers::Trouble::Dismissed) => Err(state::Failure::new(&at, &e)),
                                Err(crate::transfers::Trouble::Failed(why)) => Err(state::Failure::helper(&at, why)),
                            },
                            done => done.map(|()| (stamp, far)).map_err(|e| state::Failure::new(&at, &e)),
                        };
                        (read, started.elapsed())
                    }
                ));
                let mut shown = Instant::now();
                // The first finds are there in a blink; later ones come in a calmer rhythm.
                let mut pause = Duration::from_millis(30);
                let read = loop {
                    if !matches!(at, Location::Search { .. } | Location::Below(_)) {
                        break task.await;
                    }
                    // These show what they have so far.
                    match glib::future_with_timeout(std::mem::replace(&mut pause, Duration::from_millis(120)), &mut task).await {
                        Ok(read) => break read,
                        Err(_) if cancel.is_cancelled() => return,
                        Err(_) => {
                            // Read again, a list never shrinks on the way. And a long one is not sorted anew for a few more rows.
                            let (now, before) = (found.lock().unwrap().len(), pane.imp().all.borrow().len());
                            if now > before + before / 3 || now > before && shown.elapsed() > Duration::from_secs(1) {
                                shown = Instant::now();
                                let so_far = found.lock().unwrap().clone();
                                pane.imp().lines.replace(lines.clone());
                                pane.imp().all.replace(Arc::new(so_far));
                                pane.publish();
                            }
                        }
                    }
                };
                if cancel.is_cancelled() {
                    return;
                }
                let imp = pane.imp();
                let (read, took) = read.unwrap_or_else(|_| (Err(state::Failure::crash()), Duration::ZERO));
                imp.last_load.set(took);
                imp.busy.set(false);
                if let Err(state::Failure { missing: true, parent: Some(parent), .. }) = &read
                    && imp.arriving.get().is_none()
                {
                    // It was here a moment ago: someone removed the folder under us.
                    return pane.navigate(&Location::Path(parent.clone()));
                }
                let (stamp, far) = read.as_ref().copied().unwrap_or_default();
                imp.far.set(far);
                let locked = imp.arriving.get().is_some() && read.as_ref().is_err_and(|f| f.locked);
                imp.failure.replace(read.err());
                imp.all.replace(Arc::new(std::mem::take(&mut *found.lock().unwrap())));
                imp.origins.replace(std::mem::take(&mut *origins.lock().unwrap()));
                imp.lines.replace(lines);
                imp.announce.set(true);
                pane.publish();
                let folders = std::mem::take(&mut *folders.lock().unwrap());
                pane.watch(&at, stamp, folders);
                imp.tags_read.take();
                pane.read_git();
                if locked {
                    pane.unlock();
                }
            }
        ));
    }

    /// Narrows the rows to these files, in every column.
    pub fn show_only(&self, only: Option<Only>) {
        let root = self.root_pane();
        root.imp().only.replace(only.clone());
        let strip = root.imp().strip.borrow().clone();
        for pane in strip.iter().flat_map(|s| s.panes()) {
            pane.imp().only.replace(only.clone());
            pane.publish();
        }
        if strip.is_none() {
            root.publish();
        }
    }

    /// Filters and sorts away from the interface thread, then moves the rows to the result.
    fn publish(&self) {
        self.sort_out(false);
    }

    /// The same once every file was looked into.
    fn publish_known(&self) {
        self.sort_out(true);
    }

    fn sort_out(&self, known: bool) {
        let imp = self.imp();
        if (imp.busy.get() || imp.stale.get()) && imp.all.borrow().is_empty() {
            return; // The load under way will do it.
        }
        let turn = imp.generation.get() + 1;
        imp.generation.set(turn);
        // One at a time: letters that are typed fast would have many sorts of a big folder run beside each other.
        if imp.sorting_out.get() != 0 {
            return imp.sort_again.set(Some(known || imp.sort_again.get() == Some(true)));
        }
        imp.sorting_out.set(turn);
        let all = imp.all.borrow().clone();
        let old = imp.list.entries().clone();
        let arriving = imp.arriving.get();
        let order = self.order();
        let on_disk = self.on_disk();
        let cancel = imp.loading.borrow().clone();
        let filter = imp.filter.borrow().to_lowercase();
        let only = imp.only.borrow().clone();
        let best = match &*imp.at.borrow() {
            Location::Search { query, how, .. } if order.sort.by == SortBy::Match => Some((query.clone(), *how)),
            _ => None,
        };
        let hidden = settings::get().show_hidden || *imp.at.borrow() == Location::Trash || matches!(&*imp.at.borrow(), Location::Search { query, .. } if query.split_whitespace().any(|w| w == "hidden:yes" || w.starts_with('.')));
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let made = gio::spawn_blocking(move || {
                    let started = Instant::now();
                    let mut shown: Vec<_> = all.iter().filter(|e| (hidden || !e.is_hidden()) && (filter.is_empty() || e.display_name().to_lowercase().contains(&filter)) && order.wants(e) && only.as_ref().is_none_or(|fits| fits(e))).cloned().collect();
                    // Most folders are known in a blink, and then the rows come up in their final order.
                    let blink = Instant::now() + Duration::from_millis(160);
                    let whole = known || !on_disk || order.need() == Need::NOTHING || meta::learn(&shown, order.need(), Some(blink), &cancel);
                    if let Some((query, how)) = best {
                        obsidra_core::search::best_first(&query, how, &mut shown);
                    }
                    let groups = order.arrange(&mut shown);
                    let edits = if arriving.is_some() { vec![Edit { at: 0, removed: old.len(), added: shown.len() }] } else { model::diff(&old, &shown) };
                    (shown, edits, groups, whole, started.elapsed())
                })
                .await;
                if pane.imp().sorting_out.get() == turn {
                    pane.imp().sorting_out.set(0);
                    if let Some(known) = pane.imp().sort_again.take() {
                        return pane.sort_out(known);
                    }
                }
                // Someone newer is on the way, with everything this one knows.
                if pane.imp().generation.get() == turn
                    && let Ok((shown, edits, groups, whole, took)) = made
                {
                    pane.imp().last_sort.set(took);
                    pane.show(shown, &edits, groups);
                    if !whole {
                        pane.learn_all();
                    }
                }
            }
        ));
    }

    /// The rows themselves, for the list and the board that draws it.
    fn apply(&self, shown: Vec<Arc<Entry>>, edits: &[Edit], groups: Vec<Group>) {
        self.imp().list.apply(shown, edits);
        self.board().replaced(edits, groups);
    }

    /// The selected files in rows that these edits take out.
    fn moved_away(&self, edits: &[Edit]) -> Vec<Arc<Entry>> {
        let entries = self.imp().list.entries();
        let mut away = vec![];
        let picked = self.imp().list.selection();
        let Some((iter, first)) = gtk::BitsetIter::init_first(&picked) else { return away };
        for at in std::iter::once(first).chain(iter) {
            if edits.iter().try_fold(at, |at, e| e.moves(at)).is_none() {
                away.extend(entries.get(at as usize).cloned());
            }
        }
        away
    }

    fn show(&self, shown: Vec<Arc<Entry>>, edits: &[Edit], groups: Vec<Group>) {
        let imp = self.imp();
        let arriving = imp.arriving.take();
        let focused = self.has_list_focus();
        let lost = arriving.is_none() && edits.iter().any(|e| e.removed > 0);
        // The list keeps what is selected, apart from rows that went and may come again at another place.
        let kept: Vec<Arc<Entry>> = if lost { self.moved_away(edits) } else { vec![] };
        let cursor = if lost { self.cursor().and_then(|at| imp.list.entries().get(at as usize).cloned()) } else { None };
        let same = |a: &Entry, b: &Entry| a.name == b.name && a.dir == b.dir;
        if arriving.is_some() {
            self.take_look();
            self.board().unfold_quietly();
            // A search has a column more than a folder.
            self.columns_changed();
        }
        self.apply(shown, edits, groups);
        if !kept.is_empty() {
            let kept: HashSet<_> = kept.iter().map(|e| (&*e.dir, &*e.name)).collect();
            let set = imp.list.selection().copy();
            imp.list.entries().iter().enumerate().filter(|(_, e)| kept.contains(&(&*e.dir, &*e.name))).for_each(|(i, _)| _ = set.add(i as u32));
            self.select_set(&set);
        }
        if arriving.is_some() {
            let names = imp.left.borrow_mut().remove(&self.location()).unwrap_or_default();
            let first = self.pick_names(&names.into_iter().collect());
            self.start_at(first);
        }
        if imp.first.take() && self.selected_count() == 0 {
            self.select_rows(&[0]);
        }
        self.show_state();
        if let Some(way) = arriving {
            self.play(way);
        }
        self.meet_expected();
        if focused {
            let at = cursor.and_then(|c| imp.list.entries().iter().position(|e| same(e, &c)));
            match at {
                // It kept its cell and the focus. Going there would take away what is being looked at.
                Some(at) if self.cursor() == Some(at as u32) => {}
                Some(at) => self.scroll_to(at as u32, true),
                // Its file went: the next one has its place now.
                None if arriving.is_some() || (lost && !self.board().grab_focus()) => self.focus_list(),
                None => {}
            }
        }
        self.count_filtered();
        self.wake_thumbnails();
        self.emit_by_name::<()>("selection-changed", &[]);
        if imp.announce.take() {
            self.measure_if_wanted();
            self.emit_by_name::<()>("loaded", &[]);
            give_memory_back();
        }
    }

    /// Watches the folder, and looks once more in case it changed while it was being read.
    fn watch(&self, at: &Location, stamp: Option<std::time::SystemTime>, mut below: Vec<PathBuf>) {
        let imp = self.imp();
        let dir = match at {
            Location::Path(p) => p.clone(),
            Location::Trash => glib::user_data_dir().join("Trash/files"),
            Location::Below(p) => p.clone(),
            _ => return,
        };
        if imp.failure.borrow().is_some() {
            return;
        }
        // shortcut: only the first folders of a big tree report changes, F5 finds the rest; one watch for a whole tree needs root.
        below.truncate(500);
        if below.is_empty() {
            below.push(dir.clone());
        }
        let mut watched = imp.monitors.take();
        watched.retain(|d, _| below.contains(d));
        below.retain(|d| !watched.contains_key(d));
        imp.monitors.replace(watched);
        let (at, far) = (at.clone(), imp.far.get());
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let made = watch::folders(below, far).await;
                if pane.location() != at || pane.imp().strip.borrow().is_some() {
                    return;
                }
                for (dir, monitor) in made {
                    monitor.connect_changed(glib::clone!(
                        #[weak]
                        pane,
                        move |_, file, other, event| if event != gio::FileMonitorEvent::ChangesDoneHint {
                            pane.changed_on_disk([Some(file), other].into_iter().flatten().filter_map(|f| f.path()).collect());
                        }
                    ));
                    pane.imp().monitors.borrow_mut().insert(dir, monitor);
                }
                if stamp.is_none() {
                    return;
                }
                let path = dir.clone();
                let now = gio::spawn_blocking(move || changed_at(&path)).await.ok().flatten();
                if now != stamp && pane.location().folder() == Some(&dir) {
                    pane.changed_on_disk(vec![]);
                }
            }
        ));
    }

    /// Many changes in a row become one look at the disk; a folder that is slow to read gets more rest.
    /// Without paths it could be anything.
    fn changed_on_disk(&self, mut paths: Vec<PathBuf>) {
        let imp = self.imp();
        if !self.is_mapped() {
            return imp.stale.set(true);
        }
        if paths.is_empty() {
            imp.touched.replace(None);
        }
        // A copy under way changes many times a second, under a name that nobody sees.
        paths.retain(|p| p.file_name().is_none_or(|n| !n.as_encoded_bytes().starts_with(ops::TEMP.as_bytes())));
        if paths.is_empty() && imp.touched.borrow().is_some() {
            return;
        }
        if let Some(touched) = &mut *imp.touched.borrow_mut() {
            touched.extend(paths);
        }
        if imp.live.borrow().is_some() {
            return;
        }
        // "Everything below" reads the whole tree again, so a file that is written all the time must not keep it at that.
        let least = if matches!(self.location(), Location::Below(_)) { 3000 } else { 150 };
        let pause = ((imp.last_load.get() + imp.last_sort.get()) * 3).max(Duration::from_millis(least));
        let timer = glib::timeout_add_local_once(
            pause,
            glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move || {
                    pane.imp().live.take();
                    pane.look_at_changes();
                }
            ),
        );
        imp.live.replace(Some(timer));
    }

    fn look_at_changes(&self) {
        let imp = self.imp();
        if imp.busy.get() {
            let touched = imp.touched.borrow().iter().flatten().cloned().collect();
            return self.changed_on_disk(touched);
        }
        let Location::Path(dir) = self.location() else { return self.load() };
        let touched = imp.touched.replace(Some(HashSet::new())).filter(|t| t.len() <= 200 && !t.contains(&dir) && t.iter().all(|p| p.parent() == Some(&dir)));
        match touched {
            Some(touched) if imp.failure.borrow().is_none() && !self.is_admin() => self.look_at(touched),
            _ => self.load(),
        }
    }

    /// Reads these files of the folder again, and leaves the others as they are.
    fn look_at(&self, touched: HashSet<PathBuf>) {
        let imp = self.imp();
        imp.busy.set(true);
        let (all, cancel) = (imp.all.borrow().clone(), imp.loading.borrow().clone());
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let paths = touched.clone();
                let read = gio::spawn_blocking(move || {
                    let started = Instant::now();
                    (list::again(&all, &paths), started.elapsed())
                }).await;
                let imp = pane.imp();
                if cancel.is_cancelled() {
                    return; // Someone reads all of it, and is the one who is busy now.
                }
                imp.busy.set(false);
                let Ok((changed, took)) = read else { return pane.load() };
                imp.last_load.set(took);
                imp.tags_read.borrow_mut().retain(|p| !touched.contains(p));
                match changed {
                    Some(all) => {
                        imp.all.replace(Arc::new(all));
                        imp.announce.set(true);
                        pane.publish();
                    }
                    None => pane.wake_thumbnails(),
                }
                pane.read_git();
                pane.check_soon();
            }
        ));
    }

    /// The kernel forgets to tell about some files when there are very many at once. So the names are counted when it is quiet again.
    fn check_soon(&self) {
        let imp = self.imp();
        let turn = imp.check.get() + 1;
        imp.check.set(turn);
        let (dir, cancel) = (self.location(), imp.loading.borrow().clone());
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                glib::timeout_future(Duration::from_secs(2)).await;
                if cancel.is_cancelled() || pane.imp().check.get() != turn {
                    return;
                }
                let known = pane.imp().all.borrow().len();
                let Location::Path(dir) = dir else { return };
                let there = gio::spawn_blocking(move || std::fs::read_dir(dir).ok().map(|d| d.flatten().filter(|e| !e.file_name().as_encoded_bytes().starts_with(ops::TEMP.as_bytes())).count())).await;
                if !cancel.is_cancelled() && pane.imp().check.get() == turn && there.ok().flatten().is_some_and(|n| n != known) {
                    pane.changed_on_disk(vec![]);
                }
            }
        ));
    }

    /// Tags of these files, unless they were read since the last load.
    fn read_tags(&self, mut paths: Vec<PathBuf>) {
        let imp = self.imp();
        paths.retain(|p| imp.tags_read.borrow_mut().insert(p.clone()));
        if paths.is_empty() || !self.on_disk() {
            return;
        }
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let Ok(found) = gio::spawn_blocking(move || paths.into_iter().map(|p| (tags::of(&p), p)).collect::<Vec<_>>()).await else { return };
                let mut changed = false;
                {
                    let mut known = pane.imp().tags.borrow_mut();
                    for (tags, path) in found {
                        changed |= if tags.is_empty() { known.remove(&path).is_some() } else { known.insert(path, tags.clone()) != Some(tags) };
                    }
                }
                if changed {
                    pane.cells(|c| c.queue_draw());
                }
            }
        ));
    }

    /// The branch of the folder on screen, with the commits that are only here and only at the other side.
    pub fn branch(&self) -> Option<(String, Option<(u32, u32)>)> {
        let git = self.imp().git.borrow();
        (!git.branch.is_empty()).then(|| (git.branch.clone(), git.apart))
    }

    /// What git says about a file or folder on screen. None when nothing changed.
    pub fn git_status(&self, entry: &Entry) -> Option<Status> {
        self.imp().git.borrow().files.get(&entry.name).copied()
    }

    /// After a change of our own to what git keeps an eye on.
    pub fn ask_git_again(&self) {
        self.imp().git_asked.take();
        self.read_git();
    }

    /// One git at a time.
    fn read_git(&self) {
        // Its marks go by name, so they need one folder.
        let Location::Path(dir) = self.location() else { return };
        // It reads a whole repository, so a download or a build in it does not start it again at every change.
        let imp = self.imp();
        if imp.git_asked.borrow().as_ref().is_some_and(|(d, t)| *d == dir && (imp.git_busy.get() || t.elapsed() < GIT_REST)) {
            if !imp.git_due.replace(true) {
                glib::timeout_add_local_once(GIT_REST, glib::clone!(#[weak(rename_to = pane)] self, move || {
                    pane.imp().git_due.set(false);
                    if pane.is_mapped() { pane.read_git() }
                }));
            }
            return;
        }
        if imp.git_busy.replace(true) {
            return;
        }
        imp.git_asked.replace(Some((dir.clone(), Instant::now())));
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            async move {
                let asked = dir.clone();
                let found = gio::spawn_blocking(move || git::status(&asked)).await.ok().flatten().unwrap_or_default();
                let imp = pane.imp();
                imp.git_busy.set(false);
                imp.git_asked.replace(Some((dir.clone(), Instant::now())));
                if pane.location() != Location::Path(dir) {
                    return pane.read_git(); // Someone moved on in the meantime.
                }
                if *imp.git.borrow() != found {
                    imp.git.replace(found);
                    pane.cells(|c| c.queue_draw());
                    if let Some(window) = pane.window() {
                        window.queue_status();
                    }
                }
            }
        ));
    }

    /// Asks for the password of the archive on screen, then reads it.
    fn unlock(&self) {
        let (Some(window), Location::Archive { file, .. }) = (self.window(), self.location()) else { return };
        let pane = self.downgrade();
        crate::tools::ask_password(&window, &file, move |_| if let Some(pane) = pane.upgrade() {
            pane.reload()
        });
    }

    pub fn connect(&self, signal: &str, f: impl Fn(&Self) + 'static) -> glib::SignalHandlerId {
        self.connect_local(signal, false, move |v| {
            f(&v[0].get::<Self>().unwrap());
            None
        })
    }
}

/// The search is told about hidden folders in its own words, which the search field need not show.
fn as_asked(at: &Location) -> Location {
    match at {
        Location::Search { root, query, contents, how } if settings::get().show_hidden => Location::Search { root: root.clone(), query: format!("{query} hidden:yes"), contents: *contents, how: *how },
        _ => at.clone(),
    }
}

fn changed_at(dir: &Path) -> Option<std::time::SystemTime> {
    dir.metadata().and_then(|m| m.modified()).ok()
}

/// What is selected.
impl Pane {
    /// What is selected, in the order it is shown.
    pub fn selected(&self) -> Rc<Vec<Arc<Entry>>> {
        self.imp().list.selected()
    }

    pub fn selected_count(&self) -> usize {
        self.imp().list.selection().size() as usize
    }

    pub fn one_selected(&self) -> Option<Arc<Entry>> {
        let set = self.imp().list.selection();
        if set.size() == 1 { self.imp().list.entries().get(set.minimum() as usize).cloned() } else { None }
    }

    fn only_folders(&self) -> bool {
        let n = self.selected_count();
        // More tabs than this is never what someone meant.
        n > 0 && n <= 20 && self.selected().iter().all(|e| e.is_dir())
    }

    /// Whether the folder is on another computer.
    pub fn is_far(&self) -> bool {
        self.imp().far.get()
    }

    /// How many entries are shown, after hiding and filtering.
    pub fn entries(&self) -> Vec<Arc<Entry>> {
        self.imp().list.entries().to_vec()
    }

    pub fn entry_count(&self) -> usize {
        self.imp().list.entries().len()
    }

    /// Whether the rows are files with real paths, not the inside of an archive.
    pub fn on_disk(&self) -> bool {
        !matches!(self.location(), Location::Archive { .. } | Location::Home)
    }

    pub fn select_rows(&self, rows: &[u32]) {
        let set = gtk::Bitset::new_empty();
        rows.iter().for_each(|&r| _ = set.add(r));
        self.select_set(&set);
    }

    fn select_set(&self, set: &gtk::Bitset) {
        self.imp().list.set_selection(set);
        self.board().follow(set);
    }

    /// Selects these files, now or when the rows come in, without the glow new files get.
    fn point_at(&self, names: Vec<OsString>) {
        if self.imp().arriving.get().is_some() {
            self.imp().left.borrow_mut().insert(self.location(), names);
        } else if let Some(row) = self.pick_names(&names.into_iter().collect()) {
            self.board().show_item(row, false, true);
        }
    }

    /// Someone came in with the arrow keys: they need a row to be on.
    fn pick_first(&self) {
        if self.imp().arriving.get().is_some() {
            self.imp().first.set(true);
        } else if self.selected_count() == 0 && self.entry_count() > 0 {
            self.select_rows(&[0]);
        }
    }

    /// Selects what matches and tells where the first one is.
    fn select_where(&self, wanted: impl Fn(&Entry) -> bool) -> Option<u32> {
        let set = gtk::Bitset::new_empty();
        for (i, _) in self.imp().list.entries().iter().enumerate().filter(|(_, e)| wanted(e)) {
            set.add(i as u32);
        }
        self.select_set(&set);
        (set.size() > 0).then(|| set.minimum())
    }

    /// What to pick again when these rows come back.
    fn names_picked(&self) -> Vec<OsString> {
        let mixed = self.lists_many_folders();
        self.selected().iter().take(500).map(|e| name_in(e, mixed)).collect()
    }

    fn pick_names(&self, names: &HashSet<OsString>) -> Option<u32> {
        let mixed = self.lists_many_folders();
        if names.is_empty() { None } else { self.select_where(|e| names.contains(&name_in(e, mixed))) }
    }

    /// Selects these files and brings them into view, now or as soon as they appear on the disk.
    pub fn select_names(&self, names: &[OsString]) {
        self.imp().expected.replace(names.iter().cloned().collect());
        if self.imp().arriving.get().is_none() {
            self.meet_expected();
        }
    }

    /// After a job: selects what it made, when this is the folder it was made in.
    pub fn select_made(&self, made: &[PathBuf]) {
        let at = self.location();
        if let Location::Below(root) = &at {
            let made: Vec<OsString> = made.iter().filter(|p| p.starts_with(root)).map(|p| p.clone().into()).collect();
            if !made.is_empty() && self.imp().renaming.borrow().is_none() {
                self.select_names(&made);
            }
            return;
        }
        let packed = if let Location::Archive { file, inner } = &at { Some(file.join(inner)) } else { None };
        let here = at.folder().or(packed.as_deref());
        let names: Vec<_> = made.iter().filter(|p| p.parent() == here).filter_map(|p| p.file_name().map(Into::into)).collect();
        // While the next name is being edited, the selection stays with it.
        if here.is_some() && !names.is_empty() && self.imp().renaming.borrow().is_none() {
            self.select_names(&names);
        }
    }

    fn meet_expected(&self) {
        let imp = self.imp();
        let mixed = self.lists_many_folders();
        let here: HashSet<OsString> = {
            let expected = imp.expected.borrow();
            if expected.is_empty() {
                return;
            }
            imp.list.entries().iter().map(|e| name_in(e, mixed)).filter(|n| expected.contains(n)).collect()
        };
        if let Some(first) = self.pick_names(&here) {
            imp.expected.borrow_mut().retain(|n| !here.contains(n));
            self.scroll_to(first, false);
            // The rows exist only after the next layout.
            glib::idle_add_local_once(glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move || pane.cells(|c| if c.entry().is_some_and(|e| here.contains(&name_in(&e, mixed))) {
                    c.flash()
                })
            ));
        }
    }

    pub fn invert_selection(&self) {
        let set = self.imp().list.all();
        set.subtract(&self.imp().list.selection());
        self.select_set(&set);
    }

    fn copy_selected(&self, cut: bool) {
        let paths: Vec<_> = self.selected().iter().map(|e| e.path()).collect();
        clipboard::set_files(&paths, cut);
    }

    /// The selected paths, or the folder's own when nothing is selected.
    fn copy_path(&self) {
        let mut paths: Vec<_> = self.selected().iter().map(|e| e.path().to_string_lossy().into_owned()).collect();
        if paths.is_empty() {
            paths.extend(self.location().folder().map(|p| p.to_string_lossy().into_owned()));
        }
        if let (false, Some(window)) = (paths.is_empty(), self.window()) {
            clipboard::set_text(&paths.join("\n"));
            window.toast(if paths.len() == 1 { t!("Path copied") } else { t!("Paths copied") });
        }
    }

    fn window(&self) -> Option<crate::window::Window> {
        self.root().and_downcast()
    }

    /// Whether this is about choosing files, not about working with them.
    fn is_choosing(&self) -> bool {
        self.window().is_some_and(|w| w.chooser().is_some())
    }

    /// With one click a file would be chosen before anyone has looked at it.
    fn one_click(&self) -> bool {
        settings::get().single_click && !self.is_choosing()
    }
}

/// What the rows look like and in which order.
impl Pane {
    pub fn view(&self) -> ViewMode {
        self.imp().view.get()
    }

    pub fn sort(&self) -> Sort {
        self.imp().sort.get()
    }

    /// Remembered for this folder.
    pub fn set_view(&self, view: ViewMode) {
        if let Some(host) = self.imp().host.upgrade() {
            return host.set_view(view);
        }
        let (old, view) = (self.view(), self.allowed(view));
        if old == view {
            return;
        }
        look::update(&self.location(), |l| l.view = Some(view));
        // Rows are read again on the way out of the columns, and photos leave out most files.
        let from = self.acting();
        let picked = from.names_picked();
        let focused = self.has_list_focus();
        self.close_strip();
        self.use_view(view);
        if old == ViewMode::Columns {
            self.imp().left.borrow_mut().insert(self.location(), picked);
            self.imp().arriving.set(Some(Way::In));
            self.load();
        } else if !self.open_strip(picked) && (old == ViewMode::Photos || view == ViewMode::Photos) {
            self.publish();
        }
        if focused {
            self.acting().focus_list();
        }
        self.emit_by_name::<()>("selection-changed", &[]);
    }

    pub fn group(&self) -> GroupBy {
        self.imp().group.get()
    }

    /// Remembered for this folder.
    pub fn set_group(&self, group: GroupBy) {
        if self.group() != group {
            look::update(&self.location(), |l| l.group = Some(group));
            self.imp().group.set(group);
            self.board().unfold_quietly();
            self.publish();
        }
    }

    pub fn can_zoom(&self) -> bool {
        matches!(self.view(), ViewMode::Grid | ViewMode::Photos)
    }

    pub fn check_boxes(&self) -> bool {
        self.imp().check_boxes.get()
    }

    /// Remembered for this folder.
    pub fn set_sort(&self, sort: Sort) {
        if self.sort() != sort {
            look::update(&self.location(), |l| l.sort = Some(sort));
            self.use_sort(sort);
            self.publish();
        }
    }

    pub fn change_sort(&self, change: impl FnOnce(&mut Sort)) {
        let mut sort = self.sort();
        change(&mut sort);
        self.set_sort(sort);
    }

    /// The same column again turns the order around. Dates and sizes start with the newest and largest.
    pub fn sort_by(&self, by: SortBy) {
        self.change_sort(|s| {
            s.descending = if s.by == by { !s.descending } else { by.starts_high() };
            s.by = by;
            s.then = None;
        });
    }

    /// Among the files that the sorted column finds equal. The same column again turns it around.
    pub fn then_by(&self, by: SortBy) {
        self.change_sort(|s| {
            if s.by != by {
                s.then = Some((by, s.then.filter(|t| t.0 == by).map_or(by.starts_high(), |t| !t.1)));
            }
        });
    }

    fn use_sort(&self, sort: Sort) {
        self.imp().sort.set(sort);
        if let Some(header) = &*self.imp().header.borrow() {
            header.show_sort();
        }
    }

    /// The view and order this folder was last seen in.
    /// How it looks now, whether that was chosen here or is what every folder looks like.
    pub fn look(&self) -> Look {
        let pane = self.root_pane();
        let imp = pane.imp();
        pane.follow_preferences();
        Look { view: Some(pane.view()), sort: Some(pane.sort()), group: Some(imp.group.get()), columns: Some(imp.columns.borrow().clone()) }
    }

    fn take_look(&self) {
        let (look, prefs) = (look::get(&self.location()), settings::get());
        self.imp().group.set(look.group.unwrap_or(prefs.group));
        self.imp().columns.replace(look.columns.unwrap_or_else(|| prefs.columns.clone()));
        self.use_sort(look::sort(&self.location()));
        // The columns view is moved in and out of as a whole.
        if self.imp().host.upgrade().is_none() && self.imp().strip.borrow().is_none() {
            self.use_view(self.remembered(look.view));
        }
    }

    fn preferences_changed(&self) {
        let (imp, now) = (self.imp(), settings::get());
        let was = imp.prefs.replace(now.clone());
        // Most changes are about other things: the width of the sidebar, the size of a window.
        let seen = |s: &settings::Settings| (s.view, s.sort, s.group, s.columns.clone(), s.icon_size, s.thumbnails, s.check_boxes, s.show_hidden, (s.folder_sizes, s.folder_previews, s.theme, s.accent.clone()));
        if seen(&was) == seen(&now) {
            return;
        }
        if !self.is_mapped() {
            imp.behind.borrow_mut().get_or_insert(was);
            return;
        }
        // A new choice counts for what is on screen, even in a folder that had a look of its own.
        if was.view != now.view && imp.host.upgrade().is_none() {
            self.set_view(now.view);
        }
        if was.sort != now.sort {
            self.set_sort(now.sort);
        }
        if was.group != now.group {
            self.set_group(now.group);
        }
        self.use_preferences(&was, &now);
    }

    fn follow_preferences(&self) {
        let was = self.imp().behind.take();
        if let Some(was) = was {
            self.use_preferences(&was, &settings::get());
        }
    }

    fn use_preferences(&self, was: &settings::Settings, now: &settings::Settings) {
        let imp = self.imp();
        if imp.icon_size.replace(now.icon_size) != now.icon_size || imp.thumbnails.replace(now.thumbnails) != now.thumbnails || imp.check_boxes.replace(now.check_boxes) != now.check_boxes {
            self.resized();
            self.columns_changed();
        }
        if imp.strip.borrow().is_some() {
            return; // Each column hears of the change itself.
        }
        let old = (self.view(), self.sort(), self.group());
        self.take_look();
        if old.0 != ViewMode::Columns && self.open_strip(vec![]) {
            return;
        }
        self.columns_changed();
        self.cells(|c| c.restyle());
        // A search only looks into hidden folders when told to.
        if was.show_hidden != now.show_hidden && matches!(self.location(), Location::Search { .. } | Location::Below(_)) {
            self.load();
        }
        if was.show_hidden != now.show_hidden || old != (self.view(), self.sort(), self.group()) { self.publish() } else { self.wake_thumbnails() }
    }

    fn zoom(&self, by: i32) {
        let now = self.icon_size();
        let new = match by {
            0 => settings::Settings::default().icon_size,
            1 => ICON_SIZES.into_iter().find(|&s| s > now).unwrap_or(now),
            _ => ICON_SIZES.into_iter().rev().find(|&s| s < now).unwrap_or(now),
        };
        match self.window() {
            Some(window) => size_icons(&window, new),
            None => settings::update(|s| s.icon_size = new),
        }
    }

    /// While fingers pinch: here and at once, saved when they lift.
    fn pinched(&self, size: i32) {
        if self.imp().icon_size.replace(size) != size {
            self.resized();
            self.columns_changed();
        }
    }

    pub fn icon_size(&self) -> i32 {
        self.imp().icon_size.get()
    }

    fn shows_thumbnails(&self) -> bool {
        self.imp().thumbnails.get() && self.on_disk()
    }

    /// Letters like git's own, shown behind the names.
    fn git_mark(&self, entry: &Entry) -> Option<char> {
        Some(match self.imp().git.borrow().files.get(&entry.name)? {
            Status::Ignored => return None,
            Status::New => '?',
            Status::Staged => 'A',
            Status::Modified => 'M',
            Status::Conflict => 'U',
        })
    }

    /// In words, what the small marks at a file's icon and name mean.
    fn marks_say(&self, entry: &Entry) -> Vec<String> {
        let mut all: Vec<String> = vec![];
        let state = if entry.broken { Some(t!("The file this link leads to is gone")) } else if entry.is_link { Some(t!("Link")) } else { self.is_locked(entry).then_some(t!("You are not allowed to read this")) };
        all.extend(state.map(Into::into));
        if entry.is_dir() && self.on_disk() && crate::transfers::is_shared(&entry.path()) {
            all.push(t!("Shared in the network").into());
        }
        all.extend(self.mark_of(entry).map(|m| m.says().into()));
        let tags: Vec<&str> = self.tags_of(entry).iter().filter_map(|t| tags::TAGS.get(*t as usize).map(|t| tr(t))).collect();
        if !tags.is_empty() {
            all.push(t!("Tags: {tags}", tags = tags.join(", ")));
        }
        all.extend(self.git_mark(entry).map(|m| match m {
            '?' => t!("Git: new, not added yet"),
            'A' => t!("Git: added for the next commit"),
            'M' => t!("Git: changed since the last commit"),
            _ => t!("Git: in conflict"),
        }.into()));
        all
    }

    fn tags_of(&self, entry: &Entry) -> Vec<u8> {
        let tags = self.imp().tags.borrow();
        if tags.is_empty() { vec![] } else { tags.get(&entry.path()).cloned().unwrap_or_default() }
    }

    pub fn set_marks(&self, marks: HashMap<OsString, crate::compare::Mark>) {
        self.imp().marks.replace(marks);
        self.cells(|c| c.queue_draw());
    }

    pub fn redraw(&self) {
        self.cells(|c| c.queue_draw());
    }

    pub fn mark_of(&self, entry: &Entry) -> Option<crate::compare::Mark> {
        self.imp().marks.borrow().get(&entry.name).copied()
    }

    fn is_cut(&self, entry: &Entry) -> bool {
        let cut = self.imp().cut.borrow();
        !cut.is_empty() && cut.contains(&entry.path())
    }

    /// By the permission bits alone: asking the kernel would mean disk access for every row.
    fn is_locked(&self, entry: &Entry) -> bool {
        thread_local! {
            static ME: (u32, Vec<u32>) = {
                // SAFETY: plain getters; the buffer is as long as the count passed with it.
                unsafe {
                    let mut groups = vec![0; libc::getgroups(0, std::ptr::null_mut()).max(0) as usize];
                    let n = libc::getgroups(groups.len() as i32, groups.as_mut_ptr()).max(0);
                    groups.truncate(n as usize);
                    groups.push(libc::getegid());
                    (libc::geteuid(), groups)
                }
            };
        }
        if !self.on_disk() || entry.broken {
            return false;
        }
        ME.with(|(uid, groups)| {
            let shift = if entry.uid == *uid { 6 } else if groups.contains(&entry.gid) { 3 } else { 0 };
            let need = if entry.is_dir() { 0o5 } else { 0o4 };
            *uid != 0 && (entry.mode >> shift) & need != need
        })
    }

    #[allow(deprecated)] // The replacement needs a newer GTK than our floor.
    pub fn accent(&self) -> gdk::RGBA {
        self.style_context().lookup_color("accent_bg_color").unwrap_or(gdk::RGBA::WHITE)
    }

    #[allow(deprecated)] // As above. The colours are named in tools.css.
    fn tag_color(&self, tag: u8) -> gdk::RGBA {
        let name = tags::TAGS.get(tag as usize).map_or("Gray".into(), |t| t.to_lowercase());
        self.style_context().lookup_color(&format!("tag_{name}")).unwrap_or(gdk::RGBA::WHITE)
    }

    fn date(&self, seconds: i64) -> String {
        let (Ok(then), Ok(now)) = (glib::DateTime::from_unix_local(seconds), glib::DateTime::now_local()) else { return String::new() };
        let day = |d: &glib::DateTime| (d.year(), d.day_of_year());
        let format = if day(&then) == day(&now) {
            t!("Today %H:%M")
        } else if now.add_days(-1).is_ok_and(|y| day(&y) == day(&then)) {
            t!("Yesterday %H:%M")
        } else if then.year() == now.year() {
            t!("%-d %b, %H:%M")
        } else {
            t!("%-d %b %Y")
        };
        crate::lang::date(&then, format)
    }

    /// A trash can renames files that share a name; people look for the old one.
    fn shown_name(&self, entry: &Entry) -> String {
        let origins = self.imp().origins.borrow();
        let old = if origins.is_empty() { None } else { origins.get(&entry.path()).and_then(|p| p.file_name()) };
        old.unwrap_or(&entry.name).to_string_lossy().into_owned()
    }

    fn folder_label(&self, entry: &Entry) -> String {
        let origins = self.imp().origins.borrow();
        let dir = if origins.is_empty() { None } else { origins.get(&entry.path()).and_then(|p| p.parent()) };
        let at = self.imp().at.borrow();
        let root = if let Location::Search { root, .. } | Location::Below(root) = &*at && !self.is_everywhere() { Some(root.as_path()) } else { None };
        folder_name(dir.unwrap_or(&entry.dir), root)
    }

    /// One list of all files of a folder and the folders in it.
    pub fn is_flat(&self) -> bool {
        matches!(*self.imp().at.borrow(), Location::Below(_))
    }

    fn toggle_below(&self) {
        match self.location() {
            Location::Below(root) => {
                let to = Location::Path(root);
                if self.root_pane().imp().back.borrow().last() == Some(&to) { self.back() } else { self.navigate(&to) }
            }
            Location::Path(folder) => self.navigate(&Location::Below(folder)),
            _ => {}
        }
    }
}

/// At once in the panes on the screen, everywhere else when it has come to rest.
pub fn size_icons(window: &crate::window::Window, size: i32) {
    window.panes().iter().for_each(|p| p.pinched(size));
    settings::icon_size_soon(size);
}

/// How a row is told from the others: by name, or by the whole path where many folders are mixed.
fn name_in(entry: &Entry, mixed: bool) -> OsString {
    if mixed { entry.path().into() } else { entry.name.clone() }
}

/// A folder as people say it: from `root` on when it is in there, else from home on.
fn folder_name(dir: &Path, root: Option<&Path>) -> String {
    if let Some(rest) = root.and_then(|r| dir.strip_prefix(r).ok()) {
        return if rest.as_os_str().is_empty() { t!("Here").into() } else { rest.to_string_lossy().into_owned() };
    }
    match dir.strip_prefix(glib::home_dir()) {
        Ok(rest) if rest.as_os_str().is_empty() => t!("Home").into(),
        Ok(rest) => rest.to_string_lossy().into_owned(),
        Err(_) => dir.to_string_lossy().into_owned(),
    }
}

/// Graphics drivers leave a hundred megabytes of freed memory behind when they start, and so does a huge
/// folder that was left. The system gets it back once things are quiet.
pub fn give_memory_back() {
    thread_local!(static DUE: RefCell<Option<glib::SourceId>> = RefCell::default());
    let timer = glib::timeout_add_local_once(Duration::from_secs(3), || {
        DUE.take();
        // SAFETY: takes no pointers, and may be called from any thread.
        #[cfg(target_env = "gnu")]
        gio::spawn_blocking(|| unsafe { libc::malloc_trim(0) });
    });
    if let Some(old) = DUE.replace(Some(timer)) {
        old.remove();
    }
}
