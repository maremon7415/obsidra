//! Places down the left side: the fixed ones, pins, drives, servers and tags.

use obsidra_core::{lang::tr, mark, t, tn};
use crate::cloud;
use crate::places::{self, Drive};
use crate::searches::{self, Saved};
use crate::settings::{self, Server, Settings};
use crate::shelf::Shelf;
use crate::tree::Tree;
use crate::ui::{self, MenuItem, Meter};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::cloud::Remote;
use obsidra_core::{Location, format, tags, trash};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

enum Target {
    Go(Location),
    Pin(PathBuf),
    Drive(Drive),
    Server(Server),
    Cloud(Remote),
    Search(Saved),
    Connect,
}

struct Section {
    list: gtk::ListBox,
    rows: RefCell<Vec<Target>>,
}

/// The headings, in the order they are shown.
pub const SECTIONS: [&str; 6] = [mark!("Pinned"), mark!("Searches"), mark!("Folders"), mark!("Drives"), mark!("Network"), mark!("Tags")];

pub struct Sidebar {
    window: glib::WeakRef<Window>,
    pub widget: gtk::Box,
    sections: RefCell<Vec<(&'static str, gtk::Box)>>,
    tree: OnceCell<Rc<Tree>>,
    shelf: OnceCell<Rc<Shelf>>,
    fixed: Section,
    pins: Section,
    searches: Section,
    drives: Section,
    servers: Section,
    tags: gtk::Box,
    trash_icon: RefCell<Option<gtk::Image>>,
    monitor: OnceCell<gio::VolumeMonitor>,
    trash_watch: OnceCell<gio::FileMonitor>,
    trash_due: Cell<bool>,
    refill: Cell<bool>,
    labels: RefCell<std::collections::BTreeMap<PathBuf, String>>,
}

impl Sidebar {
    pub fn new(window: &Window) -> Rc<Self> {
        let section = || Section { list: gtk::ListBox::builder().css_classes(["places"]).build(), rows: RefCell::default() };
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let side = Rc::new(Sidebar {
            window: window.downgrade(),
            widget: gtk::Box::new(gtk::Orientation::Vertical, 0),
            sections: RefCell::default(),
            tree: OnceCell::new(),
            shelf: OnceCell::new(),
            fixed: section(),
            pins: section(),
            searches: section(),
            drives: section(),
            servers: section(),
            tags: gtk::Box::builder().homogeneous(true).css_classes(["tag-dots"]).build(),
            trash_icon: RefCell::default(),
            monitor: OnceCell::new(),
            trash_watch: OnceCell::new(),
            trash_due: Cell::default(),
            refill: Cell::default(),
            labels: RefCell::new(settings::get().labels.clone()),
        });
        side.widget.append(&gtk::ScrolledWindow::builder().child(&column).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).css_classes(["sidebar-scroll"]).build());
        let shelf = Shelf::new(window);
        if window.chooser().is_none() {
            side.widget.append(&shelf.widget);
        }
        let _ = side.shelf.set(shelf);
        column.append(&side.fixed.list);
        let pinned = side.section("Pinned", &side.pins.list);
        column.append(&pinned.0);
        column.append(&side.section("Searches", &side.searches.list).0);
        // The tree itself is made when it is first wanted.
        let branches = adw::Bin::new();
        column.append(&side.section("Folders", &branches).0);
        // Dropping on the heading pins a folder at the end; dropping between rows pins it there.
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
        drop.connect_drop(|_, value, _, _| {
            pin(value, usize::MAX);
            true
        });
        pinned.1.add_controller(drop);
        column.append(&side.section("Drives", &side.drives.list).0);
        column.append(&side.section("Network", &side.servers.list).0);
        column.append(&side.section("Tags", &side.tags).0);

