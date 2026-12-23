//! The folder tree in the sidebar. Branches are read when they open, watched while they are open, and forgotten
//! once they are shut.

use obsidra_core::t;
use crate::ui::{self, MenuItem};
use crate::window::Window;
use crate::{clipboard, places, settings, transfers, watch};
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::ops::{Request, names};
use obsidra_core::{Location, sort};
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

// shortcut: more branches than this in one folder are not shown, worth a virtual list if someone misses them.
const MOST: usize = 400;

struct Node {
    path: PathBuf,
    tree: Weak<Tree>,
    all: gtk::Box,
    arrow: gtk::Button,
    name: gtk::Button,
    body: gtk::Revealer,
    column: gtk::Box,
    level: i32,
    branches: RefCell<Vec<Rc<Node>>>,
    open: Cell<bool>,
    watch: RefCell<Option<gio::FileMonitor>>,
    due: Cell<bool>,
}

pub struct Tree {
    pub widget: gtk::Box,
    window: glib::WeakRef<Window>,
    roots: RefCell<Vec<Rc<Node>>>,
    here: RefCell<Option<Rc<Node>>>,
    /// Counts the places followed: only the newest may still open branches.
    turn: Cell<u64>,
}

/// The folders in `dir` by name, and whether each has folders of its own. Reads the disk.
fn read(dir: &Path, hidden: bool) -> std::io::Result<Vec<(OsString, bool)>> {
    let shown = |name: &OsString| hidden || name.as_encoded_bytes().first() != Some(&b'.');
    // A link to a folder counts as one, as in the listing.
    let is_dir = |e: &std::fs::DirEntry| e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir()));
    let mut found: Vec<_> = std::fs::read_dir(dir)?.flatten().filter(|e| shown(&e.file_name()) && is_dir(e)).map(|e| e.file_name()).collect();
    found.sort_by(|a, b| sort::natural(a.as_encoded_bytes(), b.as_encoded_bytes()));
    found.truncate(MOST);
    // Undecided after a thousand files: better an arrow that opens nothing than a branch nobody finds.
    let deeper = |name: &OsString| std::fs::read_dir(dir.join(name)).is_ok_and(|inside| inside.flatten().enumerate().any(|(i, e)| i > 1000 || (shown(&e.file_name()) && is_dir(&e))));
    Ok(found.into_iter().map(|name| (deeper(&name), name)).map(|(deep, name)| (name, deep)).collect())
}

