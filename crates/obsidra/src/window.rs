//! The window: header, sidebar, tabs, panes, status.

use crate::actions::{self, Action};
use crate::pane::Pane;
use crate::settings;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use obsidra_core::{Location, format};

pub const ACTIONS: &[Action] = &[
    Action { name: "new-tab", label: "New tab", group: "Tabs", icon: "tab-new-symbolic", keys: &["<Ctrl>t"], run: |w| w.open_tab(&w.pane().location()), enabled: None },
    Action { name: "close-tab", label: "Close tab", group: "Tabs", icon: "window-close-symbolic", keys: &["<Ctrl>w"], run: |w| w.close_tab(), enabled: None },
];

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Window {
        pub tabs: adw::TabView,
        pub toasts: adw::ToastOverlay,
        pub title: adw::WindowTitle,
        pub status: gtk::Label,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Window {
        const NAME: &'static str = "ObsidraWindow";
        type Type = super::Window;
        type ParentType = adw::ApplicationWindow;
    }

    impl ObjectImpl for Window {}
    impl WidgetImpl for Window {}
    impl WindowImpl for Window {}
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
        let size = settings::get().window_size;
        let window: Self = glib::Object::builder().property("application", app).property("default-width", size.0).property("default-height", size.1).build();
        window.build();
        actions::install(&window);
        window
    }

    fn build(&self) {
        let imp = self.imp();
        let header = adw::HeaderBar::builder().title_widget(&imp.title).build();
        for name in ["back", "forward", "up"] {
            let action = actions::all().find(|a| a.name == name).unwrap();
            header.pack_start(&gtk::Button::builder().icon_name(action.icon).tooltip_text(action.label).action_name(format!("win.{name}")).build());
        }
        let page = adw::ToolbarView::new();
        page.add_top_bar(&header);
        page.add_top_bar(&adw::TabBar::builder().view(&imp.tabs).build());
        page.set_content(Some(&imp.tabs));
        page.add_bottom_bar(&imp.status);
        imp.toasts.set_child(Some(&page));
        self.set_content(Some(&imp.toasts));
        imp.tabs.connect_selected_page_notify(glib::clone!(#[weak(rename_to = window)] self, move |_| window.refresh()));
    }

    pub fn open_tab(&self, at: &Location) {
        let pane = Pane::new(at);
        for signal in ["location-changed", "selection-changed", "loaded"] {
            pane.connect(signal, glib::clone!(#[weak(rename_to = window)] self, move |_| window.refresh()));
        }
        let tabs = &self.imp().tabs;
        let page = tabs.append(&pane);
        page.set_title(&at.title());
        tabs.set_selected_page(&page);
    }

    fn close_tab(&self) {
        let tabs = &self.imp().tabs;
        if let Some(page) = tabs.selected_page() {
            tabs.close_page(&page);
        }
        if tabs.n_pages() == 0 {
            self.close();
        }
    }

    /// The pane that commands act on.
    pub fn pane(&self) -> Pane {
        self.imp().tabs.selected_page().and_then(|p| p.child().downcast().ok()).expect("a window always has a tab")
    }

    pub fn toast(&self, text: &str) {
        self.imp().toasts.add_toast(adw::Toast::new(text));
    }

    fn refresh(&self) {
        let imp = self.imp();
        let Some(page) = imp.tabs.selected_page() else { return };
        let pane = self.pane();
        let title = pane.location().title();
        page.set_title(&title);
        imp.title.set_title(&title);
        let picked = pane.selected();
        imp.status.set_label(&format::count(picked.len(), "item selected", "items selected"));
        actions::refresh(self);
    }
}
