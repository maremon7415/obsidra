//! The scrolling surface all views share. It knows where everything is from `layout` and keeps a cell
//! only for what is on screen. GTK's own list and grid can't show titles between tiles, fold a
//! group, or lay out pictures of different widths, and one surface means one way to click and type.

use obsidra_core::t;
use super::Pane;
use super::cell::Cell as FileCell;
use super::layout::{HEAD, Kind, Layout, Step};
use crate::model::{Edit, EntryList};
use crate::settings::{self, ViewMode};
use crate::ui;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::group::{self, Group};
use obsidra_core::meta::{self, Need};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};

/// How close to the edge a drag starts to scroll.
const EDGE: f64 = 36.0;

pub struct Band {
    /// In the content, not on the screen: it stays put while the view scrolls.
    from: (f64, f64),
    /// The pointer, on the screen.
    pointer: (f64, f64),
    before: gtk::Bitset,
    drawn: bool,
}

/// The title over a group.
#[derive(Clone)]
pub struct Head {
    widget: gtk::Box,
    title: gtk::Label,
    count: gtk::Label,
    group: std::rc::Rc<Cell<usize>>,
}

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::Board)]
    pub struct Board {
        #[property(get, set = Self::set_hadjustment, nullable, override_interface = gtk::Scrollable)]
        pub hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        pub vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub vscroll_policy: Cell<gtk::ScrollablePolicy>,

        pub pane: glib::WeakRef<Pane>,
        pub list: OnceCell<EntryList>,
        pub layout: RefCell<Layout>,
        pub groups: RefCell<Vec<Group>>,
        /// Width by height of every picture, for the photos view; empty until it is laid out.
        pub ratios: RefCell<Vec<f32>>,
        /// Titles of the groups that are folded shut.
        pub folded: RefCell<HashSet<String>>,
        pub cells: RefCell<HashMap<u32, FileCell>>,
        pub spare: RefCell<Vec<FileCell>>,
        pub heads: RefCell<Vec<Head>>,
        /// Where the keyboard is, and where a range started.
        pub cursor: Cell<Option<u32>>,
        pub anchor: Cell<Option<u32>>,
        /// Rows to show as soon as there is a size to scroll in.
        pub wanted: Cell<Option<(u32, bool, bool)>>,
        pub band: RefCell<Option<Band>>,
        /// A press on one of several selected files: letting go selects it alone, dragging takes them all.
        pub on_release: Cell<Option<u32>>,
        /// The press was on something to drag away, so it starts no rubber band.
        pub on_file: Cell<bool>,
        /// Pixels a frame while something is dragged along an edge.
        pub drift: Cell<f64>,
        pub drifting: Cell<bool>,
        /// Where the cells were drawn for; they move their names along.
        pub slid: Cell<i32>,
    }

    impl Default for Board {
        fn default() -> Self {
            Board {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                pane: glib::WeakRef::default(),
                list: OnceCell::new(),
                layout: RefCell::default(),
                groups: RefCell::default(),
                ratios: RefCell::default(),
                folded: RefCell::default(),
                cells: RefCell::default(),
                spare: RefCell::default(),
                heads: RefCell::default(),
                cursor: Cell::default(),
                anchor: Cell::default(),
                wanted: Cell::default(),
                band: RefCell::default(),
                on_release: Cell::default(),
                on_file: Cell::default(),
                drift: Cell::default(),
                drifting: Cell::default(),
                slid: Cell::default(),
            }
        }
    }

    impl Board {
        fn follow(&self, new: &Option<gtk::Adjustment>) {
            if let Some(a) = new {
                a.connect_value_changed(glib::clone!(
                    #[weak(rename_to = board)]
                    self.obj(),
                    move |_| board.queue_allocate()
                ));
            }
        }

        fn set_hadjustment(&self, new: Option<gtk::Adjustment>) {
            self.follow(&new);
            self.hadjustment.replace(new);
        }

        fn set_vadjustment(&self, new: Option<gtk::Adjustment>) {
            self.follow(&new);
            self.vadjustment.replace(new);
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Board {
        const NAME: &'static str = "ObsidraBoard";
        type Type = super::Board;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("files");
            class.set_accessible_role(gtk::AccessibleRole::List);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for Board {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl ScrollableImpl for Board {}

    impl WidgetImpl for Board {
        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            self.obj().arrange(width, height);
        }

        fn focus(&self, direction: gtk::DirectionType) -> bool {
            let board = self.obj();
            // Tab goes past the files as one stop; the arrows have their own handler.
            let inside = board.root().and_then(|r| r.focus()).is_some_and(|f| f.is_ancestor(&*board));
            !inside && matches!(direction, gtk::DirectionType::TabForward | gtk::DirectionType::TabBackward | gtk::DirectionType::Down) && board.grab_focus()
        }

        fn grab_focus(&self) -> bool {
            let board = self.obj();
            let at = self.cursor.get().or_else(|| board.top_item());
            at.is_some_and(|at| board.focus_item(at))
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let board = self.obj();
            for cell in self.cells.borrow().values() {
                board.snapshot_child(cell, snapshot);
            }
            if let Some((x, y, w, h)) = board.band_area() {
                let (dx, dy) = board.offset();
                let accent = self.pane.upgrade().map_or(gdk::RGBA::BLACK, |p| p.accent());
                let area = gsk::RoundedRect::from_rect(graphene::Rect::new(board.in_line((x - dx) as f64, w) as f32, (y - dy) as f32, w as f32, h as f32), 4.0);
                snapshot.push_rounded_clip(&area);
                snapshot.append_color(&accent.with_alpha(0.16), area.bounds());
                snapshot.pop();
                snapshot.append_border(&area, &[1.0; 4], &[accent.with_alpha(0.75); 4]);
            }
            for head in &*self.heads.borrow() {
                board.snapshot_child(&head.widget, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct Board(ObjectSubclass<imp::Board>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

/// Whether this is a part of the title over a group.
pub fn is_title(w: &gtk::Widget) -> bool {
    w.has_css_class("group-head") || w.parent().is_some_and(|p| p.has_css_class("group-head"))
}

impl Board {
    pub fn new(pane: &Pane, list: &EntryList) -> Self {
        let board: Self = glib::Object::builder().property("overflow", gtk::Overflow::Hidden).property("focusable", true).build();
        let imp = board.imp();
        imp.pane.set(Some(pane));
        let _ = imp.list.set(list.clone());
        list.connect_selection_changed(glib::clone!(
            #[weak]
            board,
            move || board.show_selection()
        ));
        board.update_property(&[gtk::accessible::Property::Label(t!("Files"))]);
        board.watch_pointer();
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            board,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| if board.key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        ));
        board.add_controller(keys);
        board
    }

    fn list(&self) -> &EntryList {
        self.imp().list.get().expect("set in new")
    }

    fn scroll(&self) -> gtk::Adjustment {
        self.imp().vadjustment.borrow().clone().unwrap_or_default()
    }

    /// How far the content is scrolled, across from the side where lines begin.
    pub fn offset(&self) -> (i32, i32) {
        let (across, down) = (self.imp().hadjustment.borrow(), self.imp().vadjustment.borrow());
        (across.as_ref().map_or(0, |a| self.across(a).round() as i32), down.as_ref().map_or(0, |a| a.value().round() as i32))
    }

    /// An adjustment always counts from the left.
    fn across(&self, a: &gtk::Adjustment) -> f64 {
        if self.is_mirrored() { a.upper() - a.page_size() - a.value() } else { a.value() }
    }

    fn is_mirrored(&self) -> bool {
        self.direction() == gtk::TextDirection::Rtl
    }

    /// The layout counts from the left; from right to left everything stands on the other side.
    fn in_line(&self, x: f64, wide: i32) -> f64 {
        if self.is_mirrored() { (self.width() - wide) as f64 - x } else { x }
    }

    /// Every cell that shows a file now.
    pub fn cells(&self) -> Vec<FileCell> {
        self.imp().cells.borrow().values().cloned().collect()
    }

    /// Something was selected without the keyboard: Enter and the arrows go on from there.
    pub fn follow(&self, picked: &gtk::Bitset) {
        if !picked.is_empty() && !self.cursor().is_some_and(|c| picked.contains(c)) {
            self.imp().cursor.set(Some(picked.minimum()));
            self.imp().anchor.set(Some(picked.minimum()));
            self.keep_focus();
        }
    }

    /// When the focused file goes, GTK gives the focus to the first one, and a selection from elsewhere leaves it
    /// where it was. The arrows go on from the cursor, so the ring has to be there too.
    fn keep_focus(&self) {
        let cell = |b: &Self| b.cursor().and_then(|at| b.imp().cells.borrow().get(&at).cloned());
        if cell(self).is_none_or(|c| c.is_focus()) {
            return;
        }
        // Not now: this may be in the middle of placing the cells, and GTK moves the focus only after the frame is drawn.
        glib::idle_add_local_once(glib::clone!(#[weak(rename_to = board)] self, move || {
            let astray = board.imp().cells.borrow().iter().any(|(at, cell)| cell.is_focus() && Some(*at) != board.cursor());
            if let Some(cell) = cell(&board).filter(|_| astray) {
                cell.grab_focus();
            }
        }));
    }

    pub fn cursor(&self) -> Option<u32> {
        self.imp().cursor.get()
    }

    // ---- what is shown

    /// The listing changed: `edits` led to it, and it is cut into these groups.
    pub fn replaced(&self, edits: &[Edit], groups: Vec<Group>) {
        let imp = self.imp();
        let moved = |row: u32| edits.iter().try_fold(row, |row, e| e.moves(row));
        let top = self.hold().and_then(|(item, y)| Some((moved(item)?, y)));
        let mut cells = HashMap::new();
        for (row, cell) in imp.cells.take() {
            match moved(row) {
                Some(now) if cells.len() < 2000 => _ = cells.insert(now, cell),
                _ => self.put_away(cell),
            }
        }
        imp.cells.replace(cells);
        // The keyboard stays at its place on the screen when its file goes.
        let last = self.list().n_items().checked_sub(1);
        let near = |at: &Cell<Option<u32>>| at.set(at.get().zip(last).map(|(r, last)| edits.iter().fold(r, |r, e| e.near(r)).min(last)));
        near(&imp.cursor);
        near(&imp.anchor);
        imp.groups.replace(groups);
        imp.ratios.take();
        self.lay_out_around(top);
    }

    pub fn groups(&self) -> usize {
        self.imp().groups.borrow().len()
    }

    /// The sizes of some pictures are known now.
    pub fn learned(&self) {
        self.imp().ratios.take();
        self.lay_out();
    }

    /// Works out all places again, with the same file at the same height.
    pub fn lay_out(&self) {
        let top = self.hold();
        self.lay_out_around(top);
    }

    /// The first file in view and how far down it is; None at the very top, which stays the top.
    fn hold(&self) -> Option<(u32, i32)> {
        let y = self.offset().1;
        let item = self.top_item().filter(|_| y > 0)?;
        Some((item, self.imp().layout.borrow().rect(item)?.1 - y))
    }

    fn lay_out_around(&self, top: Option<(u32, i32)>) {
        self.measure_all(self.width());
        let rect = top.and_then(|(item, y)| Some(self.imp().layout.borrow().rect(item)?.1 - y));
        if let Some(value) = rect {
            self.scroll().set_value(value as f64);
        }
        self.queue_allocate();
    }

    fn measure_all(&self, width: i32) {
        let imp = self.imp();
        let Some(pane) = imp.pane.upgrade() else { return };
        let (w, h) = pane.cell_size();
        let kind = match pane.view() {
            ViewMode::Details | ViewMode::Columns => Kind::Rows { height: h },
            ViewMode::Grid | ViewMode::Compact => Kind::Tiles { width: w, height: h },
            ViewMode::Photos => Kind::Wall { height: h },
        };
        let width = width.max(pane.least_width());
        let groups = imp.groups.borrow();
        let folded = imp.folded.borrow();
        let lengths: Vec<(u32, bool)> = groups.iter().map(|g| (g.len, !folded.contains(&g.title))).collect();
        let entries = self.list().entries();
        // They stay while the window changes its size, when this runs for every frame.
        let mut ratios = imp.ratios.borrow_mut();
        if matches!(kind, Kind::Wall { .. }) && ratios.len() != entries.len() {
            *ratios = entries.iter().map(|e| {
                let size = meta::known(e, Need::MEDIA).and_then(|m| m.pixels);
                size.map_or(1.4, |(w, h)| w as f32 / h.max(1) as f32)
            }).collect();
        }
        let ratio = |i: u32| ratios[i as usize];
        imp.layout.replace(Layout::new(kind, width, (!groups.is_empty()).then_some(&lengths[..]), entries.len() as u32, ratio));
        for (adjustment, whole, page) in [(&imp.vadjustment, imp.layout.borrow().height, self.height()), (&imp.hadjustment, width, self.width())] {
            if let Some(a) = &*adjustment.borrow() {
                let (whole, page) = (whole.max(page) as f64, page as f64);
                let mirrored = self.is_mirrored() && adjustment.as_ptr() == imp.hadjustment.as_ptr();
                let value = if mirrored { whole - page - self.across(a).min(whole - page) } else { a.value().min(whole - page) };
                a.configure(value, 0.0, whole, 48.0, page * 0.9, page);
            }
        }
    }

    fn arrange(&self, width: i32, height: i32) {
        let imp = self.imp();
        let stale = {
            let l = imp.layout.borrow();
            let a = self.scroll();
            let least = imp.pane.upgrade().map_or(0, |p| p.least_width());
            l.width != width.max(least) || a.page_size() != height as f64 || a.upper() != l.height.max(height) as f64
        };
        if stale {
            let top = self.hold();
            self.lay_out_around(top);
        }
        if height > 1
            && let Some((row, focus, middle)) = imp.wanted.take()
        {
            self.bring(row, middle);
            if focus {
                // A cell can't take the focus while everything is being placed.
                glib::idle_add_local_once(glib::clone!(
                    #[weak(rename_to = board)]
                    self,
                    move || _ = board.focus_item(row)
                ));
            }
        }
        self.place(width, height);
    }

    /// Gives every visible file a cell and puts it in its place.
    fn place(&self, width: i32, height: i32) {
        let imp = self.imp();
        let Some(pane) = imp.pane.upgrade() else { return };
        let (dx, dy) = self.offset();
        if imp.slid.replace(dx) != dx {
            imp.cells.borrow().values().chain(&*imp.spare.borrow()).for_each(|c| c.queue_draw());
        }
        let layout = imp.layout.borrow();
        let mut on_screen: HashSet<u32> = layout.between(dy, dy + height).into_iter().flatten().collect();
        // The focused cell must stay alive, or the keyboard would lose its place while scrolling.
        let focused = imp.cursor.get().filter(|at| imp.cells.borrow().get(at).is_some_and(|c| c.has_focus() || c.focus_child().is_some()));
        on_screen.extend(focused.filter(|&at| layout.rect(at).is_some()));
        {
            let mut cells = imp.cells.borrow_mut();
            let gone: Vec<u32> = cells.keys().copied().filter(|at| !on_screen.contains(at)).collect();
            let gone: Vec<FileCell> = gone.iter().filter_map(|at| cells.remove(at)).collect();
            drop(cells);
            gone.into_iter().for_each(|c| self.put_away(c));
        }
        let mut fresh = false;
        for at in on_screen {
            let Some(entry) = self.list().entries().get(at as usize).cloned() else { continue };
            let known = imp.cells.borrow().get(&at).cloned();
            let cell = known.unwrap_or_else(|| {
                fresh = true;
                let cell = imp.spare.borrow_mut().pop().unwrap_or_else(|| {
                    let cell = FileCell::new(&pane);
                    // Below the titles, which are painted and clicked first.
                    cell.insert_after(self, None::<&gtk::Widget>);
                    cell
                });
                cell.set_child_visible(true);
                imp.cells.borrow_mut().insert(at, cell.clone());
                cell
            });
            cell.bind(at, &entry, self.list().is_selected(at));
            if let Some((x, y, w, h)) = layout.rect(at) {
                let _ = cell.measure(gtk::Orientation::Horizontal, -1);
                cell.allocate(w, h, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(self.in_line((x - dx) as f64, w) as f32, (y - dy) as f32))));
            }
        }
        self.place_heads(&layout, width, height, dy);
        drop(layout);
        self.keep_focus();
        if fresh {
            pane.wake_thumbnails();
        }
    }

    fn put_away(&self, cell: FileCell) {
        if let Some(pane) = self.imp().pane.upgrade() {
            pane.stop_renaming_in(&cell);
        }
        cell.unbind();
        cell.set_child_visible(false);
        let mut spare = self.imp().spare.borrow_mut();
        if spare.len() < 200 { spare.push(cell) } else { cell.unparent() }
    }

    fn place_heads(&self, layout: &Layout, width: i32, height: i32, dy: i32) {
        let imp = self.imp();
        let shown = layout.heads(dy, dy + height);
        let mut heads = imp.heads.borrow_mut();
        while heads.len() < shown.len() {
            heads.push(self.make_head());
        }
        let groups = imp.groups.borrow();
        let picked = self.list().selection();
        for (i, head) in heads.iter().enumerate() {
            let place = shown.get(i).filter(|(g, _)| *g < groups.len());
            head.widget.set_child_visible(place.is_some());
            let Some(&(g, y)) = place else { continue };
            let rows = layout.block(g);
            let chosen = picked.size_in_range(rows.start, rows.end.saturating_sub(1).max(rows.start)) as usize;
            head.group.set(g);
            // Labels only lay out again when their text really changed.
            head.title.set_label(&groups[g].title);
            head.count.set_label(&group::count(rows.len(), if rows.is_empty() { 0 } else { chosen }));
            let folded = imp.folded.borrow().contains(&groups[g].title);
            let set = |class, on| if on { head.widget.add_css_class(class) } else { head.widget.remove_css_class(class) };
            set("folded", folded);
            set("stuck", i == 0 && y + layout.head_height() > dy && layout.rect(rows.start).is_some_and(|r| r.1 < dy + HEAD - 1));
            head.widget.update_state(&[gtk::accessible::State::Expanded(Some(!folded))]);
            let _ = head.widget.measure(gtk::Orientation::Horizontal, -1);
            head.widget.allocate(width, HEAD, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(0.0, (y - dy) as f32))));
        }
    }

    fn make_head(&self) -> Head {
        let widget = gtk::Box::builder().accessible_role(gtk::AccessibleRole::Button).css_classes(["group-head"]).build();
        let title = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["group-title"]).build();
        let count = gtk::Label::builder().css_classes(["group-count"]).build();
        widget.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        widget.append(&title);
        widget.append(&count);
        widget.append(&gtk::Box::builder().css_classes(["group-line"]).hexpand(true).valign(gtk::Align::Center).build());
        widget.set_tooltip_text(Some(t!("Click to fold, right-click for more")));
        widget.set_parent(self);
        let group = std::rc::Rc::new(Cell::new(0));
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
        click.connect_released(glib::clone!(
            #[weak(rename_to = board)]
            self,
            #[strong]
            group,
            move |g, _, _, _| if g.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) { board.pick_group(group.get(), true) } else { board.fold(group.get()) }
        ));
        widget.add_controller(click);
        ui::on_context(&widget, glib::clone!(
            #[weak(rename_to = board)]
            self,
            #[weak]
            widget,
            #[strong]
            group,
            move |at| {
                let g = group.get();
                let run = |f: fn(&Board, usize)| -> Box<dyn Fn()> { Box::new(glib::clone!(#[weak] board, move || f(&board, g))) };
                ui::popup(&widget, at, vec![
                    (t!("Select this group"), run(|b, g| b.pick_group(g, false))),
                    (t!("Add this group to the selection"), run(|b, g| b.pick_group(g, true))),
                    (t!("Fold or unfold this group"), run(|b, g| b.fold(g))),
                    (t!("Fold all groups"), run(|b, _| b.fold_all(true))),
                    (t!("Unfold all groups"), run(|b, _| b.fold_all(false))),
                ]);
            }
        ));
        Head { widget, title, count, group }
    }

    fn pick_group(&self, g: usize, more: bool) {
        let rows = self.imp().layout.borrow().block(g);
        let set = gtk::Bitset::new_range(rows.start, rows.len() as u32);
        if more {
            set.union(&self.list().selection());
        }
        self.list().set_selection(&set);
    }

    fn fold(&self, g: usize) {
        let Some(title) = self.imp().groups.borrow().get(g).map(|g| g.title.clone()) else { return };
        {
            let mut folded = self.imp().folded.borrow_mut();
            if !folded.remove(&title) {
                folded.insert(title);
            }
        }
        // The title that was clicked stays under the pointer.
        let y = |l: &Layout| l.heads(0, i32::MAX).get(g).map_or(0, |h| h.1);
        let on_screen = (y(&self.imp().layout.borrow()) - self.offset().1).max(0);
        self.measure_all(self.width());
        let now = y(&self.imp().layout.borrow());
        self.scroll().set_value((now - on_screen).max(0) as f64);
        self.queue_allocate();
        if let Some(pane) = self.imp().pane.upgrade() {
            pane.wake_thumbnails();
        }
    }

    pub fn fold_all(&self, shut: bool) {
        let titles = self.imp().groups.borrow().iter().map(|g| g.title.clone()).filter(|_| shut).collect();
        self.imp().folded.replace(titles);
        self.lay_out();
    }

    pub fn is_folded(&self) -> bool {
        !self.imp().folded.borrow().is_empty()
    }

    pub fn unfold_quietly(&self) {
        self.imp().folded.take();
    }

    fn show_selection(&self) {
        let picked = self.list().selection();
        for (at, cell) in &*self.imp().cells.borrow() {
            cell.set_picked(picked.contains(*at));
        }
        // The titles count what is selected.
        if self.groups() > 0 {
            self.queue_allocate();
        }
        if self.imp().pane.upgrade().is_some_and(|p| p.check_boxes()) {
            self.imp().cells.borrow().values().for_each(|c| c.queue_draw());
        }
    }

    // ---- moving around

    /// The first file that is fully in view.
    pub fn top_item(&self) -> Option<u32> {
        let layout = self.imp().layout.borrow();
        let y = self.offset().1 + layout.head_height();
        let some = layout.between(y, y + self.height().max(1)).into_iter().flatten().take(200).find(|&i| layout.rect(i).is_some_and(|r| r.1 >= y - 2));
        some.or_else(|| layout.between(y, y + self.height().max(1)).first().map(|r| r.start)).or((self.list().n_items() > 0 && layout.height > 0).then_some(0)).filter(|&i| layout.rect(i).is_some())
    }

    pub fn put_on_top(&self, at: u32) {
        if let Some((_, y, ..)) = self.imp().layout.borrow().rect(at) {
            self.scroll().set_value((y - self.imp().layout.borrow().head_height()) as f64);
        }
    }

    /// Brings a file into view now, or as soon as the board has a size.
    pub fn show_item(&self, at: u32, focus: bool, middle: bool) {
        if at >= self.list().n_items() {
            return;
        }
        self.open_group_of(at);
        if self.height() <= 1 || self.imp().layout.borrow().rect(at).is_none() {
            self.imp().wanted.set(Some((at, focus, middle)));
            return self.queue_allocate();
        }
        self.bring(at, middle);
        if focus {
            self.focus_item(at);
        }
    }

    fn open_group_of(&self, at: u32) {
        let shut = self.imp().groups.borrow().iter().find(|g| (g.start..g.start + g.len).contains(&at)).is_some_and(|g| self.imp().folded.borrow_mut().remove(&g.title));
        if shut {
            self.lay_out();
        }
    }

    fn bring(&self, at: u32, middle: bool) {
        let layout = self.imp().layout.borrow();
        let Some((_, y, _, h)) = layout.rect(at) else { return };
        let (a, head) = (self.scroll(), layout.head_height());
        let (top, page) = (a.value() as i32, self.height());
        if y >= top + head && y + h <= top + page {
            return;
        }
        let to = if middle { y + h / 2 - page / 2 } else if y < top + head { y - head } else { y + h - page + 4 };
        drop(layout);
        a.set_value(to as f64);
    }

    fn focus_item(&self, at: u32) -> bool {
        if self.imp().layout.borrow().rect(at).is_none() {
            return false;
        }
        self.imp().cursor.set(Some(at));
        if !self.imp().cells.borrow().contains_key(&at) {
            // Scrolled there a moment ago: the cell comes with the next layout.
            self.bring(at, false);
            let Some(pane) = self.imp().pane.upgrade() else { return false };
            let Some(entry) = self.list().entries().get(at as usize).cloned() else { return false };
            let cell = self.imp().spare.borrow_mut().pop().unwrap_or_else(|| {
                let cell = FileCell::new(&pane);
                cell.insert_after(self, None::<&gtk::Widget>);
                cell
            });
            cell.set_child_visible(true);
            cell.bind(at, &entry, self.list().is_selected(at));
            self.imp().cells.borrow_mut().insert(at, cell);
            self.queue_allocate();
        }
        let cell = self.imp().cells.borrow().get(&at).cloned();
        cell.is_some_and(|c| c.grab_focus())
    }

    pub fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let Some(pane) = self.imp().pane.upgrade() else { return false };
        if pane.is_renaming() {
            return false;
        }
        let (ctrl, shift) = (mods.contains(gdk::ModifierType::CONTROL_MASK), mods.contains(gdk::ModifierType::SHIFT_MASK));
        if mods.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) {
            return false;
        }
        let page = (self.height() - self.imp().layout.borrow().head_height()).max(1);
        use gdk::Key as K;
        let step = match ui::ahead(self, key) {
            K::Left | K::KP_Left if pane.view() == ViewMode::Columns && !ctrl && !shift => return pane.across(false),
            K::Right | K::KP_Right if pane.view() == ViewMode::Columns && !ctrl && !shift => return pane.across(true),
            K::Left | K::KP_Left if !matches!(pane.view(), ViewMode::Details | ViewMode::Columns) => Step::Left,
            K::Right | K::KP_Right if !matches!(pane.view(), ViewMode::Details | ViewMode::Columns) => Step::Right,
            K::Up | K::KP_Up => Step::Up,
            K::Down | K::KP_Down => Step::Down,
            K::Page_Up | K::KP_Page_Up => Step::PageUp(page),
            K::Page_Down | K::KP_Page_Down => Step::PageDown(page),
            K::Home | K::KP_Home => Step::First,
            K::End | K::KP_End => Step::Last,
            K::Return | K::KP_Enter | K::ISO_Enter if !ctrl && !shift => {
                if let Some(at) = self.cursor() {
                    pane.open_row(at);
                }
                return true;
            }
            K::space | K::KP_Space if ctrl => {
                if let Some(at) = self.cursor() {
                    self.toggle(at);
                }
                return true;
            }
            _ => return false,
        };
        let from = self.cursor().filter(|&c| self.imp().layout.borrow().rect(c).is_some());
        let to = match from {
            // In a folder just opened the first arrow key takes the first file, not the second.
            Some(from) if !ctrl && !shift && matches!(step, Step::Left | Step::Right | Step::Up | Step::Down) && self.list().selection().is_empty() => Some(from),
            Some(from) => self.imp().layout.borrow().step(from, step),
            None => self.top_item(),
        };
        let Some(to) = to else { return true };
        self.show_item(to, true, false);
        if shift {
            self.pick_range(to, ctrl);
        } else if !ctrl {
            self.pick(to);
        }
        true
    }

    // ---- selecting

    fn pick(&self, at: u32) {
        self.imp().anchor.set(Some(at));
        self.list().set_selection(&gtk::Bitset::new_range(at, 1));
    }

    pub fn toggle(&self, at: u32) {
        self.imp().anchor.set(Some(at));
        let set = self.list().selection().copy();
        if !set.remove(at) {
            set.add(at);
        }
        self.list().set_selection(&set);
    }

    /// From where the last selection began to here, leaving out what is folded away.
    fn pick_range(&self, at: u32, more: bool) {
        let from = self.imp().anchor.get().unwrap_or(at);
        self.imp().anchor.set(Some(from));
        let set = gtk::Bitset::new_range(from.min(at), from.abs_diff(at) + 1);
        for (g, group) in self.imp().groups.borrow().iter().enumerate() {
            if self.imp().folded.borrow().contains(&group.title) {
                let rows = self.imp().layout.borrow().block(g);
                set.remove_range(rows.start, rows.len() as u32);
            }
        }
        if more {
            set.union(&self.list().selection());
        }
        self.list().set_selection(&set);
    }

    // ---- mouse and touch

    fn cell_at(&self, x: f64, y: f64) -> Option<FileCell> {
        let hit = self.pick_widget(x, y)?;
        hit.clone().downcast::<FileCell>().ok().or_else(|| hit.ancestor(FileCell::static_type()).and_downcast())
    }

    fn pick_widget(&self, x: f64, y: f64) -> Option<gtk::Widget> {
        gtk::prelude::WidgetExt::pick(self, x, y, gtk::PickFlags::DEFAULT)
    }

    /// The main button went down. Also called by the test script.
    pub fn press(&self, times: i32, x: f64, y: f64, mods: gdk::ModifierType, touch: bool) {
        let imp = self.imp();
        let Some(pane) = imp.pane.upgrade() else { return };
        let (ctrl, shift) = (mods.contains(gdk::ModifierType::CONTROL_MASK), mods.contains(gdk::ModifierType::SHIFT_MASK));
        imp.on_release.set(None);
        imp.on_file.set(false);
        let Some(cell) = self.cell_at(x, y) else {
            if self.pick_widget(x, y).is_some_and(|w| w == *self.upcast_ref::<gtk::Widget>()) && !ctrl && !shift {
                pane.stop_renaming();
                self.list().unselect_all();
            }
            return;
        };
        let Some(at) = cell.position() else { return };
        if cell.is_renaming() {
            return;
        }
        let place = self.compute_point(&cell, &graphene::Point::new(x as f32, y as f32)).unwrap_or(graphene::Point::zero());
        cell.grab_focus();
        imp.cursor.set(Some(at));
        if cell.on_check(place.x() as f64, place.y() as f64) {
            return self.toggle(at);
        }
        imp.on_file.set(self.list().is_selected(at) || cell.on_content(place.x() as f64, place.y() as f64));
        match (ctrl, shift) {
            (_, true) => self.pick_range(at, ctrl),
            (true, false) => self.toggle(at),
            _ if times == 2 && !pane.one_click() => pane.open_row(at),
            // A finger may be about to scroll, and one of several files may be about to be dragged.
            _ if touch || self.list().is_selected(at) => imp.on_release.set(Some(at)),
            _ => self.pick(at),
        }
    }

    /// Whether the press under way began on a file that was selected before.
    pub fn pressed_picked(&self) -> bool {
        self.imp().on_release.get().is_some()
    }

    pub fn release(&self) {
        if let Some(at) = self.imp().on_release.take() {
            self.pick(at);
        }
    }

    fn watch_pointer(&self) {
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = board)]
            self,
            move |g, times, x, y| board.press(times, x, y, g.current_event_state(), g.current_sequence().is_some())
        ));
        click.connect_released(glib::clone!(
            #[weak(rename_to = board)]
            self,
            move |_, _, _, _| board.release()
        ));
        click.connect_cancel(glib::clone!(
            #[weak(rename_to = board)]
            self,
            move |_, _| board.imp().on_release.set(None)
        ));

        let hold = gtk::GestureLongPress::builder().touch_only(true).build();
        hold.connect_pressed(glib::clone!(
            #[weak(rename_to = board)]
            self,
            move |g, x, y| {
                let (Some(cell), Some(pane)) = (board.cell_at(x, y), board.imp().pane.upgrade()) else { return };
                let Some(at) = cell.position() else { return };
                g.set_state(gtk::EventSequenceState::Claimed);
                board.imp().on_release.set(None);
                if settings::get().check_boxes {
                    return board.toggle(at);
                }
                if !board.list().is_selected(at) {
                    board.pick(at);
                }
                if let Some(p) = board.compute_point(&pane.imp().stage, &graphene::Point::new(x as f32, y as f32)) {
                    crate::menu::popup(&pane, p.x() as f64, p.y() as f64);
                }
            }
        ));

        let band = gtk::GestureDrag::builder().button(gdk::BUTTON_PRIMARY).build();
        band.connect_drag_begin(glib::clone!(
            #[weak(rename_to = board)]
            self,
            move |g, x, y| {
                // Touch scrolls. A file's name and picture are taken by the drag source before this gets far.
                let on_title = board.pick_widget(x, y).is_some_and(|w| is_title(&w));
                if board.cell_at(x, y).is_some_and(|c| c.is_renaming()) || on_title || g.current_sequence().is_some() {
                    g.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                board.band_begin(x, y, g.current_event_state().intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK));
            }
        ));
        band.connect_drag_update(glib::clone!(
            #[weak(rename_to = board)]
            self,
            move |g, dx, dy| {
                // The drag source may be slower to make up its mind.
                let Some((x, y)) = g.start_point().filter(|_| !board.imp().on_file.get()) else { return };
                if board.band_move(x + dx, y + dy) {
                    g.set_state(gtk::EventSequenceState::Claimed);
                }
            }
        ));
        let end = glib::clone!(
            #[weak(rename_to = board)]
            self,
            move || board.band_end()
        );
        band.connect_drag_end(glib::clone!(#[strong] end, move |_, _, _| end()));
        band.connect_cancel(move |_, _| end());
        self.add_controller(click);
        self.add_controller(band);
        self.add_controller(hold);
    }

    /// Starts a rubber band; `keep` adds to what is selected. Also called by the test script.
    pub fn band_begin(&self, x: f64, y: f64, keep: bool) {
        let x = self.in_line(x, 0);
        let (dx, dy) = self.offset();
        let before = if keep { self.list().selection().copy() } else { gtk::Bitset::new_empty() };
        self.imp().band.replace(Some(Band { from: (x + dx as f64, y + dy as f64), pointer: (x, y), before, drawn: false }));
    }

    /// True once the pointer has gone far enough to mean it.
    pub fn band_move(&self, x: f64, y: f64) -> bool {
        let x = self.in_line(x, 0);
        {
            let mut band = self.imp().band.borrow_mut();
            let Some(band) = band.as_mut() else { return false };
            let (dx, dy) = self.offset();
            band.pointer = (x, y);
            band.drawn |= (x + dx as f64 - band.from.0).abs().max((y + dy as f64 - band.from.1).abs()) > 10.0;
            if !band.drawn {
                return false;
            }
        }
        self.imp().on_release.set(None);
        self.near_edge(y);
        self.band_pick();
        true
    }

    pub fn band_end(&self) {
        self.imp().band.take();
        self.drift(0.0);
        self.queue_draw();
    }

    /// The band in the content.
    fn band_area(&self) -> Option<super::layout::Rect> {
        let band = self.imp().band.borrow();
        let band = band.as_ref().filter(|b| b.drawn)?;
        let (dx, dy) = self.offset();
        let to = (band.pointer.0 + dx as f64, band.pointer.1 + dy as f64);
        let (x, y) = (band.from.0.min(to.0), band.from.1.min(to.1));
        Some((x as i32, y as i32, (band.from.0 - to.0).abs() as i32 + 1, (band.from.1 - to.1).abs() as i32 + 1))
    }

    fn band_pick(&self) {
        let Some(area) = self.band_area() else { return };
        let set = gtk::Bitset::new_empty();
        for rows in self.imp().layout.borrow().inside(area) {
            set.add_range(rows.start, rows.len() as u32);
        }
        if let Some(band) = &*self.imp().band.borrow() {
            set.union(&band.before);
        }
        self.list().set_selection(&set);
        self.queue_draw();
    }

    /// Scrolls while something is dragged along the top or bottom edge.
    pub fn near_edge(&self, y: f64) {
        let bottom = self.height() as f64 - EDGE;
        self.drift(if y < EDGE { (y - EDGE) / 3.0 } else if y > bottom { (y - bottom) / 3.0 } else { 0.0 });
    }

    pub fn drift(&self, speed: f64) {
        let imp = self.imp();
        imp.drift.set(speed.clamp(-40.0, 40.0));
        if speed == 0.0 || imp.drifting.replace(true) {
            return;
        }
        self.add_tick_callback(|board, _| {
            let speed = board.imp().drift.get();
            if speed == 0.0 {
                board.imp().drifting.set(false);
                return glib::ControlFlow::Break;
            }
            let a = board.scroll();
            a.set_value(a.value() + speed);
            board.band_pick();
            glib::ControlFlow::Continue
        });
    }
}