        for section in [&side.fixed, &side.pins, &side.searches, &side.drives, &side.servers] {
            section.list.update_property(&[gtk::accessible::Property::Label(t!("Places"))]);
            section.list.connect_row_activated(glib::clone!(#[weak] side, move |list, row| side.activate(list, row.index() as usize, false)));
        }
        side.fill_fixed();
        side.fill_pins();
        side.fill_searches();
        side.fill_tags();
        side.show_sections(&settings::get(), &branches);
        let hidden = RefCell::new(settings::get().hidden_places.clone());
        let servers = RefCell::new(settings::get().servers.clone());
        let saved = RefCell::new(settings::get().searches.clone());
        settings::on_change(glib::clone!(
            #[weak]
            side,
            #[upgrade_or]
            false,
            move |s| {
                // Pins, servers and searches are the only settings shown here.
                let shown: Vec<_> = side.pins.rows.borrow().iter().filter_map(|t| if let Target::Pin(p) = t { Some(p.clone()) } else { None }).collect();
                if shown != s.bookmarks || side.labels.replace(s.labels.clone()) != s.labels {
                    side.fill_pins();
                }
                if saved.replace(s.searches.clone()) != s.searches {
                    side.fill_searches();
                }
                let places = hidden.replace(s.hidden_places.clone()) != s.hidden_places;
                if places {
                    side.fill_fixed();
                    side.check_trash();
                }
                if servers.replace(s.servers.clone()) != s.servers || places {
                    side.fill_drives();
                }
                side.show_sections(s, &branches);
                true
            }
        ));
        // Talking to the volume monitor starts D-Bus services, so the window goes first.
        glib::idle_add_local_full(glib::Priority::LOW, glib::clone!(#[weak] side, #[upgrade_or] glib::ControlFlow::Break, move || {
            side.watch();
            cloud::begin();
            crate::transfers::begin_shares();
            glib::ControlFlow::Break
        }));
        side
    }

