//! Disk usage: a map to click into, and the same thing as a list, biggest first.

use obsidra_core::{lang::tr, t, tn};
use super::treemap::{Go, KINDS, Treemap, kind_of};
use super::{folder, short};
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::ops::Request;
use obsidra_core::usage::{self, Node};
use obsidra_core::{Cancel, Location, format};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Rows the list shows; what is below that is a crumb in the map too.
const ROWS: usize = 120;

struct View {
    window: Window,
    dialog: adw::Dialog,
    root: PathBuf,
    tree: RefCell<Arc<Node>>,
    /// The folder on show, below `root`.
    at: RefCell<Vec<OsString>>,
    /// False while the numbers still grow.
    done: Cell<bool>,
    map: Treemap,
    list: gtk::ListBox,
    /// The rows of the folder on show by their names.
    rows: RefCell<HashMap<OsString, Row>>,
    crumbs: gtk::Box,
    total: gtk::Label,
    count: gtk::Label,
    hint: gtk::Label,
    up: gtk::Button,
}

/// What changes in a row while its folder is measured.
struct Row {
    row: gtk::ListBoxRow,
    size: gtk::Label,
    bar: gtk::ProgressBar,
    trash: gtk::Button,
}

impl Drop for View {
    fn drop(&mut self) {
        // Every file of a big folder is in here.
        let tree = (self.tree.take(), self.map.take_node());
        gio::spawn_blocking(move || drop(tree));
    }
}

pub fn open(window: &Window) {
    let Some(root) = folder(window) else { return };
    let map = Treemap::new();
    map.set_hexpand(true);
    map.set_vexpand(true);
    let label = |classes: &[&str]| gtk::Label::builder().xalign(0.0).css_classes(classes.to_vec()).ellipsize(pango::EllipsizeMode::End).build();
    let (total, count, hint) = (label(&["usage-total"]), label(&["soft"]), label(&["soft", "caption"]));
    hint.set_hexpand(true);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["usage-list"]).build();
    let up = gtk::Button::builder().icon_name("go-up-symbolic").tooltip_text(t!("Parent folder")).sensitive(false).build();
    let crumbs = gtk::Box::builder().css_classes(["crumbs"]).build();

    let sums = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).margin_start(12).margin_bottom(12).build();
    sums.append(&total);
    sums.append(&count);
    let side = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(330).hexpand(false).build();
    side.append(&sums);
    side.append(&gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build());

    let legend = gtk::Box::builder().spacing(14).build();
    for (kind, name) in KINDS {
        let one = gtk::Box::builder().spacing(6).build();
        one.append(&gtk::Box::builder().css_classes(["dot", &format!("kind-{kind}")]).valign(gtk::Align::Center).build());
        one.append(&gtk::Label::builder().label(tr(name)).css_classes(["soft", "caption"]).build());
        legend.append(&one);
    }
    let under = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(8).build();
    under.append(&hint);
    under.append(&legend);
    let left = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
    left.append(&map);
    left.append(&under);
    let body = gtk::Box::builder().spacing(16).margin_start(18).margin_end(8).margin_top(4).margin_bottom(14).build();
    body.append(&left);
    body.append(&side);

    let header = adw::HeaderBar::builder().title_widget(&crumbs).build();
    header.pack_start(&up);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title(t!("Disk usage")).content_width(1060).content_height(680).child(&page).build();

    let view = Rc::new(View { window: window.clone(), dialog, root, tree: RefCell::default(), at: RefCell::default(), done: Cell::new(false), map, list, rows: RefCell::default(), crumbs, total, count, hint, up });
    view.up.connect_clicked(glib::clone!(#[weak] view, move |_| view.go_up()));
    view.map.connect_local("clicked", false, glib::clone!(#[weak] view, #[upgrade_or] None, move |v| {
        view.enter(&v[1].get::<String>().unwrap());
        None
    }));
    view.map.connect_local("hovered", false, glib::clone!(#[weak] view, #[upgrade_or] None, move |v| {
        view.hovered(&v[1].get::<String>().unwrap());
        None
    }));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(#[weak] view, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, state| {
        if key == gtk::gdk::Key::BackSpace || (key == gtk::gdk::Key::Up && state.contains(gtk::gdk::ModifierType::ALT_MASK)) {
            view.go_up();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }));
    view.dialog.add_controller(keys);
    view.dialog.present(Some(window));
    measure(view);
}

