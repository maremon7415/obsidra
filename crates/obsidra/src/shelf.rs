//! The shelf: files collected from several folders, to be copied, moved, packed or dragged together. All windows
//! share it, and it is empty again when Obsidra ends.

use crate::settings;
use crate::ui;
use crate::window::Window;
use crate::{clipboard, places, tools, transfers};
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::ops::Request;
use obsidra_core::{Entry, Location, format, list};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

type Listener = Box<dyn Fn() -> bool>;

thread_local! {
    static ITEMS: RefCell<Vec<Arc<Entry>>> = const { RefCell::new(vec![]) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
}

fn paths() -> Vec<PathBuf> {
    ITEMS.with_borrow(|i| i.iter().map(|e| e.path()).collect())
}

fn change(f: impl FnOnce(&mut Vec<Arc<Entry>>)) {
    ITEMS.with_borrow_mut(f);
    let mut listeners = LISTENERS.take();
    listeners.retain(|l| l());
    LISTENERS.with_borrow_mut(|l| l.append(&mut listeners));
}

/// Adds the files and shows the shelf.
pub fn add(paths: Vec<PathBuf>) {
    settings::update(|s| s.show_shelf = true);
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(move || paths.iter().filter_map(|p| list::entry_for(p)).map(Arc::new).collect::<Vec<_>>()).await.unwrap_or_default();
        change(|items| for entry in found {
            if !items.iter().any(|i| i.dir == entry.dir && i.name == entry.name) {
                items.push(entry);
            }
        });
    });
}

/// Takes out what is no longer there, such as files that were just moved.
pub fn prune() {
    let now = paths();
    if now.is_empty() {
        return;
    }
    glib::spawn_future_local(async move {
        let gone: Vec<PathBuf> = gio::spawn_blocking(move || now.into_iter().filter(|p| p.symlink_metadata().is_err()).collect()).await.unwrap_or_default();
        if !gone.is_empty() {
            change(|items| items.retain(|i| !gone.contains(&i.path())));
        }
    });
}

pub struct Shelf {
    pub widget: gtk::Revealer,
    window: glib::WeakRef<Window>,
    count: gtk::Label,
    clear: gtk::Button,
    hint: gtk::Label,
    list: gtk::ListBox,
    scroll: gtk::ScrolledWindow,
    buttons: gtk::Box,
}

