//! The pane around the listing, and what mouse and keyboard do in it beyond selecting.

use obsidra_core::{lang, t};
use super::cell::Cell as FileCell;
use super::board::{Board, is_title};
use super::{Pane, Way, facts, header};
use crate::settings::{self, ViewMode};
use crate::{clipboard, menu, thumbs};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene};
use std::time::{Duration, Instant};

impl Pane {
    pub(super) fn build(&self) {
        let imp = self.imp();
        let board = Board::new(self, &imp.list);
        imp.scroller.set_child(Some(&board));
        let _ = imp.board.set(board);
        let _ = imp.work_bar.set(facts::WorkBar::new());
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
        if imp.host.upgrade().is_none() {
            self.build_admin_bar();
            slab.append(&imp.admin_bar);
            let header = header::Header::new(self);
            slab.append(&header);
            imp.header.replace(Some(header));
            slab.append(&self.watch_swipes());
        } else {
            slab.append(&imp.stage);
        }
        slab.append(&self.work_bar().widget);
        slab.append(&imp.filter_bar);
        self.set_child(Some(&slab));
        self.dress();

        imp.list.connect_selection_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move || pane.emit_by_name::<()>("selection-changed", &[])
        ));
        imp.scroller.vadjustment().connect_value_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| pane.wake_thumbnails()
        ));
        imp.scroller.hadjustment().connect_value_changed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| if let Some(h) = &*pane.imp().header.borrow() {
                h.queue_allocate()
            }
        ));
        imp.paste.replace(Some(clipboard::on_change(glib::clone!(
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
        settings::on_change(move |_| weak.upgrade().map(|p| p.preferences_changed()).is_some());
        let weak = self.downgrade();
        thumbs::on_ready(move |want, picture| weak.upgrade().map(|p| if p.is_mapped() { p.cells(|c| c.arrived(want, picture)) }).is_some());
        let dark = adw::StyleManager::default().connect_dark_notify(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            // After the new colours are in.
            move |_| _ = glib::idle_add_local_once(move || {
                // Pages of text have a picture for each look.
                pane.cells(|c| if let Some(entry) = c.entry() { c.show(&entry) });
                pane.wake_thumbnails();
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

    pub fn board(&self) -> &Board {
        self.imp().board.get().expect("built with the pane")
    }

    pub(super) fn work_bar(&self) -> &std::rc::Rc<facts::WorkBar> {
        self.imp().work_bar.get().expect("built with the pane")
    }

    /// Sizes and style classes of the view in use.
    pub(super) fn dress(&self) {
        let imp = self.imp();
        let Some(board) = imp.board.get() else { return };
        let line = self.create_pango_layout(Some("Ag"));
        imp.line.set(line.pixel_size().1);
        imp.base.set(line.baseline() / gtk::pango::SCALE);
        let class = match self.view() {
            ViewMode::Details => "rows",
            ViewMode::Grid => "tiles",
            ViewMode::Compact => "compact",
            ViewMode::Columns => "narrow",
            ViewMode::Photos => "wall",
        };
        board.set_css_classes(&[class]);
        if let Some(header) = &*imp.header.borrow() {
            header.set_visible(self.view() == ViewMode::Details);
        }
        // Another size of picture, and another way to write the name.
        self.cells(|c| if let Some(entry) = c.entry() {
            c.show(&entry)
        });
        board.lay_out();
        self.wake_thumbnails();
    }

    pub(super) fn use_view(&self, view: ViewMode) {
        if self.imp().view.replace(view) != view {
            self.resized();
        }
    }

    /// The same file stays on top.
    pub(super) fn resized(&self) {
        if self.imp().board.get().is_none() {
            return;
        }
        self.stop_renaming();
        let top = self.board().top_item().filter(|_| self.board().offset().1 > 0);
        self.dress();
        if let Some(top) = top {
            self.board().put_on_top(top);
        }
        self.emit_by_name::<()>("selection-changed", &[]);
    }

    #[cfg(debug_assertions)]
    pub fn scroll_by(&self, pixels: f64) {
        let v = self.imp().scroller.vadjustment();
        v.set_value(v.value() + pixels);
    }

    /// Width and height of one cell in the current view, with its edges.
    pub(super) fn cell_size(&self) -> (i32, i32) {
        let line = self.imp().line.get();
        match self.view() {
            ViewMode::Details => (120, (line + 16).max(36) + 2),
            ViewMode::Columns => (120, (line + 12).max(32) + 2),
            ViewMode::Compact => (240 + self.check_room(), (line + 11).max(30) + 4),
            ViewMode::Grid => ((self.icon_size() + 36).max(116) + 4, self.icon_size() + 2 * line + 32),
            ViewMode::Photos => (120, self.icon_size() * 2),
        }
    }

    pub(super) fn cells(&self, each: impl FnMut(&FileCell)) {
        if let Some(board) = self.imp().board.get() {
            board.cells().iter().for_each(each);
        }
    }

    pub(super) fn columns_changed(&self) {
        if let Some(h) = &*self.imp().header.borrow() {
            h.fill();
        }
        if let Some(board) = self.imp().board.get() {
            board.queue_allocate();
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
                                near.extend(c.entry());
                                if pane.shows_thumbnails()
                                    && let Some(want) = c.missing()
                                {
                                    // It may have come while this pane was out of sight.
                                    match thumbs::cached(&want) {
                                        Some(picture) => c.arrived(&want, &picture),
                                        None => wants.push((away, want)),
                                    }
                                }
                            }
                        }
                    });
                    pane.read_tags(near.iter().map(|e| e.path()).collect());
                    if pane.on_disk() {
                        crate::icons::look_inside(&near, glib::clone!(#[weak] pane, move || {
                            pane.cells(|c| c.queue_draw());
                            pane.wake_thumbnails();
                        }));
                    }
                    pane.learn_shown(near);
                    wants.sort_by(|a, b| b.0.total_cmp(&a.0));
                    if pane.is_mapped() {
                        thumbs::request(pane.owner(), wants.into_iter().map(|w| w.1).collect(), pane.imp().far.get());
                    }
                }
            ),
        );
    }

    pub(super) fn scroll_to(&self, at: u32, focus: bool) {
        self.board().show_item(at, focus, false);
    }

    /// Fresh rows: from the top, or where we were.
    pub(super) fn start_at(&self, row: Option<u32>) {
        self.imp().scroller.vadjustment().set_value(0.0);
        if let Some(row) = row {
            self.board().show_item(row, false, true);
        }
    }

    /// Puts the keyboard into the listing.
    pub fn focus_list(&self) {
        let imp = self.imp();
        let acting = self.acting();
        if acting != *self {
            return acting.focus_list();
        }
        if imp.list.n_items() == 0 {
            imp.stage.grab_focus();
            return;
        }
        let set = imp.list.selection();
        // One of several selected files may be where the keyboard was.
        let at = self.board().cursor().filter(|&c| set.contains(c)).or_else(|| (!set.is_empty()).then(|| set.minimum())).or_else(|| self.board().top_item());
        self.scroll_to(at.unwrap_or(0), true);
    }

    /// Selects the row the keyboard is on when nothing is selected.
    pub fn pick_cursor(&self) {
        let pane = self.acting();
        if let Some(at) = pane.board().cursor().filter(|_| pane.imp().list.selection().is_empty()) {
            pane.select_rows(&[at]);
        }
    }

    pub(super) fn has_list_focus(&self) -> bool {
        self.root().and_then(|r| r.focus()).is_some_and(|f| f.is_ancestor(&self.imp().stage) || f == *self.imp().stage.upcast_ref::<gtk::Widget>())
    }

    /// The row the keyboard is on.
    pub(super) fn cursor(&self) -> Option<u32> {
        let focus = self.root()?.focus()?;
        self.board().cursor().filter(|_| focus.is_ancestor(self.board()))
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
        let cell = hit.clone().downcast::<FileCell>().ok().or_else(|| hit.ancestor(FileCell::static_type()).and_downcast())?;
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
                let strip = pane.root_pane().imp().strip.borrow().clone();
                if let Some(strip) = strip {
                    if pane.imp().host.upgrade().is_none() {
                        return; // The column under the pointer has this handler too.
                    }
                    strip.take(&pane);
                }
                let at = pane.cell_at(x, y).and_then(|(c, ..)| c.position());
                let row = |at: Option<u32>| at.and_then(|i| pane.imp().list.entries().get(i as usize).cloned());
                match g.current_button() {
                    // Titles have a menu of their own.
                    gdk::BUTTON_SECONDARY if pane.imp().stage.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|w| is_title(&w)) => {}
                    gdk::BUTTON_SECONDARY => {
                        g.set_state(gtk::EventSequenceState::Claimed);
                        match at {
                            Some(at) if !pane.imp().list.is_selected(at) => {
                                pane.select_rows(&[at]);
                                pane.scroll_to(at, true);
                            }
                            None => pane.imp().list.unselect_all(),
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
                if g.current_button() != gdk::BUTTON_PRIMARY || held || !pane.one_click() || pane.imp().renaming.borrow().is_some() {
                    return;
                }
                if let Some((cell, cx, cy)) = pane.cell_at(x, y)
                    && cell.on_content(cx, cy)
                    && !cell.on_check(cx, cy)
                    && let Some(at) = cell.position()
                {
                    // Once the row has handled the click itself.
                    glib::idle_add_local_once(move || pane.open_row(at));
                }
            }
        ));
        imp.stage.add_controller(click);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let turned = std::cell::Cell::new(0.0);
        wheel.connect_scroll(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |wheel, _, dy| {
                if !wheel.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) || !pane.can_zoom() {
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

        let pinch = gtk::GestureZoom::new();
        pinch.set_propagation_phase(gtk::PropagationPhase::Capture);
        let start = std::rc::Rc::new(std::cell::Cell::new(0));
        pinch.connect_begin(glib::clone!(#[weak(rename_to = pane)] self, #[strong] start, move |pinch, _| {
            start.set(pane.icon_size());
            pinch.set_state(if pane.can_zoom() { gtk::EventSequenceState::Claimed } else { gtk::EventSequenceState::Denied });
        }));
        pinch.connect_scale_changed(glib::clone!(#[weak(rename_to = pane)] self, move |_, by| {
            let (least, most) = (super::ICON_SIZES[0], super::ICON_SIZES[super::ICON_SIZES.len() - 1]);
            pane.pinched(((f64::from(start.get()) * by).round() as i32).clamp(least, most));
        }));
        pinch.connect_end(glib::clone!(#[weak(rename_to = pane)] self, move |_, _| {
            let size = pane.icon_size();
            settings::update(|s| s.icon_size = size);
        }));
        imp.stage.add_controller(pinch);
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
            } else if self.is_choosing() {
                return false; // It closes the window.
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
        if let ('/' | '~', true, Some(window)) = (c, self.is_choosing(), self.window()) {
            window.pathbar().edit_from(c);
            return true;
        }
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
            self.scroll_to(at as u32, true);
        }
        true
    }

    fn build_admin_bar(&self) {
        let bar = &self.imp().admin_bar;
        let line = gtk::Box::builder().spacing(10).css_classes(["admin-bar"]).build();
        line.append(&gtk::Image::from_icon_name("obsidra-admin-symbolic"));
        line.append(&gtk::Label::builder().label(t!("You are working as administrator. Changes here can break the system and skip the trash.")).wrap(true).xalign(0.0).hexpand(true).build());
        let stop = gtk::Button::builder().label(t!("Stop")).tooltip_text(t!("Go on as yourself")).css_classes(["pill-small"]).valign(gtk::Align::Center).build();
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
        imp.filter_text.set_placeholder_text(Some(t!("Filter this folder")));
        imp.filter_text.set_hexpand(true);
        imp.filter_text.update_property(&[gtk::accessible::Property::Label(t!("Filter this folder"))]);
        imp.filter_count.add_css_class("soft");
        let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(t!("Close the filter")).css_classes(["flat", "circular"]).build();
        close.update_property(&[gtk::accessible::Property::Label(t!("Close the filter"))]);
        line.append(&gtk::Image::from_icon_name("obsidra-filter-symbolic"));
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
        if self.imp().strip.borrow().is_some() {
            return self.acting().open_filter();
        }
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
            let text = if imp.filter.borrow().is_empty() { String::new() } else { t!("{now} of {all}", now = lang::number(self.entry_count() as u64), all = lang::number(imp.all.borrow().len() as u64)) };
            imp.filter_count.set_label(&text);
        }
    }
}
