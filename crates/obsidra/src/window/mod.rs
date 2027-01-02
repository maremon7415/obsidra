//! The window: header, sidebar, tabs, panes, status.

mod header;
mod pane_ext;
mod tab;

use obsidra_core::{mark, t, tn};
pub use pane_ext::PaneExt;
pub use tab::Tab;

use crate::actions::{self, Action};
use crate::chooser::Chooser;
use crate::pane::Pane;
use crate::pathbar::PathBar;
use crate::places;
use crate::preview::{Quick, SidePreview};
use crate::session;
use crate::settings;
use crate::shelf;
use crate::sidebar::Sidebar;
use crate::transfers;
use crate::ui::{self, Meter};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::{Location, below, format, lang, list, ops::Request, search};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const ACTIONS: &[Action] = &[
    Action { name: "home", label: mark!("Home"), group: mark!("Go"), icon: "user-home-symbolic", keys: &["<Alt>Home"], run: |w| w.go(&Location::Home), enabled: None },
    Action { name: "edit-path", label: mark!("Type a path"), group: mark!("Go"), icon: "obsidra-path-symbolic", keys: &["<Ctrl>l"], run: |w| w.pathbar().edit(), enabled: None },
    Action { name: "search", label: mark!("Search"), group: mark!("Go"), icon: "system-search-symbolic", keys: &["<Ctrl>f"], run: |w| w.pathbar().toggle_search(), enabled: None },
    Action { name: "search-everywhere", label: mark!("Search everywhere"), group: mark!("Go"), icon: "obsidra-search-everywhere-symbolic", keys: &["<Ctrl><Shift>f"], run: |w| w.pathbar().search_everywhere(), enabled: None },
    Action { name: "palette", label: mark!("Find a command or place"), group: mark!("Go"), icon: "obsidra-palette-symbolic", keys: &["<Ctrl>k", "<Ctrl><Shift>p"], run: crate::palette::present, enabled: None },
    Action { name: "connect", label: mark!("Connect to server"), group: mark!("Go"), icon: "network-server-symbolic", keys: &[], run: crate::connect::present, enabled: None },
    Action { name: "new-window", label: mark!("New window"), group: mark!("Tabs and windows"), icon: "window-new-symbolic", keys: &["<Ctrl>n"], run: |w| w.new_window(), enabled: None },
    Action { name: "new-tab", label: mark!("New tab"), group: mark!("Tabs and windows"), icon: "tab-new-symbolic", keys: &["<Ctrl>t"], run: |w| w.open_tab(&w.pane().location()), enabled: None },
    Action { name: "close-tab", label: mark!("Close tab"), group: mark!("Tabs and windows"), icon: "obsidra-tab-close-symbolic", keys: &["<Ctrl>w"], run: |w| w.with_page(|tabs, page| tabs.close_page(page)), enabled: None },
    Action { name: "close-other-tabs", label: mark!("Close other tabs"), group: mark!("Tabs and windows"), icon: "obsidra-tab-close-others-symbolic", keys: &[], run: |w| w.with_page(|tabs, page| tabs.close_other_pages(page)), enabled: Some(|w| w.imp().tabs.n_pages() > 1) },
    Action { name: "reopen-tab", label: mark!("Reopen closed tab"), group: mark!("Tabs and windows"), icon: "obsidra-tab-reopen-symbolic", keys: &["<Ctrl><Shift>t"], run: |w| w.reopen_tab(), enabled: Some(|w| !w.imp().closed.borrow().is_empty()) },
    Action { name: "duplicate-tab", label: mark!("Duplicate tab"), group: mark!("Tabs and windows"), icon: "obsidra-tab-duplicate-symbolic", keys: &[], run: |w| w.duplicate_tab(), enabled: None },
    Action { name: "pin-tab", label: mark!("Pin or unpin tab"), group: mark!("Tabs and windows"), icon: "obsidra-tab-pin-symbolic", keys: &[], run: |w| w.with_page(|tabs, page| tabs.set_page_pinned(page, !page.is_pinned())), enabled: None },
    Action { name: "rename-tab", label: mark!("Name this tab…"), group: mark!("Tabs and windows"), icon: "obsidra-rename-symbolic", keys: &[], run: |w| w.rename_tab(), enabled: Some(|w| w.imp().tabs.n_pages() > 1) },
    Action { name: "tab-to-window", label: mark!("Move tab to a new window"), group: mark!("Tabs and windows"), icon: "obsidra-tab-to-window-symbolic", keys: &[], run: |w| w.tab_to_window(), enabled: Some(|w| w.imp().tabs.n_pages() > 1) },
    Action { name: "split", label: mark!("Split view"), group: mark!("Two panes"), icon: "view-dual-symbolic", keys: &["F3"], run: |w| w.split(), enabled: None },
    Action { name: "switch-pane", label: mark!("Switch to the other pane"), group: mark!("Two panes"), icon: "obsidra-switch-pane-symbolic", keys: &["F6"], run: |w| { w.tab().switch(); w.arrived() }, enabled: Some(|w| w.other_folder().is_some() || w.tab().other().is_some()) },
    Action { name: "copy-across", label: mark!("Copy to the other pane"), group: mark!("Two panes"), icon: "obsidra-copy-across-symbolic", keys: &["<Shift>F5"], run: |w| w.across(|sources, to| Request::Copy { sources, to }), enabled: Some(Window::can_cross) },
    Action { name: "move-across", label: mark!("Move to the other pane"), group: mark!("Two panes"), icon: "obsidra-move-across-symbolic", keys: &["<Shift>F6", "F8"], run: |w| w.across(|sources, to| Request::Move { sources, to }), enabled: Some(Window::can_cross) },
    Action { name: "compare-panes", label: mark!("Compare panes"), group: mark!("Two panes"), icon: "obsidra-compare-panes-symbolic", keys: &["<Ctrl><Alt>m"], run: |w| w.tab().toggle_compare(), enabled: Some(crate::compare::possible) },
    Action { name: "preview", label: mark!("Quick look"), group: mark!("View"), icon: "view-reveal-symbolic", keys: &["space"], run: |w| w.quick().toggle(), enabled: Some(|w| w.quick().is_open() || !w.pane().selected().is_empty()) },
    Action { name: "compare", label: mark!("Compare the two files"), group: mark!("View"), icon: "obsidra-compare-files-symbolic", keys: &["<Ctrl><Alt>b"], run: |w| w.quick().compare(), enabled: Some(|w| w.pane().on_disk() && crate::preview::compare::can(&w.pane().selected())) },
    Action { name: "side-preview", label: mark!("Preview pane"), group: mark!("View"), icon: "sidebar-show-right-symbolic", keys: &["<Alt>p"], run: |_| settings::update(|s| s.show_preview = !s.show_preview), enabled: None },
    Action { name: "sidebar", label: mark!("Sidebar"), group: mark!("View"), icon: "sidebar-show-symbolic", keys: &["F9"], run: |w| w.toggle_sidebar(), enabled: None },
    Action { name: "terminal", label: mark!("Terminal panel"), group: mark!("View"), icon: "utilities-terminal-symbolic", keys: &["F4"], run: |w| w.tab().toggle_console(), enabled: None },
    Action { name: "focus-terminal", label: mark!("Switch between files and terminal"), group: mark!("View"), icon: "obsidra-terminal-focus-symbolic", keys: &["<Ctrl><Shift>F4"], run: |w| w.focus_terminal(), enabled: Some(|w| w.tab().console().is_some_and(|c| c.is_open())) },
    Action { name: "folder-tree", label: mark!("Folder tree"), group: mark!("View"), icon: "obsidra-tree-symbolic", keys: &["F7"], run: |w| w.toggle_tree(), enabled: None },
    Action { name: "shelf", label: mark!("Shelf"), group: mark!("View"), icon: "obsidra-shelf-symbolic", keys: &[], run: |w| w.toggle_shelf(), enabled: None },
    Action { name: "add-to-shelf", label: mark!("Put on the shelf"), group: mark!("Files"), icon: "obsidra-shelf-add-symbolic", keys: &["<Ctrl><Shift>s"], run: |w| {
        shelf::add(w.pane().selected().iter().map(|e| e.path()).collect());
        w.uncover_sidebar();
    }, enabled: Some(|w| w.pane().on_disk() && w.pane().location() != Location::Trash && !w.pane().selected().is_empty()) },
    Action { name: "folder-icon", label: mark!("Folder icon and colour…"), group: mark!("Folders"), icon: "obsidra-folder-look-symbolic", keys: &[], run: crate::folder_look::choose, enabled: Some(crate::folder_look::possible) },
    Action { name: "wallpaper", label: mark!("Set as wallpaper"), group: mark!("Files"), icon: "preferences-desktop-wallpaper-symbolic", keys: &[], run: crate::wallpaper::set, enabled: Some(crate::wallpaper::possible) },
    Action { name: "fullscreen", label: mark!("Full screen"), group: mark!("View"), icon: "view-fullscreen-symbolic", keys: &["F11"], run: |w| w.set_fullscreened(!w.is_fullscreen()), enabled: None },
    Action { name: "pin-folder", label: mark!("Pin this folder to the sidebar"), group: mark!("Folders"), icon: "view-pin-symbolic", keys: &["<Ctrl>b"], run: |w| w.pin_folder(), enabled: Some(|w| w.pane().location().folder().is_some()) },
    Action { name: "preferences", label: mark!("Preferences"), group: "Obsidra", icon: "emblem-system-symbolic", keys: &["<Ctrl>comma"], run: crate::prefs::present, enabled: None },
    Action { name: "shortcuts", label: mark!("Keyboard shortcuts"), group: "Obsidra", icon: "preferences-desktop-keyboard-shortcuts-symbolic", keys: &["<Ctrl>question"], run: crate::prefs::shortcuts, enabled: None },
    Action { name: "about", label: mark!("About Obsidra"), group: "Obsidra", icon: "help-about-symbolic", keys: &[], run: crate::prefs::about, enabled: None },
    Action { name: "quit", label: mark!("Quit"), group: "Obsidra", icon: "application-exit-symbolic", keys: &["<Ctrl>q"], run: |w| w.quit(), enabled: None },
];

