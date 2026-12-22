//! The three views over the one list, and what mouse and keyboard do in them.

use super::cell::Cell as FileCell;
use super::{Pane, Way, header};
use crate::settings::{self, ViewMode};
use crate::{clipboard, menu, thumbs};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene};
use std::time::{Duration, Instant};

/// Rows the grid keeps ready, fixed inside GTK. A taller window needs more columns' worth of them.
const GTK_GRID_ROWS: i32 = 30;

impl Pane {
    pub(super) fn build(&self) {
        let imp = self.imp();
        let header = header::Header::new(self);
        imp.scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        imp.scroller.add_css_class("files-scroller");
        imp.stage.set_transition_type(gtk::StackTransitionType::Crossfade);
        imp.stage.set_transition_duration(110);
        imp.stage.set_vexpand(true);
        imp.stage.set_hexpand(true);
        imp.stage.set_overflow(gtk::Overflow::Hidden);
        imp.stage.add_named(&imp.scroller, Some("list"));
        imp.stage.add_named(&imp.state, Some("state"));
        imp.stage.add_named(&super::state::skeleton(), Some("waiting"));
        self.build_filter();

        let slab = gtk::Box::new(gtk::Orientation::Vertical, 0);
        slab.add_css_class("listing");
        slab.set_overflow(gtk::Overflow::Hidden);
        self.build_admin_bar();
        slab.append(&imp.admin_bar);
        slab.append(&header);
        slab.append(&imp.stage);
        slab.append(&imp.filter_bar);
        self.set_child(Some(&slab));
        imp.header.replace(Some(header));
        self.make_view();

        imp.list.connect_selection_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_, _, _| pane.emit_by_name::<()>("selection-changed", &[])
        ));
        imp.scroller.vadjustment().connect_value_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| pane.wake_thumbnails()
        ));
        for adjustment in [imp.scroller.hadjustment(), imp.scroller.vadjustment()] {
            adjustment.connect_page_size_notify(glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move |_| _ = glib::idle_add_local_once(move || pane.fit_grid())
            ));
        }
        imp.board.replace(Some(clipboard::on_change(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move || {
                pane.imp().cut.replace(clipboard::cut_files());
                pane.cells(|c| c.queue_draw());
                // "Paste" may have become possible.
                pane.emit_by_name::<()>("selection-changed", &[]);
            }
        ))));
        let weak = self.downgrade();
        settings::on_change(move |now| weak.upgrade().map(|p| p.preferences_changed(now)).is_some());
        let weak = self.downgrade();
        thumbs::on_ready(move |want, picture| weak.upgrade().map(|p| p.cells(|c| c.arrived(want, picture))).is_some());
        let dark = adw::StyleManager::default().connect_dark_notify(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            // After the new colours are in.
            move |_| _ = glib::idle_add_local_once(move || {
                pane.cells(|c| c.restyle());
                pane.show_state();
            })
        ));
        let dark = std::cell::Cell::new(Some(dark));
        self.connect_destroy(move |_| {
            if let Some(id) = dark.take() {
                adw::StyleManager::default().disconnect(id);
            }
        });
        self.watch_pointer();
        self.watch_keys();
        self.accept_drops();
        self.start_drags();
        self.install_choices();
    }

    fn make_view(&self) {
        let imp = self.imp();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_, item| {
                let cell = FileCell::new(&pane);
                item.downcast_ref::<gtk::ListItem>().unwrap().set_child(Some(&cell));
                pane.imp().cells.borrow_mut().push(cell.downgrade());
            }
        ));
        factory.connect_bind(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                item.child().and_downcast::<FileCell>().unwrap().bind(item);
                pane.wake_thumbnails();
            }
        ));
        factory.connect_unbind(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_, item| {
                let cell = item.downcast_ref::<gtk::ListItem>().unwrap().child().and_downcast::<FileCell>().unwrap();
                pane.stop_renaming_in(&cell);
                cell.unbind();
            }
        ));
        imp.line.set(self.create_pango_layout(Some("Ag")).pixel_size().1);
        imp.cells.borrow_mut().clear();
        let open = glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |at: u32| pane.open_row(at)
        );
        let label = gtk::accessible::Property::Label("Files");
        if self.view() == ViewMode::Details {
            let view = gtk::ListView::builder().model(&imp.list).factory(&factory).enable_rubberband(true).css_classes(["files"]).build();
            view.connect_activate(move |_, at| open(at));
            view.update_property(&[label]);
            imp.scroller.set_child(Some(&view));
        } else {
            let view = gtk::GridView::builder().model(&imp.list).factory(&factory).enable_rubberband(true).css_classes(["files"]).build();
            view.add_css_class(if self.view() == ViewMode::Grid { "tiles" } else { "compact" });
            view.connect_activate(move |_, at| open(at));
            view.update_property(&[label]);
            imp.scroller.set_child(Some(&view));
            self.fit_grid();
        }
        if let Some(header) = &*imp.header.borrow() {
            header.set_visible(self.view() == ViewMode::Details);
        }
    }

    pub(super) fn use_view(&self, view: ViewMode) {
        if self.imp().view.replace(view) == view || self.imp().scroller.child().is_none() {
            return;
        }
        self.resized();
    }

    /// Builds the view anew with the same row on top.
    pub(super) fn resized(&self) {
        if self.imp().scroller.child().is_none() {
            return;
        }
        self.stop_renaming();
        let top = self.top_row();
        let focused = self.has_list_focus();
        self.make_view();
        if focused {
            self.focus_list();
        }
        // The new rows have a height only after the first layout.
        let frames = std::cell::Cell::new(0);
        self.add_tick_callback(move |pane, _| {
            frames.set(frames.get() + 1);
            if frames.get() < 2 {
                return glib::ControlFlow::Continue;
            }
            pane.put_on_top(top);
            glib::ControlFlow::Break
        });
        self.emit_by_name::<()>("selection-changed", &[]);
    }

    fn row_height(&self) -> f64 {
        let mut height = 0;
        self.cells(|c| height = height.max(c.parent().filter(|p| p.is_mapped()).map_or(0, |p| p.height())));
        height as f64
    }

    fn put_on_top(&self, row: u32) {
        let line = row / self.grid_columns().max(1) as u32;
        self.imp().scroller.vadjustment().set_value(line as f64 * self.row_height());
        self.wake_thumbnails();
    }

    #[cfg(debug_assertions)]
    pub fn scroll_by(&self, pixels: f64) {
        let v = self.imp().scroller.vadjustment();
        v.set_value(v.value() + pixels);
    }

    /// The first row that is fully in view.
    fn top_row(&self) -> u32 {
        let scroller = &self.imp().scroller;
        let mut best = u32::MAX;
        self.cells(|c| {
            if let (Some(at), Some(area)) = (c.position().filter(|_| c.is_mapped()), c.compute_bounds(scroller))
                && area.y() >= -2.0
            {
                best = best.min(at);
            }
        });
        if best == u32::MAX { 0 } else { best }
    }

    /// Width and height of one cell in the current view.
    pub(super) fn cell_size(&self) -> (i32, i32) {
        let line = self.imp().line.get();
        match self.view() {
            ViewMode::Details => (120, (line + 16).max(36)),
            ViewMode::Compact => (236, (line + 11).max(30)),
            ViewMode::Grid => ((self.icon_size() + 36).max(116), self.icon_size() + 2 * line + 28),
        }
    }

    fn grid_columns(&self) -> i32 {
        if self.view() == ViewMode::Details { 1 } else { ((self.imp().scroller.width() - 20) / self.cell_size().0).max(1) }
    }

    /// Without a limit the grid would prepare thousands of cells for columns that never fit.
    pub(super) fn fit_grid(&self) {
        let scroller = &self.imp().scroller;
        let Some(grid) = scroller.child().and_downcast::<gtk::GridView>() else { return };
        let columns = if scroller.width() == 0 { 8 } else { self.grid_columns() };
        let tall = scroller.height() / (self.cell_size().1 * GTK_GRID_ROWS * 2 / 3).max(1);
        grid.set_max_columns(((columns + 1) * (1 + tall)) as u32);
    }

    pub(super) fn cells(&self, mut each: impl FnMut(&FileCell)) {
        let all: Vec<FileCell> = {
            let mut cells = self.imp().cells.borrow_mut();
            cells.retain(|c| c.upgrade().is_some());
            cells.iter().filter_map(|c| c.upgrade()).collect()
        };
        all.iter().filter(|c| c.entry().is_some()).for_each(&mut each);
    }

    pub(super) fn columns_changed(&self) {
        if let Some(h) = &*self.imp().header.borrow() {
            h.queue_allocate();
        }
        self.cells(|c| c.queue_draw());
    }

    pub(super) fn owner(&self) -> usize {
        self.as_ptr() as usize
    }

    /// Asks for the missing pictures of what is on screen, nearest to the middle first.
    pub(super) fn wake_thumbnails(&self) {
        if !self.is_mapped() || self.imp().thumbs_due.replace(true) {
            return;
        }
        glib::timeout_add_local_once(
            Duration::from_millis(40),
            glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move || {
                    pane.imp().thumbs_due.set(false);
                    let scroller = &pane.imp().scroller;
                    let high = scroller.height() as f32;
                    let mut wants = vec![];
                    let mut near = vec![];
                    pane.cells(|c| {
                        if let Some(area) = c.compute_bounds(scroller).filter(|_| c.is_mapped()) {
                            let away = (area.y() + area.height() / 2.0 - high / 2.0).abs();
                            if away < high * 1.2 {
                                near.extend(c.entry().map(|e| e.path()));
                                if pane.shows_thumbnails()
                                    && let Some(want) = c.missing()
                                {
                                    wants.push((away, want));
                                }
                            }
                        }
                    });
                    pane.read_tags(near);
                    wants.sort_by(|a, b| b.0.total_cmp(&a.0));
                    if pane.is_mapped() {
                        thumbs::request(pane.owner(), wants.into_iter().map(|w| w.1).collect());
                    }
                }
            ),
        );
    }

    pub(super) fn scroll_to(&self, at: u32, flags: gtk::ListScrollFlags) {
        if at >= self.imp().list.n_items() {
            return;
        }
        let Some(child) = self.imp().scroller.child() else { return };
        if let Some(list) = child.downcast_ref::<gtk::ListView>() {
            list.scroll_to(at, flags, None);
        } else if let Some(grid) = child.downcast_ref::<gtk::GridView>() {
            grid.scroll_to(at, flags, None);
        }
    }

    /// Fresh rows: from the top, or where we were.
    pub(super) fn start_at(&self, row: Option<u32>) {
        self.imp().scroller.vadjustment().set_value(0.0);
        self.scroll_to(0, gtk::ListScrollFlags::NONE);
        if let Some(row) = row {
            self.scroll_to(row, gtk::ListScrollFlags::NONE);
        }
    }

    /// Puts the keyboard into the listing.
    pub fn focus_list(&self) {
        let imp = self.imp();
        if imp.list.n_items() == 0 {
            imp.stage.grab_focus();
            return;
        }
        let set = imp.list.selection();
        self.scroll_to(if set.is_empty() { self.top_row() } else { set.minimum() }, gtk::ListScrollFlags::FOCUS);
        if !self.has_list_focus()
            && let Some(view) = imp.scroller.child()
        {
            view.grab_focus();
        }
    }

    pub(super) fn has_list_focus(&self) -> bool {
        self.root().and_then(|r| r.focus()).is_some_and(|f| f.is_ancestor(&self.imp().stage) || f == *self.imp().stage.upcast_ref::<gtk::Widget>())
    }

    /// The row the keyboard is on.
    pub(super) fn cursor(&self) -> Option<u32> {
        let focus = self.root()?.focus()?;
        focus.first_child().and_downcast::<FileCell>()?.position().filter(|_| focus.is_ancestor(&self.imp().stage))
    }

    /// Slides the new content in from the side it is on. Input and loading never wait for it.
    pub(super) fn play(&self, way: Way) {
        let imp = self.imp();
        // Two names for one motion: GTK restarts an animation only when its name changes.
        let turn = !imp.turn.get();
        imp.turn.set(turn);
        let class = match (way, turn) {
            (Way::In, true) => "in-a",
            (Way::In, false) => "in-b",
            (Way::Out, true) => "out-a",
            (Way::Out, false) => "out-b",
        };
        imp.scroller.set_css_classes(&["files-scroller", class]);
    }

    /// The cell at a point of the stage, and the point inside it.
    pub(super) fn cell_at(&self, x: f64, y: f64) -> Option<(FileCell, f64, f64)> {
        let stage = &self.imp().stage;
        let hit = stage.pick(x, y, gtk::PickFlags::DEFAULT)?;
        let cell = hit.clone().downcast::<FileCell>().ok().or_else(|| hit.ancestor(FileCell::static_type()).and_downcast()).or_else(|| hit.first_child().and_downcast::<FileCell>())?;
        cell.position()?;
        let at = stage.compute_point(&cell, &graphene::Point::new(x as f32, y as f32))?;
        Some((cell, at.x() as f64, at.y() as f64))
    }

    /// A point of the stage in the pane's own measure.
    pub fn stage_point(&self, x: f64, y: f64) -> (f64, f64) {
        self.imp().stage.compute_point(self, &graphene::Point::new(x as f32, y as f32)).map_or((x, y), |p| (p.x() as f64, p.y() as f64))
    }

    fn watch_pointer(&self) {
        let imp = self.imp();
        let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |g, _, x, y| {
                let at = pane.cell_at(x, y).and_then(|(c, ..)| c.position());
                let row = |at: Option<u32>| at.and_then(|i| pane.imp().list.entries().get(i as usize).cloned());
                match g.current_button() {
                    gdk::BUTTON_SECONDARY => {
                        g.set_state(gtk::EventSequenceState::Claimed);
                        match at {
                            Some(at) if !pane.imp().list.is_selected(at) => {
                                pane.select_rows(&[at]);
                                pane.scroll_to(at, gtk::ListScrollFlags::FOCUS);
                            }
                            None => _ = pane.imp().list.unselect_all(),
                            _ => {}
                        }
                        menu::popup(&pane, x, y);
                    }
                    gdk::BUTTON_MIDDLE => {
                        if let Some(entry) = row(at).filter(|e| e.is_dir()) {
                            g.set_state(gtk::EventSequenceState::Claimed);
                            pane.open_tabs(&[entry]);
                        }
                    }
                    8 => pane.back(),
                    9 => pane.forward(),
                    _ => {}
                }
            }
        ));
        click.connect_released(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |g, _, x, y| {
                let held = g.current_event_state().intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK);
                if g.current_button() != gdk::BUTTON_PRIMARY || held || !settings::get().single_click || pane.imp().renaming.borrow().is_some() {
                    return;
                }
                if let Some((cell, cx, cy)) = pane.cell_at(x, y)
                    && cell.on_content(cx, cy)
                    && let Some(at) = cell.position()
                {
                    // Once the row has handled the click itself.
                    glib::idle_add_local_once(move || pane.open_row(at));
                }
            }
        ));
        imp.stage.add_controller(click);

        let empty = gtk::GestureClick::new();
        empty.connect_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |g, _, x, y| {
                let held = g.current_event_state().intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK);
                if !held && pane.cell_at(x, y).is_none() {
                    pane.imp().list.unselect_all();
                    pane.stop_renaming();
                }
            }
        ));
        imp.stage.add_controller(empty);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let turned = std::cell::Cell::new(0.0);
        wheel.connect_scroll(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |wheel, _, dy| {
                if !wheel.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) || pane.view() != ViewMode::Grid {
                    return glib::Propagation::Proceed;
                }
                // Touchpads send many small steps.
                let sum = turned.get() + dy;
                turned.set(if sum.abs() >= 1.0 { 0.0 } else { sum });
                if sum.abs() >= 1.0 {
                    pane.zoom(if sum < 0.0 { 1 } else { -1 });
                }
                glib::Propagation::Stop
            }
        ));
        imp.stage.add_controller(wheel);
    }

    fn watch_keys(&self) {
        self.imp().stage.set_focusable(true);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| if pane.key(key, state) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        ));
        self.imp().stage.add_controller(keys);
    }

    fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let imp = self.imp();
        if imp.renaming.borrow().is_some() {
            return false;
        }
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if key == gdk::Key::Menu || (key == gdk::Key::F10 && shift) {
            let (mut x, mut y) = (40.0, 40.0);
            self.cells(|c| {
                if c.position() == self.cursor()
                    && let Some(b) = c.compute_bounds(&imp.stage)
                {
                    (x, y) = (b.x() as f64 + 60.0, (b.y() + b.height()) as f64 - 6.0);
                }
            });
            menu::popup(self, x, y);
            return true;
        }
        if state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) {
            return false;
        }
        if key == gdk::Key::Escape {
            if imp.filter_bar.reveals_child() {
                self.close_filter();
            } else if !imp.cut.borrow().is_empty() {
                clipboard::forget_cut();
            } else {
                imp.list.unselect_all();
            }
            return true;
        }
        match key.to_unicode().filter(|c| !c.is_control()) {
            Some(c) => self.type_ahead(c),
            None => false,
        }
    }

    /// Jumps to the next name starting with what was typed within the last second.
    fn type_ahead(&self, c: char) -> bool {
        let imp = self.imp();
        let mut typed = imp.typed.borrow_mut();
        if typed.1.is_none_or(|t| t.elapsed() > Duration::from_millis(1000)) {
            typed.0.clear();
        }
        if typed.0.is_empty() {
            match c {
                '/' => {
                    drop(typed);
                    self.open_filter();
                    return true;
                }
                ' ' => return false,
                _ => {}
            }
        }
        typed.0.extend(c.to_lowercase());
        typed.1 = Some(Instant::now());
        let first = typed.0.chars().next().expect("just added");
        // "aaa" walks through everything that starts with an a.
        let same = typed.0.chars().all(|c| c == first);
        let wanted = if same { first.to_string() } else { typed.0.clone() };
        let entries = imp.list.entries();
        let from = self.cursor().map_or(0, |p| p as usize + same as usize);
        let found = (0..entries.len()).map(|i| (from + i) % entries.len()).find(|&i| entries[i].display_name().to_lowercase().starts_with(&wanted));
        drop(entries);
        if let Some(at) = found {
            self.select_rows(&[at as u32]);
            self.scroll_to(at as u32, gtk::ListScrollFlags::FOCUS);
        }
        true
    }

    fn build_admin_bar(&self) {
        let bar = &self.imp().admin_bar;
        let line = gtk::Box::builder().spacing(10).css_classes(["admin-bar"]).build();
        line.append(&gtk::Image::from_icon_name("security-high-symbolic"));
        line.append(&gtk::Label::builder().label("You are working as administrator. Changes here can break the system and skip the trash.").wrap(true).xalign(0.0).hexpand(true).build());
        let stop = gtk::Button::builder().label("Stop").tooltip_text("Go on as yourself").css_classes(["pill-small"]).valign(gtk::Align::Center).build();
        stop.connect_clicked(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| {
                pane.set_admin(false);
                pane.reload();
            }
        ));
        line.append(&stop);
        bar.set_child(Some(&line));
        bar.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        bar.set_transition_duration(160);
    }

    fn build_filter(&self) {
        let imp = self.imp();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.add_css_class("filter-bar");
        imp.filter_text.set_placeholder_text(Some("Filter this folder"));
        imp.filter_text.set_hexpand(true);
        imp.filter_text.update_property(&[gtk::accessible::Property::Label("Filter this folder")]);
        imp.filter_count.add_css_class("soft");
        let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close the filter").css_classes(["flat", "circular"]).build();
        close.update_property(&[gtk::accessible::Property::Label("Close the filter")]);
        line.append(&gtk::Image::from_icon_name("edit-find-symbolic"));
        line.append(&imp.filter_text);
        line.append(&imp.filter_count);
        line.append(&close);
        imp.filter_bar.set_child(Some(&line));
        imp.filter_bar.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        imp.filter_bar.set_transition_duration(140);
        close.connect_clicked(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| pane.close_filter()
        ));
        imp.filter_text.connect_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |t| {
                if *pane.imp().filter.borrow() != t.text() {
                    pane.imp().filter.replace(t.text().into());
                    pane.publish();
                }
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                match key {
                    gdk::Key::Escape => pane.close_filter(),
                    gdk::Key::Down | gdk::Key::Return | gdk::Key::KP_Enter => {
                        if pane.selected_count() == 0 && pane.entry_count() > 0 {
                            pane.select_rows(&[0]);
                        }
                        pane.focus_list();
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        imp.filter_text.add_controller(keys);
    }

    pub(super) fn open_filter(&self) {
        self.imp().filter_bar.set_reveal_child(true);
        self.imp().filter_text.grab_focus();
        self.count_filtered();
    }

    fn close_filter(&self) {
        self.imp().filter_bar.set_reveal_child(false);
        self.set_filter("");
        self.focus_list();
    }

    /// Without touching the rows: they are about to be replaced anyway.
    pub(super) fn close_filter_quietly(&self) {
        self.imp().filter.take();
        self.imp().filter_text.set_text("");
        self.imp().filter_bar.set_reveal_child(false);
    }

    /// Narrows the listing to names containing `text`; empty shows everything again.
    pub fn set_filter(&self, text: &str) {
        if !text.is_empty() {
            self.imp().filter_bar.set_reveal_child(true);
        }
        self.imp().filter_text.set_text(text);
    }

    pub(super) fn count_filtered(&self) {
        let imp = self.imp();
        if imp.filter_bar.reveals_child() {
            let text = if imp.filter.borrow().is_empty() { String::new() } else { format!("{} of {}", self.entry_count(), imp.all.borrow().len()) };
            imp.filter_count.set_label(&text);
        }
    }
}