fn measure(view: Rc<View>) {
    let cancel = Cancel::default();
    // The open dialog keeps the view alive; closing it lets go and ends the scan.
    let alive = RefCell::new(Some(view.clone()));
    view.dialog.connect_closed(glib::clone!(#[strong] cancel, move |_| {
        cancel.cancel();
        alive.take();
    }));
    view.total.set_label(t!("Measuring…"));
    view.count.set_label(&short(&view.root));
    let (send, partial) = async_channel::bounded::<Node>(1);
    let root = view.root.clone();
    let scan = gio::spawn_blocking(move || {
        usage::scan(&root, &cancel, &|node| {
            let _ = send.force_send(node);
        })
    });
    let view = Rc::downgrade(&view);
    glib::spawn_future_local(async move {
        while let Ok(node) = partial.recv().await {
            let Some(view) = view.upgrade() else { return };
            view.tree.replace(Arc::new(node));
            view.refresh(Go::Stay);
            drop(view);
            // Often enough to look alive, seldom enough to read.
            glib::timeout_future(Duration::from_millis(500)).await;
        }
        let result = scan.await;
        let Some(view) = view.upgrade() else { return };
        view.done.set(true);
        match result {
            Ok(Ok(found)) => {
                view.tree.replace(Arc::new(found.root));
                view.refresh(Go::Stay);
                if found.unreadable > 0 {
                    view.hint.set_label(&tn!("{n} folder could not be read", "{n} folders could not be read", n = found.unreadable));
                }
            }
            Ok(Err(e)) => {
                view.total.set_label(t!("Could not measure this folder"));
                view.count.set_label(&format!("{e:#}"));
            }
            Err(_) => view.total.set_label(t!("Could not measure this folder")),
        }
    });
}

impl View {
    fn enter(self: &Rc<Self>, name: &str) {
        let go = {
            let tree = self.tree.borrow();
            let Some(child) = tree.at(&self.at.borrow()).and_then(|n| n.children.iter().find(|c| c.name.to_string_lossy() == name)) else { return };
            // While measuring, only the first level is known.
            if !child.is_dir || !self.done.get() {
                return;
            }
            child.name.clone()
        };
        self.at.borrow_mut().push(go.clone());
        self.refresh(Go::In(go));
    }

    fn go_up(self: &Rc<Self>) {
        let last = self.at.borrow_mut().pop();
        if let Some(name) = last {
            self.refresh(Go::Out(name));
        }
    }

    /// From a crumb: straight up to `depth` levels below the start.
    fn go_to(self: &Rc<Self>, depth: usize) {
        let from = self.at.borrow().get(depth).cloned();
        if let Some(name) = from {
            self.at.borrow_mut().truncate(depth);
            self.refresh(Go::Out(name));
        }
    }

    fn hovered(&self, name: &str) {
        let tree = self.tree.borrow();
        let Some(node) = tree.at(&self.at.borrow()) else { return };
        let child = node.children.iter().find(|c| !name.is_empty() && c.name.to_string_lossy() == name);
        self.hint.set_label(&child.map_or_else(String::new, |c| describe(c, node)));
        for at in 0.. {
            let Some(row) = self.list.row_at_index(at) else { break };
            if child.is_some_and(|c| node.children[at as usize].name == c.name) { row.add_css_class("lit") } else { row.remove_css_class("lit") }
        }
    }