#[derive(Default)]
struct Status {
    left: gtk::Label,
    branch: gtk::Label,
    right: gtk::Label,
    meter: OnceCell<Meter>,
}

type Follow = Box<dyn Fn(&Pane)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Window {
        pub tabs: adw::TabView,
        pub toasts: adw::ToastOverlay,
        pub toast: glib::WeakRef<adw::Toast>,
        pub split: adw::OverlaySplitView,
        /// Sits over everything: the quick look lives here.
        pub over: gtk::Overlay,
        pub(super) status: Status,
        pub sidebar: OnceCell<Rc<Sidebar>>,
        pub pathbar: OnceCell<Rc<PathBar>>,
        pub quick: OnceCell<Rc<Quick>>,
        pub side_preview: OnceCell<Rc<SidePreview>>,
        /// Tabs closed in this window, newest last.
        pub closed: RefCell<Vec<session::Tab>>,
        /// The tab whose menu is open; commands on tabs act on it.
        pub menu_page: RefCell<Option<adw::TabPage>>,
        pub status_due: Cell<bool>,
        pub narrow: Cell<bool>,
        pub arrange: OnceCell<Box<dyn Fn(bool)>>,
        /// Header controls that show how the active pane looks.
        pub looks: RefCell<Vec<Follow>>,
        /// Set when this window only lets someone choose files.
        pub chooser: OnceCell<Rc<Chooser>>,
        /// The user agreed to end the programs in the terminals.
        pub ending: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Window {
        const NAME: &'static str = "ObsidraWindow";
        type Type = super::Window;
        type ParentType = adw::ApplicationWindow;
    }

    impl ObjectImpl for Window {}
    impl WidgetImpl for Window {}
    impl WindowImpl for Window {
        fn close_request(&self) -> glib::Propagation {
            let window = self.obj();
            if let Some(chooser) = window.chooser() {
                chooser.finish(&window, None);
                return self.parent_close_request();
            }
            if transfers::is_busy() && window.application().is_some_and(|a| all(&a).len() == 1) {
                window.quit();
                return glib::Propagation::Stop;
            }
            let running = window.programs();
            if !running.is_empty() && !self.ending.get() {
                glib::spawn_future_local(glib::clone!(#[weak] window, async move {
                    if window.end_programs(&running, t!("Close this window?"), t!("Close window")).await {
                        window.imp().ending.set(true);
                        window.close();
                    }
                }));
                return glib::Propagation::Stop;
            }
            // Cloud drives go with the last window, but not before their files are uploaded.
            let last = window.application().is_some_and(|a| all(&a).len() == 1);
            if last && crate::cloud::is_open() {
                glib::spawn_future_local(glib::clone!(#[weak] window, async move {
                    if crate::cloud::may_quit(&window).await {
                        window.close();
                    }
                }));
                return glib::Propagation::Stop;
            }
            settings::update(|s| {
                s.maximized = window.is_maximized();
                if !s.maximized && !window.is_fullscreen() {
                    s.window_size = (window.width(), window.height());
                }
            });
            session::save();
            self.parent_close_request()
        }
    }
    impl ApplicationWindowImpl for Window {}
    impl AdwApplicationWindowImpl for Window {}
}

