//! What one tab holds: a pane, or two side by side.

use super::Window;
use crate::compare::Compare;
use crate::console::Console;
use crate::home::Home;
use crate::pane::Pane;
use crate::session;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;
use obsidra_core::Location;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Tab {
        pub panes: RefCell<Vec<(Pane, gtk::Stack)>>,
        pub active: Cell<usize>,
        pub name: RefCell<String>,
        pub halves: gtk::Paned,
        pub column: gtk::Box,
        /// Made when it is first opened.
        pub console: OnceCell<Rc<Console>>,
        pub compare: OnceCell<Rc<Compare>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tab {
        const NAME: &'static str = "ObsidraTab";
        type Type = super::Tab;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for Tab {}
    impl WidgetImpl for Tab {}
    impl BinImpl for Tab {}
}

glib::wrapper! {
    pub struct Tab(ObjectSubclass<imp::Tab>) @extends adw::Bin, gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Tab {
    /// `later`: its folders are read when it is first shown.
    pub fn new(saved: &session::Tab, later: bool) -> Self {
        let tab: Self = glib::Object::new();
        tab.rename(&saved.name);
        let halves = &tab.imp().halves;
        halves.set_resize_start_child(true);
        halves.set_resize_end_child(true);
        halves.set_shrink_start_child(false);
        halves.set_shrink_end_child(false);
        halves.add_css_class("halves");
        halves.set_vexpand(true);
        let column = &tab.imp().column;
        column.set_orientation(gtk::Orientation::Vertical);
        column.append(halves);
        tab.set_child(Some(column));
        for at in saved.panes.iter().take(2) {
            tab.add(at, later);
        }
        if tab.imp().panes.borrow().is_empty() {
            tab.add(&Location::Home, later);
        }
        tab.activate_half(saved.active);
        tab
    }

    pub fn save(&self, pinned: bool) -> session::Tab {
        session::Tab { panes: self.imp().panes.borrow().iter().map(|(p, _)| p.location().lasting()).collect(), active: self.imp().active.get(), pinned, name: self.name() }
    }

    pub fn name(&self) -> String {
        self.imp().name.borrow().clone()
    }

    pub fn rename(&self, name: &str) {
        self.imp().name.replace(name.trim().to_owned());
    }

    /// What the tab is called: its own name, or else the folder's.
    pub fn title(&self) -> String {
        Some(self.name()).filter(|n| !n.is_empty()).unwrap_or_else(|| self.pane().location().title())
    }

    fn add(&self, at: &Location, later: bool) {
        let pane = Pane::new(at, later);
        let slab = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(160).css_classes(["slab"]).overflow(gtk::Overflow::Hidden).width_request(200).build();
        slab.add_named(&pane, Some("list"));
        // The tab can move to another window, so the window is looked up every time.
        let on = |signal: &str, f: fn(&Window)| {
            pane.connect(signal, move |p| if let Some(w) = p.root().and_downcast::<Window>() { f(&w) });
        };
        pane.connect("location-changed", glib::clone!(#[weak] slab, move |p| face(p, &slab)));
        on("location-changed", Window::arrived);
        on("selection-changed", Window::queue_status);
        on("loaded", Window::loaded);
        face(&pane, &slab);
        let make_active = glib::clone!(#[weak(rename_to = tab)] self, #[weak] pane, move || {
            let index = tab.imp().panes.borrow().iter().position(|(p, _)| *p == pane);
            if let Some(index) = index.filter(|i| *i != tab.imp().active.get()) {
                tab.activate_half(index);
                if let Some(w) = tab.root().and_downcast::<Window>() {
                    w.arrived();
                }
            }
        });
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(#[strong] make_active, move |_| make_active()));
        slab.add_controller(focus);
        let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        click.connect_pressed(glib::clone!(#[weak(rename_to = tab)] self, #[weak] slab, move |_, _, _, _| {
            make_active();
            // The empty part of a listing takes no focus by itself.
            if slab.focus_child().is_none() {
                tab.focus_content();
            }
        }));
        slab.add_controller(click);

        let halves = &self.imp().halves;
        if halves.start_child().is_none() { halves.set_start_child(Some(&slab)) } else { halves.set_end_child(Some(&slab)) }
        self.imp().panes.borrow_mut().push((pane, slab));
        self.mark();
    }

    /// The pane commands act on; in the columns view the column in use.
    pub fn pane(&self) -> Pane {
        let panes = self.imp().panes.borrow();
        panes[self.imp().active.get().min(panes.len() - 1)].0.acting()
    }

    pub fn panes(&self) -> Vec<Pane> {
        self.imp().panes.borrow().iter().map(|(p, _)| p.acting()).collect()
    }

    /// Gives the keyboard to what the active half shows: the files, or the start page.
    pub fn focus_content(&self) {
        let slab = self.imp().panes.borrow().get(self.imp().active.get()).map(|(_, s)| s.clone());
        if slab.as_ref().is_some_and(|s| s.visible_child_name().as_deref() == Some("home")) {
            slab.unwrap().child_focus(gtk::DirectionType::TabForward);
        } else {
            self.pane().focus_list();
        }
    }

    pub fn other(&self) -> Option<Pane> {
        let panes = self.imp().panes.borrow();
        (panes.len() == 2).then(|| panes[1 - self.imp().active.get()].0.acting())
    }

    fn activate_half(&self, index: usize) {
        self.imp().active.set(index.min(self.imp().panes.borrow().len() - 1));
        self.mark();
    }

    fn mark(&self) {
        let panes = self.imp().panes.borrow();
        for (i, (_, slab)) in panes.iter().enumerate() {
            let class = |name, on| if on { slab.add_css_class(name) } else { slab.remove_css_class(name) };
            class("chosen", panes.len() == 2 && i == self.imp().active.get());
            class("waiting", panes.len() == 2 && i != self.imp().active.get());
        }
    }

    pub fn switch(&self) {
        if self.other().is_some() {
            self.activate_half(1 - self.imp().active.get());
            self.pane().focus_list();
        }
    }

    /// Opens the second pane on `at`, or closes the one that isn't in use.
    pub fn toggle_split(&self, at: &Location) {
        let halves = self.imp().halves.clone();
        if self.other().is_none() {
            let size = if halves.orientation() == gtk::Orientation::Horizontal { self.width() } else { self.height() };
            self.add(at, false);
            self.activate_half(1);
            // The new half slides in from the edge.
            let to = size / 2;
            if crate::ui::animations() && size > 0 {
                let target = adw::CallbackAnimationTarget::new(glib::clone!(#[weak] halves, move |v| halves.set_position(v as i32)));
                adw::TimedAnimation::builder().widget(self).value_from(size as f64).value_to(to as f64).duration(220).easing(adw::Easing::EaseOutCubic).target(&target).build().play();
            } else {
                halves.set_position(to);
            }
            self.pane().focus_list();
            return;
        }
        let keep = self.imp().active.get();
        halves.set_start_child(None::<&gtk::Widget>);
        halves.set_end_child(None::<&gtk::Widget>);
        self.imp().panes.borrow_mut().remove(1 - keep);
        halves.set_start_child(Some(&self.imp().panes.borrow()[0].1));
        self.activate_half(0);
    }

    pub fn compare(&self) -> Option<&Rc<Compare>> {
        self.imp().compare.get()
    }

    pub fn toggle_compare(&self) {
        self.imp()
            .compare
            .get_or_init(|| {
                let compare = Compare::new(self);
                self.imp().column.insert_child_after(&compare.widget, Some(&self.imp().halves));
                compare
            })
            .toggle();
    }

    // ---- terminal

    pub fn console(&self) -> Option<&Rc<Console>> {
        self.imp().console.get()
    }

    pub fn toggle_console(&self) {
        let console = self.made_console();
        console.show(!console.is_open());
    }

    pub fn open_console(&self) -> &Rc<Console> {
        let console = self.made_console();
        console.show(true);
        console
    }

    fn made_console(&self) -> &Rc<Console> {
        self.imp().console.get_or_init(|| {
            let console = Console::new(self);
            self.imp().column.append(&console.widget);
            console
        })
    }

    pub fn stack_halves(&self, vertical: bool) {
        self.imp().halves.set_orientation(if vertical { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
    }
}

/// The start page and the listing share a slab; the place decides which one shows.
fn face(pane: &Pane, slab: &gtk::Stack) {
    if pane.location() == Location::Home {
        // Made fresh on every visit: what is recent has changed since.
        if let Some(old) = slab.child_by_name("home") {
            slab.remove(&old);
        }
        slab.add_named(&Home::new().widget, Some("home"));
        slab.set_visible_child_name("home");
    } else if slab.visible_child_name().as_deref() != Some("list") {
        slab.set_visible_child_name("list");
        // The tile that was clicked is gone, and the focus with it.
        glib::idle_add_local_once(glib::clone!(#[weak] pane, move || pane.focus_list()));
    }
}