    fn section(&self, title: &'static str, content: &impl IsA<gtk::Widget>) -> (gtk::Box, gtk::Button) {
        let open = !settings::get().folded.iter().any(|f| f == title);
        let arrow = gtk::Image::from_icon_name("pan-down-symbolic");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        line.append(&gtk::Label::builder().label(tr(title)).xalign(0.0).hexpand(true).build());
        line.append(&arrow);
        let head = gtk::Button::builder().child(&line).css_classes(["flat", "section-head"]).build();
        let body = gtk::Revealer::builder().child(content).reveal_child(open).transition_duration(220).build();
        head.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
        if !open {
            head.add_css_class("folded");
        }
        head.connect_clicked(glib::clone!(#[weak] body, move |head| {
            let open = !body.reveals_child();
            body.set_reveal_child(open);
            head.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
            if open { head.remove_css_class("folded") } else { head.add_css_class("folded") }
            settings::update(|s| {
                s.folded.retain(|f| f != title);
                if !open {
                    s.folded.push(title.into());
                }
            });
        }));
        ui::on_context(&head, glib::clone!(#[weak(rename_to = window)] self.window.upgrade().unwrap(), #[weak] head, move |at| {
            let mut items: Vec<MenuItem> = vec![(t!("Hide this section"), Box::new(move || settings::update(|s| hide_section(s, title))))];
            if window.chooser().is_none() {
                items.push((t!("Choose what the sidebar shows…"), Box::new(glib::clone!(#[weak] window, move || crate::prefs::present_at(&window, "panels")))));
            }
            ui::popup(&head, at, items);
        }));
        let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
        all.append(&head);
        all.append(&body);
        self.sections.borrow_mut().push((title, all.clone()));
        (all, head)
    }

    fn show_sections(&self, s: &Settings, branches: &adw::Bin) {
        for (title, section) in self.sections.borrow().iter() {
            section.set_visible(section_shown(s, title) && (*title != "Searches" || !s.searches.is_empty()));
        }
        if s.show_tree && self.tree.get().is_none() && let Some(window) = self.window.upgrade() {
            let tree = self.tree.get_or_init(|| Tree::new(&window));
            branches.set_child(Some(&tree.widget));
            self.follow();
        }
    }

    fn row(&self, section: &Section, icon: &gtk::Image, label: &str, target: Target) -> (gtk::ListBoxRow, gtk::Box, gtk::Box) {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).spacing(4).build();
        text.append(&gtk::Label::builder().label(label).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build());
        line.append(icon);
        line.append(&text);
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.update_property(&[gtk::accessible::Property::Label(label)]);
        let index = section.rows.borrow().len();
        section.rows.borrow_mut().push(target);
        section.list.append(&row);
        let list = section.list.clone();
        let middle = gtk::GestureClick::builder().button(2).build();
        middle.connect_released(glib::clone!(#[weak(rename_to = window)] self.window.upgrade().unwrap(), #[weak] list, move |_, _, _, _| window.sidebar().activate(&list, index, true)));
        row.add_controller(middle);
        ui::on_context(&row, glib::clone!(#[weak(rename_to = window)] self.window.upgrade().unwrap(), #[weak] list, #[weak] row, move |at| window.sidebar().menu(&list, index, &row, at)));
        (row, line, text)
    }

    fn fill_fixed(&self) {
        ui::clear(&self.fixed.list);
        self.fixed.rows.borrow_mut().clear();
        self.trash_icon.take();
        let choosing = self.window.upgrade().is_some_and(|w| w.chooser().is_some());
        for place in [Location::Home, Location::Recent, Location::Trash].into_iter().filter(|p| !is_hidden(&Target::Go(p.clone())) && !(choosing && *p == Location::Trash)) {
            let icon = gtk::Image::from_icon_name(places::icon(&place));
            if place == Location::Trash {
                self.trash_icon.replace(Some(icon.clone()));
            }
            let (row, ..) = self.row(&self.fixed, &icon, &place.title(), Target::Go(place.clone()));
            if place == Location::Trash {
                places::accept_files(&row, || Some(Location::Trash));
            }
        }
    }

    fn fill_pins(&self) {
        ui::clear(&self.pins.list);
        self.pins.rows.borrow_mut().clear();
        let pins = settings::get().bookmarks.clone();
        for (index, path) in pins.iter().enumerate() {
            let icon = gtk::Image::from_icon_name(places::icon(&Location::Path(path.clone())));
            let (row, ..) = self.row(&self.pins, &icon, &places::label(path), Target::Pin(path.clone()));
            row.set_tooltip_text(Some(&places::short(path)));
            self.pin_drag(&row, index, path);
        }
        if pins.is_empty() {
            let hint = gtk::Label::builder().label(t!("Drop a folder on the heading to keep it here")).wrap(true).xalign(0.0).css_classes(["soft", "caption", "side-hint"]).build();
            self.pins.list.append(&gtk::ListBoxRow::builder().child(&hint).activatable(false).selectable(false).build());
        }
        self.follow();
    }

    fn fill_searches(&self) {
        ui::clear(&self.searches.list);
        self.searches.rows.borrow_mut().clear();
        for saved in settings::get().searches.clone() {
            let icon = gtk::Image::from_icon_name(places::icon(&saved.at));
            let (row, ..) = self.row(&self.searches, &icon, &saved.name, Target::Search(saved.clone()));
            if let Location::Search { query, root, how, .. } = &saved.at {
                row.set_tooltip_text(Some(&if how.everywhere { t!("Searches everywhere for “{query}”", query) } else { t!("Searches {folder} for “{query}”", folder = places::short(root), query) }));
            }
        }
        self.follow();
    }

    fn pin_drag(&self, row: &gtk::ListBoxRow, index: usize, path: &std::path::Path) {
        let source = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).content(&gdk::ContentProvider::for_value(&(index as i32).to_value())).build();
        source.connect_drag_begin(glib::clone!(#[weak] row, move |s, _| s.set_icon(Some(&gtk::WidgetPaintable::new(Some(&row))), 12, 12)));
        row.add_controller(source);

        let target = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY | gdk::DragAction::MOVE);
        target.set_types(&[i32::static_type(), gdk::FileList::static_type()]);
        target.set_preload(true);
        // The edges of a row mean "between", its middle means "into".
        let zone = |target: &gtk::DropTarget, y: f64| {
            let height = target.widget().map_or(1, |w| w.height()) as f64;
            let moving = target.value().is_some_and(|v| v.is::<i32>());
            let edge = if moving { 0.5 } else { 0.25 };
            if y < height * edge { "drop-above" } else if y > height * (1.0 - edge) { "drop-below" } else { "drop-into" }
        };
        let mark = |target: &gtk::DropTarget, class: Option<&str>| {
            let Some(row) = target.widget() else { return };
            ["drop-above", "drop-below", "drop-into"].into_iter().filter(|c| Some(*c) != class).for_each(|c| row.remove_css_class(c));
            class.inspect(|c| row.add_css_class(c));
        };
        target.connect_motion(move |t, _, y| {
            mark(t, Some(zone(t, y)));
            if t.value().is_some_and(|v| v.is::<i32>()) { gdk::DragAction::MOVE } else { gdk::DragAction::COPY }
        });
        target.connect_leave(move |t| mark(t, None));
        let into = path.to_owned();
        target.connect_drop(move |t, value, _, y| {
            mark(t, None);
            let at = match zone(t, y) {
                "drop-above" => index,
                "drop-below" => index + 1,
                _ => {
                    let Some(window) = t.widget().and_then(|w| w.root()).and_downcast::<Window>() else { return false };
                    return places::drop_files(&window, value, Location::Path(into.clone()), crate::ui::held_keys(&window));
                }
            };
            match value.get::<i32>() {
                Ok(from) => settings::update(|s| {
                    let from = from as usize;
                    if from < s.bookmarks.len() {
                        let path = s.bookmarks.remove(from);
                        s.bookmarks.insert(if at > from { at - 1 } else { at }, path);
                    }
                }),
                Err(_) => pin(value, at),
            }
            true
        });
        row.add_controller(target);
    }

    fn fill_tags(&self) {
        for tag in tags::TAGS {
            let dot = gtk::Button::builder().css_classes(["flat", "tag-dot", &format!("tag-{}", tag.to_lowercase())]).tooltip_text(tr(tag)).halign(gtk::Align::Center).build();
            dot.set_child(Some(&adw::Bin::new()));
            dot.update_property(&[gtk::accessible::Property::Label(&t!("{colour} tag", colour = tr(tag)))]);
            dot.connect_clicked(glib::clone!(#[weak(rename_to = window)] self.window.upgrade().unwrap(), move |_| window.go(&Location::Tag(tag.into()))));
            let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
            drop.connect_drop(glib::clone!(#[weak(rename_to = window)] self.window.upgrade().unwrap(), #[upgrade_or] false, move |_, value, _, _| {
                let Ok(files) = value.get::<gdk::FileList>() else { return false };
                let paths: Vec<PathBuf> = files.files().iter().filter_map(|f| f.path()).collect();
                let index = tags::TAGS.iter().position(|t| *t == tag).unwrap_or_default() as u8;
                glib::spawn_future_local(async move {
                    let many = tn!("{n} item", "{n} items", n = paths.len());
                    let done = gio::spawn_blocking(move || {
                        paths.iter().try_for_each(|p| {
                            let mut now = tags::of(p);
                            if !now.contains(&index) {
                                now.push(index);
                            }
                            tags::set(p, &now)
                        })
                    })
                    .await;
                    match done {
                        Ok(Ok(())) => window.toast(&t!("Tagged {many} {tag}", many, tag = tr(tag))),
                        _ => window.toast(t!("This drive can't keep tags")),
                    }
                    window.pane().reload();
                });
                true
            }));
            if self.window.upgrade().is_some_and(|w| w.chooser().is_none()) {
                dot.add_controller(drop);
            }
            self.tags.append(&dot);
        }
    }

    fn watch(self: &Rc<Self>) {
        self.fill_drives();
        let side = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let monitor = places::monitor().await;
            // The window may be closed by now.
            let Some(side) = side.upgrade() else { return };
            let changed = glib::clone!(#[weak] side, move || side.fill_drives_soon());
            monitor.connect_mount_added(glib::clone!(#[strong] changed, move |_, _| changed()));
            monitor.connect_mount_removed(glib::clone!(#[strong] changed, move |_, _| changed()));
            monitor.connect_mount_changed(glib::clone!(#[strong] changed, move |_, _| changed()));
            monitor.connect_volume_added(glib::clone!(#[strong] changed, move |_, _| changed()));
            monitor.connect_volume_removed(glib::clone!(#[strong] changed, move |_, _| changed()));
            monitor.connect_volume_changed(move |_, _| changed());
            let _ = side.monitor.set(monitor);
            side.fill_drives();
        });

        let cans = gio::File::for_path(glib::user_data_dir().join("Trash/files"));
        if let Ok(watch) = cans.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
            watch.connect_changed(glib::clone!(#[weak(rename_to = side)] self, move |_, _, _, _| if !side.trash_due.replace(true) {
                // Thousands of files can go there at once.
                glib::timeout_add_local_once(std::time::Duration::from_millis(400), glib::clone!(#[weak] side, move || {
                    side.trash_due.set(false);
                    side.check_trash();
                }));
            }));
            let _ = self.trash_watch.set(watch);
        }
        self.check_trash();
    }

    fn check_trash(self: &Rc<Self>) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = side)] self, async move {
            let full = gio::spawn_blocking(trash::has_some).await.unwrap_or_default();
            if let Some(icon) = &*side.trash_icon.borrow() {
                icon.set_icon_name(Some(if full { "user-trash-full-symbolic" } else { "user-trash-symbolic" }));
            }
        }));
    }

    /// For mounts the monitor may not know about.
    pub fn drives_changed(self: &Rc<Self>) {
        self.fill_drives_soon();
    }

    /// Plugging in one stick sends a burst of signals; they become one refill.
    fn fill_drives_soon(self: &Rc<Self>) {
        if !self.refill.replace(true) {
            crate::index::places_changed();
            glib::timeout_add_local_once(std::time::Duration::from_millis(120), glib::clone!(#[weak(rename_to = side)] self, move || side.fill_drives()));
        }
    }

    fn fill_drives(&self) {
        self.refill.set(false);
        for section in [&self.drives, &self.servers] {
            ui::clear(&section.list);
            section.rows.borrow_mut().clear();
        }
        let drives = places::read_drives(self.monitor.get());
        let saved = settings::get().servers.clone();
        for drive in drives.iter().filter(|d| !is_hidden(&Target::Drive((*d).clone()))) {
            let section = if drive.network { &self.servers } else { &self.drives };
            let (row, line, text) = self.row(section, &gtk::Image::from_gicon(&drive.icon), &drive.name, Target::Drive(drive.clone()));
            let Some(path) = drive.path.clone() else {
                row.add_css_class("unmounted");
                row.set_tooltip_text(Some(t!("Not mounted. Click to open.")));
                continue;
            };
            let to = path.clone();
            places::accept_files(&row, move || Some(Location::Path(to.clone())));
            let removable = drive.network || drive.mount.as_ref().is_some_and(|m| m.can_eject()) || drive.volume.as_ref().is_some_and(|v| v.can_eject());
            if drive.image.is_some() || drive.cloud.is_some() || drive.mount.is_some() && removable {
                let eject = ui::icon_button("media-eject-symbolic", &if drive.network { t!("Disconnect from {name}", name = drive.name) } else { t!("Eject {name}", name = drive.name) });
                eject.add_css_class("eject");
                eject.connect_clicked(glib::clone!(#[weak(rename_to = window)] self.window.upgrade().unwrap(), #[strong] drive, move |_| {
                    glib::spawn_future_local(glib::clone!(#[strong] drive, async move { places::eject(&window, &drive).await }));
                }));
                line.append(&eject);
            }
            if !drive.network {
                glib::spawn_future_local(glib::clone!(#[weak] text, #[weak] row, async move {
                    let Some(space) = places::space(&path).await else { return };
                    let meter = Meter::new(40);
                    meter.set(space.used());
                    meter.set_hexpand(true);
                    text.append(&meter);
                    row.set_tooltip_text(Some(&t!("{free} free of {total}", free = format::size(space.free), total = format::size(space.total))));
                }));
            }
        }
        for server in saved {
            let at = gio::File::for_uri(&server.uri);
            let live = drives.iter().any(|d| d.mount.as_ref().is_some_and(|m| { let root = m.root(); at.equal(&root) || at.has_prefix(&root) }));
            if !live && !is_hidden(&Target::Server(server.clone())) {
                let (row, ..) = self.row(&self.servers, &gtk::Image::from_icon_name("network-server-symbolic"), &server.name, Target::Server(server.clone()));
                row.add_css_class("unmounted");
                row.set_tooltip_text(Some(&server.uri));
            }
        }
        for remote in cloud::known() {
            let open = drives.iter().any(|d| d.cloud.as_ref() == Some(&remote.name));
            if !open && !is_hidden(&Target::Cloud(remote.clone())) {
                let (row, ..) = self.row(&self.servers, &gtk::Image::from_icon_name("obsidra-cloud-symbolic"), &remote.name, Target::Cloud(remote.clone()));
                row.add_css_class("unmounted");
                row.set_tooltip_text(Some(&t!("{service}, not open now. Click to open.", service = remote.service())));
            }
        }
        let (row, ..) = self.row(&self.servers, &gtk::Image::from_icon_name("list-add-symbolic"), t!("Connect to server"), Target::Connect);
        row.add_css_class("unmounted");
        self.follow();
    }

    /// Marks the row of the place the active pane shows.
    pub fn follow(&self) {
        let Some(at) = self.window.upgrade().and_then(|w| w.try_pane()).map(|p| p.location()) else { return };
        if let Some(tree) = self.tree.get().filter(|_| settings::get().show_tree) {
            tree.follow(&at);
        }
        let mut found = false;
        for section in [&self.fixed, &self.pins, &self.searches, &self.drives, &self.servers] {
            let index = section.rows.borrow().iter().position(|t| match (t, &at) {
                (Target::Go(l), at) => l == at,
                (Target::Search(s), at) => s.at == *at,
                (Target::Pin(p), Location::Path(at)) => p == at,
                (Target::Drive(d), Location::Path(at)) => d.path.as_ref() == Some(at),
                _ => false,
            });
            match index.filter(|_| !found).and_then(|i| section.list.row_at_index(i as i32)) {
                Some(row) => section.list.select_row(Some(&row)),
                None => section.list.unselect_all(),
            }
            found |= index.is_some();
        }
        let tag = if let Location::Tag(t) = &at { tags::TAGS.iter().position(|n| n == t) } else { None };
        let mut dot = self.tags.first_child();
        let mut i = 0;
        while let Some(d) = dot {
            if tag == Some(i) { d.add_css_class("here") } else { d.remove_css_class("here") }
            (dot, i) = (d.next_sibling(), i + 1);
        }
    }

    fn section_of(&self, list: &gtk::ListBox) -> Option<&Section> {
        [&self.fixed, &self.pins, &self.searches, &self.drives, &self.servers].into_iter().find(|s| s.list == *list)
    }

    fn activate(&self, list: &gtk::ListBox, index: usize, new_tab: bool) {
        let (Some(section), Some(window)) = (self.section_of(list), self.window.upgrade()) else { return };
        let go = |at: &Location| if new_tab { window.open_tab(at) } else { window.go(at) };
        match section.rows.borrow().get(index) {
            Some(Target::Go(at) | Target::Search(Saved { at, .. })) => go(at),
            Some(Target::Pin(path)) => go(&Location::Path(path.clone())),
            Some(Target::Drive(drive)) => {
                glib::spawn_future_local(glib::clone!(#[strong] window, #[strong] drive, async move {
                    places::open_drive(&window, &drive, new_tab).await;
                    window.close_overlay_sidebar();
                }));
            }
            Some(Target::Server(server)) => connect(&window, server.uri.clone(), new_tab),
            Some(Target::Cloud(remote)) => cloud::open(&window, &remote.name, new_tab),
            Some(Target::Connect) => crate::connect::present(&window),
            None => {}
        }
        // A click must not leave the row marked when the pane went nowhere.
        glib::idle_add_local_once(glib::clone!(#[weak] window, move || window.sidebar().follow()));
    }

    fn menu(&self, list: &gtk::ListBox, index: usize, row: &gtk::ListBoxRow, at: Option<(f64, f64)>) {
        let (Some(section), Some(window)) = (self.section_of(list), self.window.upgrade()) else { return };
        let rows = section.rows.borrow();
        let Some(target) = rows.get(index) else { return };
        if matches!(target, Target::Connect) {
            return;
        }
        let act = |new_tab: bool| -> Box<dyn Fn()> { Box::new(glib::clone!(#[weak] window, #[weak] list, move || window.sidebar().activate(&list, index, new_tab))) };
        let mut items: Vec<MenuItem> = vec![(t!("Open"), act(false))];
        if window.chooser().is_none() {
            items.push((t!("Open in new tab"), act(true)));
        }
        match target {
            Target::Go(Location::Trash) => items.push((t!("Empty trash…"), Box::new(glib::clone!(#[weak] window, move || window.empty_trash())))),
            Target::Pin(path) => {
                let (old, gone) = (path.clone(), path.clone());
                items.push((t!("Rename label…"), Box::new(glib::clone!(#[weak] window, move || {
                    glib::spawn_future_local(glib::clone!(#[strong] old, async move {
                        let Some(name) = ui::ask_text(&window, t!("Name in the sidebar"), &places::label(&old), t!("Rename")).await else { return };
                        settings::update(|s| {
                            // Typing the folder's own name again drops the label.
                            if name == Location::Path(old.clone()).title() { s.labels.remove(&old) } else { s.labels.insert(old, name) };
                        });
                    }));
                }))));
                items.push((t!("Unpin"), Box::new(move || settings::update(|s| {
                    s.bookmarks.retain(|b| *b != gone);
                    s.labels.remove(&gone);
                }))));
            }
            Target::Drive(drive) if drive.mount.is_some() || drive.image.is_some() || drive.cloud.is_some() => {
                let d = drive.clone();
                items.push((if d.network { t!("Disconnect") } else { t!("Unmount and eject") }, Box::new(glib::clone!(#[weak] window, move || {
                    glib::spawn_future_local(glib::clone!(#[strong] d, async move { places::eject(&window, &d).await }));
                }))));
                if let Some(m) = drive.mount.as_ref().filter(|m| m.root().path().is_none() || drive.network) {
                    let server = Server { name: drive.name.clone(), uri: m.root().uri().into() };
                    if !settings::get().servers.contains(&server) {
                        items.push((t!("Keep in sidebar"), Box::new(move || settings::update(|s| s.servers.push(server.clone())))));
                    }
                }
            }
            Target::Search(saved) => {
                let (old, gone) = (saved.clone(), saved.clone());
                items.push((t!("Edit…"), Box::new(glib::clone!(#[weak] window, move || searches::edit(&window, &old)))));
                items.push((t!("Remove"), Box::new(move || settings::update(|s| s.searches.retain(|s| *s != gone)))));
            }
            Target::Cloud(remote) => {
                let gone = remote.clone();
                items.push((t!("Remove this cloud drive…"), Box::new(glib::clone!(#[weak] window, move || {
                    glib::spawn_future_local(glib::clone!(#[strong] gone, async move { cloud::forget(&window, &gone).await }));
                }))));
            }
            Target::Server(server) => {
                let gone = server.clone();
                items.push((t!("Forget this server"), Box::new(move || settings::update(|s| s.servers.retain(|s| *s != gone)))));
            }
            _ => {}
        }
        if let Some((key, name)) = key_of(target) {
            items.push(ui::gap());
            items.push((t!("Hide from the sidebar"), Box::new(glib::clone!(#[weak] window, move || {
                window.toast(&t!("{name} is hidden. Preferences, Panels brings it back.", name));
                settings::update(|s| _ = s.hidden_places.insert(key.clone(), name.clone()));
            }))));
        }
        ui::popup(row, at, items);
    }
}

/// How a hidden place is remembered, and its name for people. Pins are unpinned instead.
fn key_of(target: &Target) -> Option<(String, String)> {
    match target {
        Target::Go(at) => Some((at.title(), at.title())),
        // The same place, open or not.
        Target::Drive(Drive { cloud: Some(name), .. }) | Target::Cloud(Remote { name, .. }) => Some((format!("cloud:{name}"), name.clone())),
        Target::Drive(d) => Some((format!("drive:{}", d.name), d.name.clone())),
        Target::Server(s) => Some((s.uri.clone(), s.name.clone())),
        Target::Pin(_) | Target::Search(_) | Target::Connect => None,
    }
}

fn is_hidden(target: &Target) -> bool {
    key_of(target).is_some_and(|(key, _)| settings::get().hidden_places.contains_key(&key))
}

/// The folder tree has a setting of its own, since a command switches it.
pub fn section_shown(s: &Settings, title: &str) -> bool {
    if title == "Folders" { s.show_tree } else { !s.hidden_sections.iter().any(|h| h == title) }
}

pub fn hide_section(s: &mut Settings, title: &str) {
    if title == "Folders" { s.show_tree = false } else if section_shown(s, title) { s.hidden_sections.push(title.into()) }
}

pub fn show_section(s: &mut Settings, title: &str) {
    if title == "Folders" { s.show_tree = true } else { s.hidden_sections.retain(|h| h != title) }
}

/// Connects in the background and opens the folder.
pub fn connect(window: &Window, uri: String, new_tab: bool) {
    let (window, stop) = (window.clone(), gio::Cancellable::new());
    let toast = cloud::waiting(&window, t!("Connecting…"), glib::clone!(#[strong] stop, move || stop.cancel()));
    glib::spawn_future_local(async move {
        let done = gio::CancellableFuture::new(places::connect(&window, &uri), stop).await;
        toast.dismiss();
        match done {
            Ok(Ok(path)) if new_tab => window.open_tab(&Location::Path(path)),
            Ok(Ok(path)) => window.go(&Location::Path(path)),
            Ok(Err(why)) => window.toast(&why),
            Err(_) => {}
        }
    });
}

fn pin(value: &glib::Value, at: usize) {
    let Ok(files) = value.get::<gdk::FileList>() else { return };
    let paths: Vec<PathBuf> = files.files().iter().filter_map(|f| f.path()).collect();
    glib::spawn_future_local(async move {
        let folders: Vec<PathBuf> = gio::spawn_blocking(move || paths.into_iter().filter(|p| p.is_dir()).collect()).await.unwrap_or_default();
        settings::update(|s| {
            for folder in folders.into_iter().rev().filter(|f| !s.bookmarks.contains(f)).collect::<Vec<_>>() {
                s.bookmarks.insert(at.min(s.bookmarks.len()), folder);
            }
        });
    });
}