glib::wrapper! {
    pub struct Window(ObjectSubclass<imp::Window>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        Self::make(app, None)
    }

    /// `chooser` turns it into a window for choosing files.
    pub fn make(app: &adw::Application, chooser: Option<Rc<Chooser>>) -> Self {
        let s = settings::get();
        let (size, maximized) = chooser.as_ref().map_or((s.window_size, s.maximized), |c| (c.size(), false));
        let window: Self = glib::Object::builder()
            .property("application", app)
            .property("default-width", size.0)
            .property("default-height", size.1)
            .property("maximized", maximized)
            .property("width-request", 360)
            .property("height-request", 320)
            .property("title", "Obsidra")
            .property("icon-name", crate::APP_ID)
            .build();
        let choosing = chooser.is_some();
        if let Some(chooser) = chooser {
            window.set_title(Some(chooser.title()));
            let _ = window.imp().chooser.set(chooser);
        }
        actions::install(&window);
        if !choosing {
            crate::commands::install(&window);
        }
        window.build();
        window
    }

    pub fn chooser(&self) -> Option<&Rc<Chooser>> {
        self.imp().chooser.get()
    }

    fn build(&self) {
        let imp = self.imp();
        let _ = imp.pathbar.set(PathBar::new(self));
        let _ = imp.sidebar.set(Sidebar::new(self));
        let _ = imp.quick.set(Quick::new(self));
        let _ = imp.side_preview.set(SidePreview::new(self));
        let _ = imp.status.meter.set(Meter::new(64));

        let bar = adw::TabBar::builder().view(&imp.tabs).autohide(true).expand_tabs(false).build();
        // Files can be dropped on a tab. Holding them there brings it to the front.
        bar.setup_extra_drop_target(gdk::DragAction::COPY | gdk::DragAction::MOVE, &[gdk::FileList::static_type()]);
        bar.connect_extra_drag_drop(glib::clone!(#[weak(rename_to = window)] self, #[upgrade_or] false, move |_, page, value| {
            page.child().downcast_ref::<Tab>().is_some_and(|tab| places::drop_files(&window, value, tab.pane().location(), ui::held_keys(&tab.pane())))
        }));
        self.build_tabs();
        let listing = gtk::Box::builder().hexpand(true).vexpand(true).build();
        imp.tabs.set_hexpand(true);
        listing.append(&imp.tabs);
        listing.append(&imp.side_preview.get().unwrap().widget);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["content"]).build();
        content.append(&bar);
        content.append(&self.pathbar().filters);
        content.append(&listing);
        if self.chooser().is_none() {
            content.append(&self.build_status());
        }

        let split = &imp.split;
        split.set_content(Some(&content));
        split.set_sidebar(Some(&self.build_side()));
        split.set_show_sidebar(settings::get().show_sidebar);
        split.set_vexpand(true);
        self.sidebar_width(settings::get().sidebar_width);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let (header, arrange) = header::build(self);
        let _ = imp.arrange.set(Box::new(arrange));
        // SAFETY: a plain getter.
        if self.chooser().is_none() && unsafe { libc::geteuid() } == 0 {
            page.append(&root_warning());
        }
        page.append(&header);
        page.append(split);
        if let Some(chooser) = self.chooser() {
            let status = &imp.status;
            page.append(&chooser.build(self, &status.left, &status.right));
        }
        imp.toasts.set_child(Some(&page));
        imp.over.set_child(Some(&imp.toasts));
        imp.over.add_overlay(&imp.quick.get().unwrap().widget);
        self.set_content(Some(&imp.over));
        self.breakpoints();
        self.typing_first();
        self.connect_is_active_notify(|w| if w.is_active() { w.queue_status() });
        self.connect_fullscreened_notify(|w| if w.is_fullscreen() { w.add_css_class("fullscreen") } else { w.remove_css_class("fullscreen") });
    }

    fn build_side(&self) -> gtk::Box {
        let side = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        side.append(&self.sidebar().widget);
        self.sidebar().widget.set_hexpand(true);
        let grip = gtk::Box::builder().css_classes(["grip"]).width_request(6).build();
        grip.set_cursor_from_name(Some("col-resize"));
        let drag = gtk::GestureDrag::new();
        // The grip moves with the edge it drags, so each offset adds to the width it has by now.
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = window)] self, move |_, x, _| {
            let now = window.imp().split.max_sidebar_width() as i32;
            window.sidebar_width((now + x as i32).clamp(170, 400));
        }));
        drag.connect_drag_end(glib::clone!(#[weak(rename_to = window)] self, move |_, _, _| settings::update(|s| s.sidebar_width = window.imp().split.max_sidebar_width() as i32)));
        grip.add_controller(drag);
        side.append(&grip);
        side
    }

    fn sidebar_width(&self, width: i32) {
        // Both ends pinned to one width: the split view would otherwise scale it with the window.
        let split = &self.imp().split;
        split.set_min_sidebar_width(width.min(split.max_sidebar_width() as i32) as f64);
        split.set_max_sidebar_width(width as f64);
        split.set_min_sidebar_width(width as f64);
    }

    fn build_status(&self) -> gtk::Box {
        let status = &self.imp().status;
        let bar = gtk::Box::builder().spacing(10).css_classes(["status"]).build();
        status.left.set_hexpand(true);
        status.left.set_xalign(0.0);
        status.left.set_ellipsize(gtk::pango::EllipsizeMode::End);
        bar.append(&status.left);
        // A long name must not push the rest away.
        status.branch.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        status.branch.set_max_width_chars(40);
        let branch = gtk::Box::builder().spacing(5).build();
        branch.append(&gtk::Image::from_icon_name("obsidra-branch-symbolic"));
        branch.append(&status.branch);
        status.branch.bind_property("visible", &branch, "visible").sync_create().build();
        status.branch.set_visible(false);
        bar.append(&branch);
        bar.append(&status.right);
        bar.append(status.meter.get().unwrap());
        bar
    }

    fn breakpoints(&self) {
        let imp = self.imp();
        let parse = |s: &str| adw::BreakpointCondition::parse(s).expect("a valid condition");
        for (condition, small) in [("max-width: 880px", false), ("max-width: 620px", true)] {
            let point = adw::Breakpoint::new(parse(condition));
            point.add_setter(&imp.split, "collapsed", Some(&true.to_value()));
            point.add_setter(&imp.split, "show-sidebar", Some(&false.to_value()));
            point.connect_apply(glib::clone!(#[weak(rename_to = window)] self, move |_| window.set_narrow(true, small)));
            point.connect_unapply(glib::clone!(#[weak(rename_to = window)] self, move |_| window.set_narrow(false, false)));
            self.add_breakpoint(point);
        }
    }

    fn set_narrow(&self, narrow: bool, small: bool) {
        self.imp().narrow.set(narrow);
        if small { self.add_css_class("small") } else { self.remove_css_class("small") }
        for tab in self.all_tabs() {
            tab.stack_halves(small);
        }
        self.show_side(true);
        if let Some(arrange) = self.imp().arrange.get() {
            arrange(small);
        }
    }

    /// The home page has no files of its own to show at the side.
    pub fn show_side(&self, sliding: bool) {
        let home = self.try_pane().is_some_and(|p| p.location() == Location::Home);
        self.imp().side_preview.get().unwrap().show(settings::get().show_preview && !self.is_narrow() && !home, sliding);
    }

    pub fn is_narrow(&self) -> bool {
        self.imp().narrow.get()
    }

    /// Commands have single keys such as Space, and GTK runs them before a text field sees the key.
    /// So the focused widget is asked first whenever the key could mean something to it.
    fn typing_first(&self) {
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = window)] self, #[upgrade_or] glib::Propagation::Proceed, move |keys, key, _, mods| {
            let Some(focus) = gtk::prelude::GtkWindowExt::focus(&window) else { return glib::Propagation::Proceed };
            if let Some(console) = window.try_tab().and_then(|t| t.console().cloned()).filter(|c| c.has_focus() && !focus.is::<gtk::Button>()) {
                return console.key(keys, key, mods);
            }
            let text = focus.is::<gtk::Text>() || focus.is::<gtk::TextView>();
            let plain = !mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK);
            let outside = plain && focus.ancestor(Pane::static_type()).is_none();
            if (text || outside) && keys.forward(&focus) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        }));
        self.add_controller(keys);
    }

    // ---- tabs

    fn build_tabs(&self) {
        let tabs = &self.imp().tabs;
        let menu = gio::Menu::new();
        for names in [&["duplicate-tab", "rename-tab", "pin-tab", "tab-to-window"][..], &["reopen-tab"], &["close-other-tabs", "close-tab"]] {
            let part = gio::Menu::new();
            for name in names {
                let action = actions::all().find(|a| a.name == *name).unwrap();
                part.append(Some(action.title()), Some(&format!("win.{name}")));
            }
            menu.append_section(None, &part);
        }
        tabs.set_menu_model(Some(&menu));
        tabs.connect_setup_menu(glib::clone!(#[weak(rename_to = window)] self, move |_, page| match page {
            Some(page) => _ = window.imp().menu_page.replace(Some(page.clone())),
            // The menu closes before its command runs.
            None => {
                glib::idle_add_local_once(glib::clone!(#[weak] window, move || _ = window.imp().menu_page.take()));
            }
        }));
        tabs.connect_selected_page_notify(glib::clone!(#[weak(rename_to = window)] self, move |_| window.arrived()));
        tabs.connect_close_page(glib::clone!(#[weak(rename_to = window)] self, #[upgrade_or] glib::Propagation::Proceed, move |tabs, page| {
            let program = page.child().downcast_ref::<Tab>().and_then(|t| t.console()?.program());
            if let Some(program) = program.filter(|_| tabs.n_pages() > 1) {
                glib::spawn_future_local(glib::clone!(#[weak] window, #[strong] tabs, #[strong] page, async move {
                    let sure = window.end_programs(&[program], t!("Close this tab?"), t!("Close tab")).await;
                    if let Some(tab) = page.child().downcast_ref::<Tab>().filter(|_| sure) {
                        window.remember_closed(tab.save(page.is_pinned()));
                    }
                    tabs.close_page_finish(&page, sure);
                    session::save_soon();
                }));
                return glib::Propagation::Stop;
            }
            if let Some(tab) = page.child().downcast_ref::<Tab>() {
                window.remember_closed(tab.save(page.is_pinned()));
            }
            if tabs.n_pages() == 1 {
                // Closing the last tab closes the window, with the tab still in it so the session keeps it.
                tabs.close_page_finish(page, false);
                window.close();
                return glib::Propagation::Stop;
            }
            tabs.close_page_finish(page, true);
            session::save_soon();
            glib::Propagation::Stop
        }));
        tabs.connect_page_detached(glib::clone!(#[weak(rename_to = window)] self, move |tabs, _, _| if tabs.n_pages() == 0 && tabs.is_transferring_page() { window.close() }));
        tabs.connect_page_attached(|_, page, _| {
            if let Some(tab) = page.child().downcast_ref::<Tab>() {
                page.set_title(&tab.title());
            }
        });
        tabs.connect_create_window(glib::clone!(#[weak(rename_to = window)] self, #[upgrade_or] None, move |_| {
            let new = Window::new(&window.application()?.downcast().ok()?);
            new.present();
            Some(new.imp().tabs.clone())
        }));
    }

    fn all_tabs(&self) -> Vec<Tab> {
        let tabs = &self.imp().tabs;
        (0..tabs.n_pages()).filter_map(|i| tabs.nth_page(i).child().downcast().ok()).collect()
    }

    pub fn open_tab(&self, at: &Location) {
        self.open_saved(&session::Tab::from(at), true);
    }

    fn open_saved(&self, saved: &session::Tab, select: bool) {
        let tabs = &self.imp().tabs;
        // Choosing happens in one place.
        if self.chooser().is_some() && tabs.n_pages() > 0 {
            return saved.panes.first().into_iter().for_each(|at| self.go(at));
        }
        let tab = Tab::new(saved, !select);
        tab.stack_halves(self.has_css_class("small"));
        let page = if saved.pinned { tabs.append_pinned(&tab) } else { tabs.append(&tab) };
        page.set_title(&tab.title());
        if select {
            tabs.set_selected_page(&page);
            // Arrow keys belong to the files from the start, not to the first button of the header.
            glib::idle_add_local_once(glib::clone!(#[weak] tab, move || tab.focus_content()));
        }
        session::save_soon();
    }

    /// These instead of the ones that are open. A tab with a running program stays.
    pub fn replace_tabs(&self, new: &session::Tabs) {
        let tabs = &self.imp().tabs;
        let pages = || (0..tabs.n_pages()).map(|i| tabs.nth_page(i)).collect::<Vec<_>>();
        let old = pages();
        let mut opened: Vec<adw::TabPage> = vec![];
        for tab in &new.tabs {
            self.open_saved(tab, false);
            // Pinned ones stand before the others, so the new one is not always the last.
            opened.extend(pages().into_iter().find(|p| !old.contains(p) && !opened.contains(p)));
        }
        let Some(front) = opened.get(new.selected).or(opened.first()) else { return };
        tabs.set_selected_page(front);
        for page in old.iter().filter(|p| p.child().downcast_ref::<Tab>().is_none_or(|t| t.console().and_then(|c| c.program()).is_none())) {
            tabs.set_page_pinned(page, false);
            tabs.close_page(page);
        }
        if let Some(tab) = front.child().downcast_ref::<Tab>() {
            tab.focus_content();
        }
    }

    pub fn all_panes(&self) -> Vec<Pane> {
        self.all_tabs().iter().flat_map(|t| t.panes()).collect()
    }

    pub fn tabs(&self) -> session::Tabs {
        let tabs = &self.imp().tabs;
        let all = (0..tabs.n_pages()).map(|i| tabs.nth_page(i)).filter_map(|p| Some(p.child().downcast_ref::<Tab>()?.save(p.is_pinned()))).collect();
        session::Tabs { tabs: all, selected: tabs.selected_page().map_or(0, |p| tabs.page_position(&p) as usize) }
    }

    pub fn restore(&self, saved: &session::Tabs) {
        for tab in &saved.tabs {
            self.open_saved(tab, false);
        }
        self.select_tab(saved.selected);
    }

    pub fn select_tab(&self, index: usize) {
        let tabs = &self.imp().tabs;
        if index < tabs.n_pages() as usize {
            tabs.set_selected_page(&tabs.nth_page(index as i32));
        }
    }

    fn with_page(&self, f: impl Fn(&adw::TabView, &adw::TabPage)) {
        let page = self.imp().menu_page.take().or_else(|| self.imp().tabs.selected_page());
        if let Some(page) = page {
            f(&self.imp().tabs, &page);
        }
    }

    fn duplicate_tab(&self) {
        self.with_page(|_, page| if let Some(tab) = page.child().downcast_ref::<Tab>() {
            self.open_saved(&tab.save(false), true);
        });
    }

    fn remember_closed(&self, tab: session::Tab) {
        let mut closed = self.imp().closed.borrow_mut();
        closed.push(tab);
        let extra = closed.len().saturating_sub(100);
        closed.drain(..extra);
    }

    fn reopen_tab(&self) {
        let last = self.imp().closed.borrow_mut().pop();
        if let Some(tab) = last {
            self.open_saved(&tab, true);
        }
    }

    fn rename_tab(&self) {
        self.with_page(|_, page| {
            let Some(tab) = page.child().downcast_ref::<Tab>().cloned() else { return };
            let entry = gtk::Entry::builder().text(tab.title()).activates_default(true).build();
            let dialog = adw::AlertDialog::builder().heading(t!("Name this tab")).body(t!("Leave it empty to show the folder's name.")).extra_child(&entry).close_response("cancel").default_response("name").build();
            dialog.add_responses(&[("cancel", t!("Cancel")), ("name", t!("Rename"))]);
            dialog.set_response_appearance("name", adw::ResponseAppearance::Suggested);
            dialog.connect_response(Some("name"), glib::clone!(#[weak] page, #[weak] entry, move |_, _| {
                // The folder's own name, left as it was, is no name of one's own.
                let name = entry.text();
                tab.rename(if name == tab.pane().location().title() { "" } else { &name });
                page.set_title(&tab.title());
                session::save_soon();
            }));
            dialog.present(Some(self));
            entry.grab_focus();
        });
    }

    fn tab_to_window(&self) {
        self.with_page(|tabs, page| {
            let new = Window::new(&self.application().unwrap().downcast().unwrap());
            tabs.transfer_page(page, &new.imp().tabs, 0);
            new.present();
        });
    }

    fn new_window(&self) {
        let new = Window::new(&self.application().unwrap().downcast().unwrap());
        new.open_tab(&self.pane().location());
        new.present();
    }

    fn quit(&self) {
        self.leave(false);
    }

    /// Ends Obsidra and starts it again with the same tabs.
    pub fn restart(&self) {
        self.leave(true);
    }

    fn leave(&self, come_back: bool) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = window)] self, async move {
            let programs: Vec<String> = window.application().iter().flat_map(all).flat_map(|w| w.programs()).collect();
            if (!transfers::is_busy() || window.stop_transfers().await) && (programs.is_empty() || window.end_programs(&programs, t!("Quit Obsidra?"), t!("Quit")).await) && crate::viewer::may_quit().await && crate::cloud::may_quit(&window).await {
                session::save();
                if come_back {
                    crate::lang::come_back();
                }
                if let Some(app) = window.application() {
                    app.quit();
                }
            }
        }));
    }

    async fn stop_transfers(&self) -> bool {
        ui::confirm(self, t!("Quit while files are being transferred?"), t!("What is not finished yet stays undone."), t!("Quit")).await
    }

    /// What runs in the terminals of this window.
    fn programs(&self) -> Vec<String> {
        self.all_tabs().iter().filter_map(|t| t.console()?.program()).collect()
    }

    async fn end_programs(&self, programs: &[String], question: &str, yes: &str) -> bool {
        let body = match programs {
            [one] => t!("“{one}” is still running in the terminal and will be ended.", one),
            many => t!("{count} programs are still running in the terminals and will be ended.", count = many.len()),
        };
        ui::confirm(self, question, &body, yes).await
    }

    fn focus_terminal(&self) {
        match self.tab().console().filter(|c| !c.has_focus()) {
            Some(console) => console.focus(),
            None => self.focus_files(),
        }
    }

    pub fn tab(&self) -> Tab {
        self.try_tab().expect("a window always has a tab")
    }

    /// None only while a window is being put together or taken apart.
    pub fn try_tab(&self) -> Option<Tab> {
        self.imp().tabs.selected_page().and_then(|p| p.child().downcast().ok())
    }

    pub fn focus_files(&self) {
        self.tab().focus_content();
    }

    /// The pane that commands act on.
    pub fn pane(&self) -> Pane {
        self.tab().pane()
    }

    /// None only while a window is being put together or taken apart.
    pub fn try_pane(&self) -> Option<Pane> {
        self.try_tab().map(|t| t.pane())
    }

    /// Every pane on screen: two when the tab is split.
    pub fn panes(&self) -> Vec<Pane> {
        self.imp().tabs.selected_page().and_then(|p| p.child().downcast::<Tab>().ok()).map_or(vec![], |t| t.panes())
    }

    // ---- two panes

    fn split(&self) {
        let at = self.pane().location();
        self.tab().toggle_split(&at);
        if let Some(compare) = self.tab().compare() {
            compare.follow();
        }
        self.arrived();
    }

    fn other_folder(&self) -> Option<PathBuf> {
        self.tab().other()?.location().folder().map(Path::to_owned)
    }

    fn can_cross(&self) -> bool {
        self.other_folder().is_some() && !self.pane().selected().is_empty()
    }

    fn across(&self, request: fn(Vec<PathBuf>, PathBuf) -> Request) {
        if let Some(to) = self.other_folder() {
            transfers::start(self, request(self.pane().selected().iter().map(|e| e.path()).collect(), to));
        }
    }

    // ---- going places

    /// Shows a place in the active pane, and the pane itself when the sidebar covers it.
    pub fn go(&self, to: &Location) {
        self.pane().navigate(to);
        self.close_overlay_sidebar();
    }

    pub fn close_overlay_sidebar(&self) {
        if self.imp().split.is_collapsed() {
            self.imp().split.set_show_sidebar(false);
        }
    }

    /// A folder opens; a file is shown selected in its folder. False when there is nothing there.
    pub async fn go_path(&self, path: &Path) -> bool {
        let path = path.to_owned();
        let Ok(Some((folder, name))) = gio::spawn_blocking(move || place_of(&path)).await else { return false };
        self.go(&Location::Path(folder));
        if let Some(name) = name {
            self.select_when_loaded(vec![name]);
        }
        true
    }

    pub fn show_in_folder(&self, path: &Path) {
        if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            self.go(&Location::Path(folder.into()));
            self.select_when_loaded(vec![name.into()]);
        }
    }

    /// Selects files as soon as the folder being opened has been read.
    pub fn select_when_loaded(&self, names: Vec<std::ffi::OsString>) {
        let id = Rc::new(Cell::new(None));
        let own = id.clone();
        id.set(Some(self.pane().connect("loaded", move |pane| if let Some(id) = own.take() {
            pane.disconnect(id);
            pane.select_names(&names);
            pane.focus_list();
        })));
    }

    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        self.show_toast(toast);
    }

    /// News takes the place of what was said before, instead of waiting behind it.
    pub fn show_toast(&self, toast: adw::Toast) {
        if let Some(old) = self.imp().toast.upgrade() {
            old.dismiss();
        }
        self.imp().toast.set(Some(&toast));
        self.imp().toasts.add_toast(toast);
    }

    pub fn pathbar(&self) -> &Rc<PathBar> {
        self.imp().pathbar.get().expect("built with the window")
    }

    pub fn sidebar(&self) -> &Rc<Sidebar> {
        self.imp().sidebar.get().expect("built with the window")
    }

    pub fn quick(&self) -> &Rc<Quick> {
        self.imp().quick.get().expect("built with the window")
    }

    fn toggle_sidebar(&self) {
        let split = &self.imp().split;
        let show = !split.shows_sidebar();
        split.set_show_sidebar(show);
        if !split.is_collapsed() {
            settings::update(|s| s.show_sidebar = show);
        }
    }

    /// Something in the sidebar was asked for, so it has to be on screen.
    fn uncover_sidebar(&self) {
        if !self.imp().split.shows_sidebar() {
            self.toggle_sidebar();
        }
    }

    fn toggle_tree(&self) {
        let show = !settings::get().show_tree || !self.imp().split.shows_sidebar();
        settings::update(|s| s.show_tree = show);
        if show {
            self.uncover_sidebar();
        }
    }

    fn toggle_shelf(&self) {
        let show = !settings::get().show_shelf || !self.imp().split.shows_sidebar();
        settings::update(|s| s.show_shelf = show);
        if show {
            self.uncover_sidebar();
        }
    }

    fn pin_folder(&self) {
        let Some(folder) = self.pane().location().folder().map(Path::to_owned) else { return };
        if folder.to_str().is_none() {
            return self.toast(t!("This folder's name can't be saved because it is not valid text"));
        }
        if settings::get().bookmarks.contains(&folder) {
            return self.toast(t!("Already pinned"));
        }
        self.toast(&t!("Pinned {folder}", folder = places::label(&folder)));
        settings::update(|s| s.bookmarks.push(folder));
    }

    pub fn empty_trash(&self) {
        transfers::start(self, Request::EmptyTrash);
    }

    // ---- keeping the shell in step with the pane

    /// The active pane shows another place, or another pane became active.
    pub fn arrived(&self) {
        let imp = self.imp();
        let (Some(page), Some(pane)) = (imp.tabs.selected_page(), self.try_pane()) else { return };
        let at = pane.location();
        page.set_title(&self.try_tab().map_or_else(|| at.title(), |t| t.title()));
        page.set_tooltip(&match &at {
            Location::Path(p) => glib::markup_escape_text(&places::short(p)),
            _ => at.title().into(),
        });
        if self.chooser().is_none() {
            self.set_title(Some(&t!("{name} - Obsidra", name = at.title())));
        }
        self.pathbar().follow();
        self.sidebar().follow();
        if let Some(compare) = self.try_tab().and_then(|t| t.compare().cloned()) {
            compare.follow();
        }
        if let Some(console) = self.try_tab().and_then(|t| t.console().cloned()) {
            console.pane_moved();
        }
        if let (Location::Path(p), None) = (&at, self.chooser()) {
            session::visited(p);
        }
        self.show_space(&at);
        self.queue_status();
        self.pathbar().show_note();
        session::save_soon();
    }

    fn loaded(&self) {
        if let Some(pane) = self.try_pane() {
            self.show_space(&pane.location());
        }
        if let Some(compare) = self.try_tab().and_then(|t| t.compare().cloned()) {
            compare.changed();
        }
        self.pathbar().show_note();
        shelf::prune();
        self.queue_status();
    }

    /// Selecting with the mouse can fire hundreds of times a second; one update per frame is plenty.
    pub fn queue_status(&self) {
        if !self.imp().status_due.replace(true) {
            glib::idle_add_local_once(glib::clone!(#[weak(rename_to = window)] self, move || window.refresh_status()));
        }
    }

    fn refresh_status(&self) {
        let imp = self.imp();
        imp.status_due.set(false);
        let Some(pane) = self.try_pane() else { return };
        let picked = pane.selected();
        let text = if pane.location() == Location::Home {
            String::new()
        } else if picked.is_empty() {
            let n = pane.entry_count();
            match pane.location() {
                Location::Below(_) if n >= below::MOST => t!("Showing the first {n} files", n = lang::number(n as u64)),
                Location::Search { .. } if n == search::MOST => t!("Showing the best {n} results", n = lang::number(n as u64)),
                _ => tn!("{n} item", "{n} items", n = n),
            }
        } else {
            let size: u64 = picked.iter().map(|e| e.size).sum();
            let what = match &picked[..] {
                [one] => t!("“{name}” selected", name = one.display_name()),
                many => tn!("{n} item selected", "{n} items selected", n = many.len()),
            };
            if size > 0 { format!("{what}, {}", format::size(size)) } else { what }
        };
        match self.chooser() {
            Some(chooser) => chooser.follow(&pane, &picked, &text),
            None => imp.status.left.set_label(&text),
        }
        let branch = pane.branch();
        imp.status.branch.set_visible(branch.is_some());
        if let Some((name, apart)) = branch {
            let (ahead, behind) = apart.unwrap_or_default();
            let count = |mark: char, n: u32| if n > 0 { format!("  {mark}{}", lang::number(n.into())) } else { String::new() };
            imp.status.branch.set_label(&format!("{name}{}{}", count('\u{2191}', ahead), count('\u{2193}', behind)));
            let mut says = vec![t!("Git branch {name}", name)];
            if ahead > 0 {
                says.push(tn!("{n} commit is only here", "{n} commits are only here", n = ahead));
            }
            if behind > 0 {
                says.push(tn!("{n} commit is only at the other side", "{n} commits are only at the other side", n = behind));
            }
            imp.status.branch.set_tooltip_text(Some(&says.join("\n")));
        }
        self.show_side(false);
        imp.side_preview.get().unwrap().follow(&picked);
        self.quick().follow(&picked);
        imp.looks.borrow().iter().for_each(|show| show(&pane));
        actions::refresh(self);
    }

    fn show_space(&self, at: &Location) {
        let folder = at.folder().map(Path::to_owned);
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = window)] self, async move {
            let space = match &folder {
                Some(folder) => places::space(folder).await,
                None => None,
            };
            // Another folder may have been opened while a slow drive was answering.
            if window.try_pane().is_none_or(|p| p.location().folder() != folder.as_deref()) {
                return;
            }
            let status = &window.imp().status;
            let meter = status.meter.get().unwrap();
            meter.set_visible(space.is_some());
            status.right.set_visible(space.is_some());
            if let Some(space) = space {
                meter.set(space.used());
                meter.set_tooltip_text(Some(&t!("{free} free of {total}", free = format::size(space.free), total = format::size(space.total))));
                status.right.set_label(&t!("{size} free", size = format::size(space.free)));
            }
        }));
    }
}