impl Shelf {
    pub fn new(window: &Window) -> Rc<Self> {
        let count = gtk::Label::builder().css_classes(["shelf-count"]).valign(gtk::Align::Center).build();
        let clear = ui::icon_button("edit-clear-all-symbolic", "Take everything off the shelf");
        let hide = ui::icon_button("window-close-symbolic", "Hide the shelf");
        let head = gtk::Box::builder().spacing(6).css_classes(["shelf-head"]).build();
        head.append(&gtk::Label::builder().label("Shelf").xalign(0.0).build());
        head.append(&count);
        head.append(&gtk::Box::builder().hexpand(true).build());
        head.append(&clear);
        head.append(&hide);
        let hint = gtk::Label::builder().label("Drop files here from any folder, then copy or move them together").wrap(true).justify(gtk::Justification::Center).css_classes(["soft", "caption", "shelf-hint"]).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["shelf-list"]).build();
        list.update_property(&[gtk::accessible::Property::Label("Files on the shelf")]);
        let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(168).build();
        let button = |label: &str| gtk::Button::builder().label(label).can_shrink(true).hexpand(true).css_classes(["shelf-button"]).build();
        let (copy, take) = (button("Copy here"), button("Move here"));
        let pack = ui::icon_button("package-x-generic-symbolic", "Compress the files on the shelf");
        pack.remove_css_class("flat");
        pack.add_css_class("shelf-button");
        let buttons = gtk::Box::builder().spacing(4).css_classes(["shelf-buttons"]).build();
        [&copy, &take, &pack].into_iter().for_each(|b| buttons.append(b));
        let slab = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["slab", "shelf"]).build();
        for part in [head.upcast_ref::<gtk::Widget>(), hint.upcast_ref(), scroll.upcast_ref(), buttons.upcast_ref()] {
            slab.append(part);
        }
        let widget = gtk::Revealer::builder().child(&slab).transition_type(gtk::RevealerTransitionType::SlideUp).transition_duration(220).reveal_child(settings::get().show_shelf).build();
        let shelf = Rc::new(Shelf { widget, window: window.downgrade(), count, clear, hint, list, scroll, buttons });

        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.connect_drop(|_, value, _, _| {
            let paths: Vec<PathBuf> = value.get::<gdk::FileList>().map(|l| l.files().iter().filter_map(|f| f.path()).collect()).unwrap_or_default();
            let any = !paths.is_empty();
            add(paths);
            any
        });
        slab.add_controller(drop);
        // Any part of it drags all of it.
        let source = gtk::DragSource::builder().actions(gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK).build();
        source.connect_prepare(|_, _, _| Some(paths()).filter(|p| !p.is_empty()).map(|p| clipboard::provider(&p, false)));
        source.connect_drag_begin(|_, drag| if let Ok(icon) = gtk::DragIcon::for_drag(drag).downcast::<gtk::DragIcon>() {
            let many = format::count(paths().len(), "item", "items");
            icon.set_child(Some(&gtk::Label::builder().label(many).css_classes(["drag-name"]).build()));
            drag.set_hotspot(-12, -8);
        });
        slab.add_controller(source);

        shelf.clear.connect_clicked(|_| change(Vec::clear));
        hide.connect_clicked(|_| settings::update(|s| s.show_shelf = false));
        copy.connect_clicked(glib::clone!(#[weak] shelf, move |_| shelf.bring(|sources, to| Request::Copy { sources, to })));
        take.connect_clicked(glib::clone!(#[weak] shelf, move |_| shelf.bring(|sources, to| Request::Move { sources, to })));
        pack.connect_clicked(glib::clone!(#[weak] shelf, move |_| if let Some(window) = shelf.window.upgrade() {
            tools::compress(&window, paths());
        }));
        shelf.fill();
        let weak = Rc::downgrade(&shelf);
        LISTENERS.with_borrow_mut(|l| l.push(Box::new(move || weak.upgrade().map(|s| s.fill()).is_some())));
        settings::on_change(glib::clone!(#[weak] shelf, #[upgrade_or] false, move |s| {
            shelf.widget.set_reveal_child(s.show_shelf);
            true
        }));
        shelf
    }

    /// Copies or moves everything into the folder on screen.
    fn bring(&self, request: fn(Vec<PathBuf>, PathBuf) -> Request) {
        let Some(window) = self.window.upgrade() else { return };
        match window.pane().location().folder().map(Path::to_owned) {
            Some(to) => transfers::start(&window, request(paths(), to)),
            None => window.toast("Open the folder the files should go to first"),
        }
    }

    fn fill(&self) {
        let items = ITEMS.with_borrow(Clone::clone);
        let some = !items.is_empty();
        self.count.set_label(&items.len().to_string());
        self.count.set_visible(some);
        self.clear.set_visible(some);
        self.hint.set_visible(!some);
        self.scroll.set_visible(some);
        self.buttons.set_visible(some);
        ui::clear(&self.list);
        for entry in items {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let path = entry.path();
            let icon = if entry.is_dir() { gio::ThemedIcon::new(places::icon(&Location::Path(path.clone()))).upcast() } else { gio::content_type_get_symbolic_icon(&gio::content_type_guess(Some(&entry.name), None::<&[u8]>).0) };
            line.append(&gtk::Image::from_gicon(&icon));
            line.append(&gtk::Label::builder().label(entry.display_name()).single_line_mode(true).ellipsize(pango::EllipsizeMode::Middle).xalign(0.0).hexpand(true).build());
            let off = ui::icon_button("list-remove-symbolic", &format!("Take {} off the shelf", entry.display_name()));
            off.connect_clicked(glib::clone!(#[strong] path, move |_| {
                // The button must outlive its own click.
                let path = path.clone();
                glib::idle_add_local_once(move || change(|items| items.retain(|i| i.path() != path)));
            }));
            line.append(&off);
            let row = gtk::ListBoxRow::builder().child(&line).activatable(false).tooltip_text(places::short(&path)).build();
            row.update_property(&[gtk::accessible::Property::Label(&entry.display_name())]);
            self.list.append(&row);
        }
    }
}