impl Node {
    fn new(tree: &Rc<Tree>, path: PathBuf, label: &str, level: i32, deep: bool) -> Rc<Self> {
        let arrow = gtk::Button::builder().icon_name("pan-end-symbolic").tooltip_text(t!("Show the folders inside")).css_classes(["flat", "tree-arrow"]).focusable(false).valign(gtk::Align::Center).build();
        arrow.update_property(&[gtk::accessible::Property::Label(t!("Show the folders inside"))]);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&gtk::Image::from_icon_name(places::icon(&Location::Path(path.clone()))));
        line.append(&gtk::Label::builder().label(label).single_line_mode(true).ellipsize(pango::EllipsizeMode::End).xalign(0.0).build());
        let name = gtk::Button::builder().child(&line).css_classes(["flat", "tree-name"]).hexpand(true).focus_on_click(false).accessible_role(gtk::AccessibleRole::TreeItem).build();
        name.update_property(&[gtk::accessible::Property::Label(label), gtk::accessible::Property::Level(level + 1)]);
        let row = gtk::Box::builder().margin_start(level * 13).build();
        row.append(&arrow);
        row.append(&name);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let body = gtk::Revealer::builder().child(&column).transition_duration(200).build();
        let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
        all.append(&row);
        all.append(&body);
        let node = Rc::new(Node { path, tree: Rc::downgrade(tree), all, arrow, name, body, column, level, branches: RefCell::default(), open: Cell::default(), watch: RefCell::default(), due: Cell::default() });
        node.set_deep(deep);
        node.connect();
        node
    }

    fn connect(self: &Rc<Self>) {
        self.arrow.connect_clicked(glib::clone!(#[weak(rename_to = node)] self, move |_| node.toggle()));
        self.name.connect_clicked(glib::clone!(#[weak(rename_to = node)] self, move |_| if let Some(window) = node.window() {
            window.go(&Location::Path(node.path.clone()));
        }));
        let middle = gtk::GestureClick::builder().button(2).build();
        middle.connect_released(glib::clone!(#[weak(rename_to = node)] self, move |_, _, _, _| if let Some(window) = node.window() {
            window.open_tab(&Location::Path(node.path.clone()));
        }));
        self.name.add_controller(middle);
        // As in every tree: right opens or goes in, left shuts or goes out.
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = node)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            match ui::ahead(&node.name, key) {
                _ if !mods.is_empty() => return glib::Propagation::Proceed,
                gdk::Key::Right if !node.open.get() && node.arrow.is_sensitive() => node.toggle(),
                gdk::Key::Right => _ = node.branches.borrow().first().map(|b| b.name.grab_focus()),
                gdk::Key::Left if node.open.get() => node.toggle(),
                gdk::Key::Left => _ = node.tree.upgrade().and_then(|t| t.find(node.path.parent()?)).map(|up| up.name.grab_focus()),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        self.name.add_controller(keys);
        ui::on_context(&self.name, glib::clone!(#[weak(rename_to = node)] self, move |at| node.menu(at)));
        let to = self.path.clone();
        places::accept_files(&self.name, move || Some(Location::Path(to.clone())));
        // A branch opens for files held over it.
        let over = gtk::DropControllerMotion::new();
        over.connect_enter(glib::clone!(#[weak(rename_to = node)] self, move |over, _, _| {
            glib::timeout_add_local_once(Duration::from_millis(750), glib::clone!(#[weak] over, #[weak] node, move || if over.contains_pointer() && !node.open.get() && node.arrow.is_sensitive() {
                node.toggle();
            }));
        }));
        self.name.add_controller(over);
        self.body.connect_child_revealed_notify(glib::clone!(#[weak(rename_to = node)] self, move |body| if !body.is_child_revealed() && !node.open.get() {
            node.branches.take().iter().for_each(|b| node.column.remove(&b.all));
        }));
    }

    fn window(&self) -> Option<Window> {
        self.tree.upgrade()?.window.upgrade()
    }

    fn set_deep(&self, deep: bool) {
        self.arrow.set_sensitive(deep);
        self.arrow.set_opacity(if deep { 1.0 } else { 0.0 });
    }

    fn toggle(self: &Rc<Self>) {
        if self.open.get() {
            self.shut();
        } else {
            glib::spawn_future_local(glib::clone!(#[strong(rename_to = node)] self, async move { node.unfold().await }));
        }
    }

    fn mark_open(&self, open: bool) {
        self.open.set(open);
        self.body.set_reveal_child(open);
        self.name.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
        if open { self.arrow.add_css_class("open") } else { self.arrow.remove_css_class("open") }
    }

    fn shut(&self) {
        self.mark_open(false);
        self.watch.take();
    }

    async fn unfold(self: &Rc<Self>) {
        if self.open.get() {
            return;
        }
        let watch = watch::folder(self.path.clone()).await;
        if let Err(e) = self.fill().await {
            if let Some(window) = self.window() {
                window.toast(&t!("The folder can't be opened. {why}", why = obsidra_core::ops::explain(&e)));
            }
            return;
        }
        self.mark_open(true);
        if let Some(watch) = watch {
            use gio::FileMonitorEvent::*;
            watch.connect_changed(glib::clone!(#[weak(rename_to = node)] self, move |_, _, _, event| if matches!(event, Created | Deleted | Renamed | MovedIn | MovedOut) {
                node.changed();
            }));
            self.watch.replace(Some(watch));
        }
    }

    /// Many changes in a row become one look at the disk.
    fn changed(self: &Rc<Self>) {
        if self.open.get() && !self.due.replace(true) {
            glib::timeout_add_local_once(Duration::from_millis(400), glib::clone!(#[weak(rename_to = node)] self, move || {
                node.due.set(false);
                glib::spawn_future_local(async move { node.fill().await });
            }));
        }
    }

    /// Brings the branches in line with the disk; those that stay keep what is open in them.
    async fn fill(self: &Rc<Self>) -> std::io::Result<()> {
        let (path, hidden) = (self.path.clone(), settings::get().show_hidden);
        let found = gio::spawn_blocking(move || read(&path, hidden)).await.unwrap_or_else(|_| Ok(vec![]))?;
        let Some(tree) = self.tree.upgrade() else { return Ok(()) };
        self.set_deep(!found.is_empty());
        let mut old = self.branches.take();
        let mut new: Vec<Rc<Node>> = vec![];
        for (name, deep) in found {
            let path = self.path.join(&name);
            let node = match old.iter().position(|b| b.path == path) {
                Some(at) => {
                    let node = old.remove(at);
                    node.set_deep(deep);
                    node
                }
                None => {
                    let node = Node::new(&tree, path, &name.to_string_lossy(), self.level + 1, deep);
                    self.column.append(&node.all);
                    node
                }
            };
            self.column.reorder_child_after(&node.all, new.last().map(|n| &n.all));
            new.push(node);
        }
        old.iter().for_each(|gone| self.column.remove(&gone.all));
        self.branches.replace(new);
        Ok(())
    }

    fn menu(self: &Rc<Self>, at: Option<(f64, f64)>) {
        let Some(window) = self.window() else { return };
        let path = self.path.clone();
        let root = self.level == 0;
        let act = |f: fn(&Window, PathBuf)| -> Box<dyn Fn()> { Box::new(glib::clone!(#[weak] window, #[strong] path, move || f(&window, path.clone()))) };
        let mut items: Vec<MenuItem> = vec![(t!("Open"), act(|w, p| w.go(&Location::Path(p)))), (t!("Open in new tab"), act(|w, p| w.open_tab(&Location::Path(p))))];
        if window.panes().len() == 2 {
            items.push((t!("Open in the other pane"), act(|w, p| if let Some(other) = w.tab().other() { other.navigate(&Location::Path(p)) })));
        }
        items.push(ui::gap());
        if !root {
            items.push((t!("Cut"), act(|_, p| clipboard::set_files(&[p], true))));
        }
        items.push((t!("Copy"), act(|_, p| clipboard::set_files(&[p], false))));
        if clipboard::can_paste() {
            items.push((t!("Paste into folder"), act(|w, p| clipboard::paste(w, &p))));
        }
        items.push((t!("Copy path"), act(|w, p| {
            clipboard::set_text(&p.to_string_lossy());
            w.toast(t!("Path copied"));
        })));
        items.push(ui::gap());
        items.push((t!("New folder inside…"), act(|w, p| ask(w, t!("New folder"), t!("New folder"), t!("Create"), move |name| Request::NewFolder(p.join(name))))));
        if !root {
            items.push((t!("Rename…"), act(|w, p| {
                let old = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                ask(w, t!("Rename the folder"), &old, t!("Rename"), move |name| Request::Rename(vec![(p.clone(), p.with_file_name(name))]));
            })));
            items.push((t!("Move to trash"), act(|w, p| transfers::start(w, Request::Trash(vec![p])))));
        }
        items.push(ui::gap());
        if path.to_str().is_some() && !settings::get().bookmarks.contains(&path) {
            items.push((t!("Pin to the sidebar"), act(|_, p| settings::update(|s| s.bookmarks.push(p)))));
        }
        items.push((t!("Properties"), act(|w, p| transfers::properties(w, vec![p]))));
        ui::popup(&self.name, at, items);
    }
}

fn ask(window: &Window, title: &'static str, now: &str, yes: &'static str, request: impl FnOnce(String) -> Request + 'static) {
    let (window, now) = (window.clone(), now.to_owned());
    glib::spawn_future_local(async move {
        let Some(name) = ui::ask_text(&window, title, &now, yes).await.filter(|n| *n != now || yes == t!("Create")) else { return };
        match names::problem(name.as_ref()) {
            Some(why) => window.toast(why),
            None => transfers::start(&window, request(name)),
        }
    });
}

impl Tree {
    pub fn new(window: &Window) -> Rc<Self> {
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["tree"]).accessible_role(gtk::AccessibleRole::Tree).build();
        widget.update_property(&[gtk::accessible::Property::Label(t!("Folders"))]);
        let tree = Rc::new(Tree { widget, window: window.downgrade(), roots: RefCell::default(), here: RefCell::default(), turn: Cell::default() });
        for (path, label) in [(glib::home_dir(), t!("Home")), (PathBuf::from("/"), t!("System"))] {
            let node = Node::new(&tree, path, label, 0, true);
            tree.widget.append(&node.all);
            tree.roots.borrow_mut().push(node);
        }
        let hidden = Cell::new(settings::get().show_hidden);
        settings::on_change(glib::clone!(#[weak] tree, #[upgrade_or] false, move |s| {
            if hidden.replace(s.show_hidden) != s.show_hidden {
                tree.roots.borrow().iter().for_each(refresh);
            }
            true
        }));
        tree
    }

    fn find(&self, path: &Path) -> Option<Rc<Node>> {
        fn within(nodes: &[Rc<Node>], path: &Path) -> Option<Rc<Node>> {
            let node = nodes.iter().find(|n| path.starts_with(&n.path))?;
            if node.path == path { Some(node.clone()) } else { within(&node.branches.borrow(), path) }
        }
        within(&self.roots.borrow(), path)
    }

    /// Opens the way to the folder the pane shows, and marks it.
    pub fn follow(self: &Rc<Self>, at: &Location) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        if let Some(old) = self.here.take() {
            old.name.remove_css_class("here");
        }
        let Location::Path(to) = at.clone() else { return };
        // Home comes first, so what is in it is found there and not under System.
        let Some(root) = self.roots.borrow().iter().find(|r| to.starts_with(&r.path)).cloned() else { return };
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = tree)] self, async move {
            let mut node = root;
            while node.path != to {
                node.unfold().await;
                if tree.turn.get() != turn {
                    return;
                }
                // A hidden folder is not in the tree: its parent stands for it.
                let next = node.branches.borrow().iter().find(|b| to.starts_with(&b.path)).cloned();
                let Some(next) = next else { break };
                node = next;
            }
            node.name.add_css_class("here");
            tree.here.replace(Some(node.clone()));
            glib::timeout_add_local_once(Duration::from_millis(240), glib::clone!(#[weak] node, move || into_view(&node.name)));
        }));
    }
}

fn refresh(node: &Rc<Node>) {
    if node.open.get() {
        node.changed();
        node.branches.borrow().iter().for_each(refresh);
    }
}

fn into_view(row: &gtk::Button) {
    let Some(scroll) = row.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() else { return };
    let Some(inside) = scroll.child().and_then(|port| port.first_child()) else { return };
    if let Some(b) = row.compute_bounds(&inside).filter(|_| row.is_mapped()) {
        scroll.vadjustment().clamp_page(b.y() as f64 - 30.0, (b.y() + b.height()) as f64 + 30.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_folders_only() {
        let t = std::env::temp_dir().join(format!("obsidra-tree-{}", std::process::id()));
        for d in ["b10/in", "b2", ".secret"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        std::fs::write(t.join("file"), "").unwrap();
        std::fs::write(t.join("b2/file"), "").unwrap();
        std::os::unix::fs::symlink("b10", t.join("link")).unwrap();
        assert_eq!(read(&t, false).unwrap(), [("b2".into(), false), ("b10".into(), true), ("link".into(), true)]);
        assert_eq!(read(&t, true).unwrap().len(), 4);
        assert!(read(&t.join("gone"), false).is_err());
        std::fs::remove_dir_all(&t).unwrap();
    }
}