    fn refresh(self: &Rc<Self>, go: Go) {
        let tree = self.tree.borrow();
        let at = self.at.borrow();
        let Some(node) = tree.at(&at) else { return };
        self.total.set_label(&format::size(node.size));
        let files = tn!("{n} file", "{n} files", n = node.files);
        self.count.set_label(&if self.done.get() { files } else { t!("{files} so far…", files) });
        self.hint.set_label("");
        self.up.set_sensitive(!at.is_empty());
        self.show_crumbs(&at);
        // Rows come, go and change places; the keyboard stays with them.
        let row = match &go {
            Go::In(_) => Some(0),
            Go::Out(name) => node.children.iter().position(|c| c.name == *name),
            Go::Stay if self.list.row_at_index(0).is_none() => Some(0),
            Go::Stay => (0..).map_while(|i| self.list.row_at_index(i)).position(|r| r.has_focus() || r.focus_child().is_some()),
        };
        if !matches!(go, Go::Stay) {
            self.list.remove_all();
            self.rows.take();
        }
        self.show_rows(node);
        if let Some(row) = row.and_then(|i| self.list.row_at_index(i as i32)) {
            row.grab_focus();
        }
        self.map.show_node(node.clone(), go);
    }

    fn show_crumbs(self: &Rc<Self>, at: &[OsString]) {
        while let Some(old) = self.crumbs.first_child() {
            self.crumbs.remove(&old);
        }
        let first = Location::Path(self.root.clone()).title();
        let names: Vec<String> = std::iter::once(first).chain(at.iter().map(|n| n.to_string_lossy().into_owned())).collect();
        // The start and the last two are what matters when it gets deep.
        let hidden = if names.len() > 4 { 1..names.len() - 2 } else { 0..0 };
        for (depth, name) in names.iter().enumerate() {
            if hidden.contains(&depth) && depth != hidden.start {
                continue;
            }
            if depth > 0 {
                self.crumbs.append(&gtk::Label::builder().label("/").css_classes(["soft"]).build());
            }
            if hidden.contains(&depth) {
                self.crumbs.append(&gtk::Label::builder().label("…").css_classes(["soft"]).tooltip_text(names[hidden.clone()].join(" / ")).build());
                continue;
            }
            let text = gtk::Label::builder().label(name).ellipsize(pango::EllipsizeMode::Middle).max_width_chars(24).build();
            let last = depth == names.len() - 1;
            let crumb = gtk::Button::builder().child(&text).css_classes(if last { vec!["flat", "here"] } else { vec!["flat"] }).tooltip_text(name).build();
            crumb.connect_clicked(glib::clone!(#[weak(rename_to = view)] self, move |_| view.go_to(depth)));
            self.crumbs.append(&crumb);
        }
    }

    fn show_rows(self: &Rc<Self>, node: &Node) {
        let mut old = self.rows.take();
        let mut rows = HashMap::new();
        for (at, child) in (0..).zip(node.children.iter().take(ROWS)) {
            let row = old.remove(&child.name).unwrap_or_else(|| self.row(child));
            row.size.set_label(&format::size(child.size));
            row.bar.set_fraction(child.size as f64 / node.size.max(1) as f64);
            row.trash.set_sensitive(self.done.get());
            row.row.set_tooltip_text(Some(&describe(child, node)));
            if self.list.row_at_index(at).as_ref() != Some(&row.row) {
                if row.row.parent().is_some() {
                    self.list.remove(&row.row);
                }
                self.list.insert(&row.row, at);
            }
            rows.insert(child.name.clone(), row);
        }
        // What went, and the line at the end.
        while let Some(rest) = self.list.row_at_index(rows.len() as i32) {
            self.list.remove(&rest);
        }
        self.rows.replace(rows);
        if node.children.is_empty() && self.done.get() {
            self.list.append(&gtk::Label::builder().label(t!("This folder is empty")).css_classes(["soft"]).margin_top(24).build());
        }
        let more = node.children.len().saturating_sub(ROWS) as u64 + node.rest.files;
        if more > 0 {
            let text = tn!("and {n} smaller item", "and {n} smaller items", n = more);
            self.list.append(&gtk::ListBoxRow::builder().activatable(false).child(&gtk::Label::builder().label(text).xalign(0.0).css_classes(["soft", "caption"]).build()).build());
        }
    }

    fn row(self: &Rc<Self>, child: &Node) -> Row {
        let mark: gtk::Widget = if child.is_dir {
            gtk::Image::builder().icon_name("folder-symbolic").css_classes(["soft"]).build().upcast()
        } else {
            gtk::Box::builder().css_classes(["dot", &format!("kind-{}", KINDS[kind_of(&child.name)].0)]).valign(gtk::Align::Center).margin_start(3).margin_end(4).build().upcast()
        };
        let name = gtk::Label::builder().label(child.name.to_string_lossy()).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).build();
        let size = gtk::Label::builder().css_classes(["soft", "row-size"]).build();
        let bar = gtk::ProgressBar::builder().css_classes(["share"]).build();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&name);
        line.append(&size);
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).hexpand(true).valign(gtk::Align::Center).build();
        text.append(&line);
        text.append(&bar);