/// The windows people work in, not those that only let them choose files.
pub fn all(app: &impl IsA<gtk::Application>) -> Vec<Window> {
    app.windows().into_iter().filter_map(|w| w.downcast::<Window>().ok()).filter(|w| w.chooser().is_none()).collect()
}

fn root_warning() -> adw::Banner {
    let banner = adw::Banner::builder().title(t!("You are working as root: every file of this system can be changed or deleted here.")).button_label(t!("Close")).revealed(true).build();
    banner.connect_button_clicked(|b| b.set_revealed(false));
    banner
}

/// The folder to show for a path, and the file to select in it.
pub fn place_of(path: &Path) -> Option<(PathBuf, Option<std::ffi::OsString>)> {
    if path.parent().is_none() {
        return Some((path.into(), None));
    }
    // "a/.." and a trailing slash have no name of their own.
    let path = if path.components().any(|c| c == std::path::Component::ParentDir) || path.file_name().is_none() { path.canonicalize().ok()? } else { path.into() };
    if path.parent().is_none() {
        return Some((path, None));
    }
    let entry = list::entry_for(&path)?;
    if entry.is_dir() { Some((path, None)) } else { Some((path.parent()?.into(), Some(entry.name))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_opens_its_folder() {
        assert_eq!(place_of(Path::new("/")), Some(("/".into(), None)));
        assert_eq!(place_of(Path::new("/usr/../usr/")), Some(("/usr".into(), None)));
        assert_eq!(place_of(Path::new("/etc/passwd")), Some(("/etc".into(), Some("passwd".into()))));
        assert_eq!(place_of(Path::new("/nope/nope")), None);
    }

    #[test]
    fn no_two_commands_share_a_key_or_a_name() {
        let mut seen = std::collections::HashMap::new();
        for action in actions::all() {
            assert!(seen.insert(action.name.to_string(), action.name).is_none(), "{} is defined twice", action.name);
            for key in action.keys {
                let other = seen.insert(key.to_lowercase(), action.name);
                assert!(other.is_none(), "{key} is used by {other:?} and {}", action.name);
            }
        }
    }
}