        let path = self.root.join(self.at.borrow().iter().collect::<PathBuf>()).join(&child.name);
        let show = gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text(t!("Show in a new tab")).css_classes(["flat", "row-tool"]).valign(gtk::Align::Center).build();
        let place = if child.is_dir { path.clone() } else { path.parent().unwrap_or(&path).to_owned() };
        show.connect_clicked(glib::clone!(#[weak(rename_to = view)] self, move |_| {
            view.window.open_tab(&Location::Path(place.clone()));
            view.dialog.close();
        }));
        let trash = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text(t!("Move to trash")).css_classes(["flat", "row-tool"]).valign(gtk::Align::Center).build();
        let gone = child.name.clone();
        trash.connect_clicked(glib::clone!(#[weak(rename_to = view)] self, move |b| {
            b.set_sensitive(false);
            view.trash(path.clone(), gone.clone());
        }));
        // Under the pointer the tools take the place of the size.
        let tools = gtk::Box::builder().spacing(2).halign(gtk::Align::End).valign(gtk::Align::Start).css_classes(["row-tools"]).build();
        tools.append(&show);
        tools.append(&trash);
        let both = gtk::Overlay::builder().child(&text).build();
        both.add_overlay(&tools);
        let all = gtk::Box::builder().spacing(10).build();
        all.append(&mark);
        all.append(&both);
        let row = gtk::ListBoxRow::builder().child(&all).activatable(child.is_dir).build();
        let (hovered, entered) = (child.name.clone(), child.name.to_string_lossy().into_owned());
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(glib::clone!(#[weak(rename_to = view)] self, move |_, _, _| view.map.set_hover(Some(hovered.clone()))));
        motion.connect_leave(glib::clone!(#[weak(rename_to = view)] self, move |_| view.map.set_hover(None)));
        row.add_controller(motion);
        row.connect_activate(glib::clone!(#[weak(rename_to = view)] self, move |_| view.enter(&entered)));
        Row { row, size, bar, trash }
    }

    /// The operation runs elsewhere and may ask or fail, so the numbers change once the file is really gone.
    fn trash(self: &Rc<Self>, path: PathBuf, name: OsString) {
        let mut inside = self.at.borrow().clone();
        inside.push(name);
        transfers::start(&self.window, Request::Trash(vec![path.clone()]));
        let view = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            for _ in 0..150 {
                glib::timeout_future(Duration::from_millis(200)).await;
                let look = path.clone();
                let there = gio::spawn_blocking(move || look.symlink_metadata().is_ok()).await.unwrap_or(true);
                let Some(view) = view.upgrade() else { return };
                if !there {
                    Arc::make_mut(&mut view.tree.borrow_mut()).remove(&inside);
                    // Someone may have gone into it meanwhile.
                    if view.at.borrow().starts_with(&inside) {
                        view.at.borrow_mut().truncate(inside.len() - 1);
                    }
                    view.refresh(Go::Stay);
                    return;
                }
            }
        });
    }
}

fn describe(child: &Node, parent: &Node) -> String {
    let share = child.size as f64 * 100.0 / parent.size.max(1) as f64;
    let share = if share < 1.0 { t!("less than 1%").into() } else { format!("{share:.0}%") };
    let what = if child.is_dir { child.label() } else { format::size(child.size) };
    format!("{}: {what}, {share}", child.name.to_string_lossy())
}
