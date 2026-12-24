//! One file on screen, in any of the views. A cell draws itself: no child widgets, no work
//! on bind beyond taking a reference, and text is only laid out when the row is really painted.

use super::{Column, Pane};
use crate::icons::{self, Icon};
use crate::settings::ViewMode;
use crate::thumbs;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use obsidra_core::meta::{self, Medium, Need};
use obsidra_core::Entry;
use std::cell::{Cell as Slot, OnceCell, RefCell};
use std::sync::Arc;

pub const ROW_ICON: i32 = 24;
const COMPACT_ICON: i32 = 20;
/// Room at the left for the check box, when the preferences ask for one.
const CHECK: i32 = 28;
const FADE: i64 = 120_000;
const FRESH: i64 = 1_600_000;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Cell {
        pub pane: glib::WeakRef<Pane>,
        pub at: Slot<Option<u32>>,
        pub entry: RefCell<Option<Arc<Entry>>>,
        pub name: OnceCell<pango::Layout>,
        pub side: OnceCell<pango::Layout>,
        /// The name layout holds this entry's text.
        pub written: Slot<bool>,
        pub thumb: RefCell<Option<gdk::Texture>>,
        /// It is only a first impression.
        pub rough: Slot<bool>,
        /// Frame time the picture appeared; 0 when it was there from the start.
        pub thumb_since: Slot<i64>,
        pub fresh_since: Slot<i64>,
        pub ticking: Slot<bool>,
        pub editor: RefCell<Option<gtk::Widget>>,
        /// From where to where tags and git state were drawn.
        pub marks: Slot<(f32, f32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Cell {
        const NAME: &'static str = "ObsidraCell";
        type Type = super::Cell;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("filecell");
            class.set_accessible_role(gtk::AccessibleRole::ListItem);
        }
    }

    impl ObjectImpl for Cell {
        fn dispose(&self) {
            if let Some(editor) = self.editor.take() {
                editor.unparent();
            }
        }
    }

    impl WidgetImpl for Cell {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let Some(pane) = self.pane.upgrade() else { return (0, 0, -1, -1) };
            let (w, h) = pane.cell_size();
            // The board decides the size; asking for a minimum would only make it wrong.
            (0, if orientation == gtk::Orientation::Horizontal { w } else { h }, -1, -1)
        }

        fn state_flags_changed(&self, before: &gtk::StateFlags) {
            self.parent_state_flags_changed(before);
            // Check boxes and the names on photos come and go with the pointer.
            if self.obj().state_flags().symmetric_difference(*before).intersects(gtk::StateFlags::PRELIGHT | gtk::StateFlags::SELECTED) {
                self.obj().queue_draw();
            }
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            if let Some(editor) = &*self.editor.borrow() {
                let r = self.obj().turned(self.obj().editor_rect());
                let need = editor.measure(gtk::Orientation::Vertical, -1).1.max(r.height() as i32);
                let y = r.y() + (r.height() - need as f32) / 2.0;
                editor.allocate(r.width() as i32, need, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(r.x(), y))));
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().paint(snapshot);
            if let Some(editor) = &*self.editor.borrow() {
                self.obj().snapshot_child(editor, snapshot);
            }
        }

        fn query_tooltip(&self, x: i32, y: i32, _: bool, tooltip: &gtk::Tooltip) -> bool {
            let (Some(pane), Some(entry)) = (self.pane.upgrade(), &*self.entry.borrow()) else { return false };
            let cut = pane.view() == ViewMode::Photos || self.name.get().is_some_and(|l| self.written.get() && l.is_ellipsized());
            let mut lines = if cut { vec![entry.display_name().into_owned()] } else { vec![] };
            let (from, to) = self.marks.get();
            let at = graphene::Point::new(self.obj().in_line(x as f32, 0.0), y as f32);
            if (from..to).contains(&at.x()) || self.obj().places(&pane).icon.contains_point(&at) {
                lines.extend(pane.marks_say(entry));
            }
            tooltip.set_text(Some(&lines.join("\n")));
            !lines.is_empty()
        }
    }
}

glib::wrapper! {
    pub struct Cell(ObjectSubclass<imp::Cell>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Where things are inside a cell of the current size, counted from the side where lines begin.
struct Places {
    icon: graphene::Rect,
    name: graphene::Rect,
}

impl Cell {
    pub fn new(pane: &Pane) -> Self {
        let cell: Self = glib::Object::builder().property("has-tooltip", true).property("focusable", true).build();
        cell.imp().pane.set(Some(pane));
        cell
    }

    /// Shows the file at a place of the listing. Costs nothing when it already does.
    pub fn bind(&self, at: u32, entry: &Arc<Entry>, picked: bool) {
        self.imp().at.set(Some(at));
        self.set_picked(picked);
        if !self.imp().entry.borrow().as_ref().is_some_and(|e| Arc::ptr_eq(e, entry)) {
            self.show(entry);
        }
    }

    pub fn unbind(&self) {
        let imp = self.imp();
        imp.at.set(None);
        imp.entry.take();
        imp.thumb.take();
        imp.fresh_since.set(0);
    }

    pub fn set_picked(&self, picked: bool) {
        if picked != self.state_flags().contains(gtk::StateFlags::SELECTED) {
            if picked { self.set_state_flags(gtk::StateFlags::SELECTED, false) } else { self.unset_state_flags(gtk::StateFlags::SELECTED) }
            self.update_state(&[gtk::accessible::State::Selected(Some(picked))]);
        }
    }

    pub fn entry(&self) -> Option<Arc<Entry>> {
        self.imp().entry.borrow().clone()
    }

    pub fn position(&self) -> Option<u32> {
        self.imp().at.get()
    }

    pub fn is_renaming(&self) -> bool {
        self.imp().editor.borrow().is_some()
    }

    pub fn show(&self, entry: &Arc<Entry>) {
        let imp = self.imp();
        self.update_property(&[gtk::accessible::Property::Label(&format!("{}, {}", entry.display_name(), icons::file_type(entry).label))]);
        imp.entry.replace(Some(entry.clone()));
        imp.written.set(false);
        imp.thumb.take();
        if let Some(want) = self.want() && let Some(ready) = thumbs::glimpse(&want) {
            imp.rough.set(thumbs::cached(&want).is_none());
            imp.thumb.replace(Some(ready));
            imp.thumb_since.set(0);
        }
        self.queue_draw();
    }

    /// The picture this cell could show and does not have yet.
    pub fn missing(&self) -> Option<thumbs::Want> {
        if self.imp().thumb.borrow().is_some() && !self.imp().rough.get() { None } else { self.want() }
    }

    fn want(&self) -> Option<thumbs::Want> {
        let pane = self.imp().pane.upgrade()?;
        if !pane.shows_thumbnails() {
            return None;
        }
        thumbs::want(self.imp().entry.borrow().as_ref()?, self.icon_size(&pane) * self.scale_factor(), adw::StyleManager::default().is_dark())
    }

    pub fn arrived(&self, want: &thumbs::Want, picture: &gdk::Texture) {
        // Most pictures are for another file, which is quickly seen.
        let ours = self.imp().entry.borrow().as_ref().is_some_and(|e| want.path.file_name() == Some(&*e.name));
        if !ours || self.missing().as_ref() != Some(want) {
            return;
        }
        self.imp().rough.set(thumbs::cached(want).is_none());
        if self.imp().thumb.replace(Some(picture.clone())).is_none() {
            self.imp().thumb_since.set(self.frame_time());
        }
        self.animate();
        self.queue_draw();
    }

    /// A gentle glow for files that just came from the user's own action.
    pub fn flash(&self) {
        self.imp().fresh_since.set(self.frame_time().max(1));
        self.animate();
    }

    fn frame_time(&self) -> i64 {
        self.frame_clock().filter(|_| self.settings().is_gtk_enable_animations()).map_or(0, |c| c.frame_time())
    }

    fn animate(&self) {
        if self.frame_time() == 0 || self.imp().ticking.replace(true) {
            return;
        }
        self.add_tick_callback(|cell, clock| {
            let (imp, now) = (cell.imp(), clock.frame_time());
            cell.queue_draw();
            if now - imp.thumb_since.get() < FADE || now - imp.fresh_since.get() < FRESH {
                return glib::ControlFlow::Continue;
            }
            imp.ticking.set(false);
            glib::ControlFlow::Break
        });
    }

    fn icon_size(&self, pane: &Pane) -> i32 {
        match pane.view() {
            ViewMode::Details => ROW_ICON,
            ViewMode::Compact | ViewMode::Columns => COMPACT_ICON,
            ViewMode::Grid => pane.icon_size(),
            // Most pictures are half as wide again as they are high.
            ViewMode::Photos => pane.cell_size().1 * 3 / 2,
        }
    }

    /// Whether a point is on the check box, which takes a click for itself.
    pub fn on_check(&self, x: f64, y: f64) -> bool {
        let Some(pane) = self.imp().pane.upgrade().filter(|p| p.check_boxes()) else { return false };
        let area = self.check_area(&pane);
        let x = self.in_line(x as f32, 0.0);
        // Fingers and hasty hands get more than what is drawn.
        x < area.x() + area.width() + 8.0 && (matches!(pane.view(), ViewMode::Details | ViewMode::Compact | ViewMode::Columns) || (y as f32) < area.y() + area.height() + 8.0)
    }

    /// Where something `wide` that begins at `x` is in a layout from right to left, or the other way round.
    fn in_line(&self, x: f32, wide: f32) -> f32 {
        if self.direction() == gtk::TextDirection::Rtl { self.width() as f32 - x - wide } else { x }
    }

    fn turned(&self, r: graphene::Rect) -> graphene::Rect {
        graphene::Rect::new(self.in_line(r.x(), r.width()), r.y(), r.width(), r.height())
    }

    /// Writes at the start or the end of the room from `x` on, whichever way the text itself runs.
    fn write(&self, snapshot: &gtk::Snapshot, layout: &pango::Layout, (x, room): (f32, f32), y: f32, at_end: bool, color: &gdk::RGBA) {
        let left = self.in_line(x, room);
        let ink = layout.pixel_extents().1;
        let to_right = at_end != (self.direction() == gtk::TextDirection::Rtl);
        draw_text(snapshot, layout, if to_right { left + room - (ink.x() + ink.width()) as f32 } else { left - ink.x() as f32 }, y, color);
    }

    fn check_area(&self, pane: &Pane) -> graphene::Rect {
        match pane.view() {
            ViewMode::Grid | ViewMode::Photos => graphene::Rect::new(8.0, 8.0, 20.0, 20.0),
            _ => graphene::Rect::new(10.0 + pane.slid() as f32, ((self.height() as f32 - 18.0) / 2.0).round(), 18.0, 18.0),
        }
    }

    fn places(&self, pane: &Pane) -> Places {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let size = self.icon_size(pane) as f32;
        let rect = graphene::Rect::new;
        let left = pane.check_room() as f32;
        match pane.view() {
            ViewMode::Photos => Places { icon: rect(0.0, 0.0, w, h), name: rect(10.0, h - 30.0, w - 20.0, 26.0) },
            ViewMode::Columns => Places { icon: rect(8.0 + left, ((h - size) / 2.0).round(), size, size), name: rect(left + size + 17.0, 0.0, w - left - size - 25.0 - if self.entry().is_some_and(|e| e.is_dir()) { 16.0 } else { 0.0 }, h) },
            ViewMode::Grid => Places { icon: rect(((w - size) / 2.0).round(), 10.0, size, size), name: rect(8.0, size + 16.0, w - 16.0, h - size - 22.0) },
            ViewMode::Compact => Places { icon: rect(8.0 + left, ((h - size) / 2.0).round(), size, size), name: rect(left + size + 17.0, 0.0, w - left - size - 25.0, h) },
            ViewMode::Details => {
                let end = pane.columns_at(self.width()).first().map_or(self.width() - 10, |c| c.1 - 16);
                // The name stays when the columns slide under it.
                let (text, slid) = (pane.text_x() + pane.slid(), pane.slid() as f32);
                Places { icon: rect(10.0 + left + slid, ((h - size) / 2.0).round(), size, size), name: rect(text as f32, 0.0, (end - text + pane.slid()) as f32, h) }
            }
        }
    }

    /// Whether the point is on the icon or the name rather than on the empty part of the row.
    pub fn on_content(&self, x: f64, y: f64) -> bool {
        let Some(pane) = self.imp().pane.upgrade() else { return false };
        let at = graphene::Point::new(self.in_line(x as f32, 0.0), y as f32);
        let mut p = self.places(&pane);
        if !matches!(pane.view(), ViewMode::Grid | ViewMode::Photos)
            && let Some(l) = self.imp().name.get()
        {
            p.name = graphene::Rect::new(p.name.x(), 0.0, (l.pixel_size().0 as f32 + 8.0).min(p.name.width()), p.name.height());
        }
        p.icon.contains_point(&at) || p.name.contains_point(&at) || (p.name.y() == 0.0 && at.x() < p.name.x())
    }

    fn editor_rect(&self) -> graphene::Rect {
        let Some(pane) = self.imp().pane.upgrade() else { return graphene::Rect::zero() };
        let n = self.places(&pane).name;
        if pane.view() == ViewMode::Grid { graphene::Rect::new(2.0, n.y() - 4.0, self.width() as f32 - 4.0, 28.0) } else { graphene::Rect::new(n.x() - 8.0, 2.0, n.width().min(520.0) + 8.0, n.height() - 4.0) }
    }

    pub fn set_editor(&self, editor: Option<gtk::Widget>) {
        if let Some(e) = &editor {
            e.set_parent(self);
        }
        if let Some(old) = self.imp().editor.replace(editor) {
            old.unparent();
        }
        self.queue_resize();
        self.queue_draw();
    }

    fn paint(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let (Some(pane), Some(entry)) = (imp.pane.upgrade(), imp.entry.borrow().clone()) else { return };
        let view = pane.view();
        if view == ViewMode::Photos {
            return self.paint_photo(snapshot, &pane, &entry);
        }
        let places = self.places(&pane);
        let (width, height) = (self.width() as f32, self.height() as f32);
        let accent = pane.accent();
        let text = self.color();
        let soft = text.with_alpha(text.alpha() * 0.62);
        let now = self.frame_time();
        let whole = gsk::RoundedRect::from_rect(graphene::Rect::new(0.0, 0.0, width, height), 7.0);

        let fresh = imp.fresh_since.get();
        if fresh > 0 && now - fresh < FRESH {
            let left = 1.0 - (now - fresh) as f32 / FRESH as f32;
            snapshot.push_rounded_clip(&whole);
            snapshot.append_color(&accent.with_alpha(0.30 * left * left), whole.bounds());
            snapshot.pop();
        }
        if pane.is_drop_target(&entry) {
            snapshot.push_rounded_clip(&whole);
            snapshot.append_color(&accent.with_alpha(0.22), whole.bounds());
            snapshot.pop();
            snapshot.append_border(&whole, &[2.0; 4], &[accent; 4]);
        }

        let faint = pane.is_cut(&entry) || entry.is_hidden();
        if faint {
            snapshot.push_opacity(if pane.is_cut(&entry) { 0.42 } else { 0.66 });
        }
        let icon = self.turned(places.icon);
        self.paint_icon(snapshot, &pane, &entry, &icon, &accent, now);
        crate::compare::paint(&pane, self.upcast_ref(), &entry, snapshot, &icon);

        if imp.editor.borrow().is_none() {
            let mut area = places.name;
            let badge = pane.git_mark(&entry);
            let tags = pane.tags_of(&entry);
            if view != ViewMode::Grid {
                let room = tags.len() as f32 * 11.0 + if tags.is_empty() { 0.0 } else { 6.0 } + if badge.is_some() { 20.0 } else { 0.0 };
                area = graphene::Rect::new(area.x(), area.y(), area.width() - room, area.height());
            }
            let layout = self.name_layout(&pane, &entry, &soft);
            layout.set_width((area.width().max(1.0) as i32) * pango::SCALE);
            let tw = layout.pixel_size().0;
            let y = if view == ViewMode::Grid { area.y() + (pane.imp().base.get() - layout.baseline() / pango::SCALE) as f32 } else { pane.line_top(height, layout) };
            if view == ViewMode::Grid {
                draw_text(snapshot, layout, area.x(), y, &text);
            } else {
                self.write(snapshot, layout, (area.x(), area.width()), y, false, &text);
            }

            // Tags and git state sit right behind the name, where the eye already is.
            let (mut x, mid) = if view == ViewMode::Grid {
                let n = tags.len() as f32 * 11.0 + if badge.is_some() { 16.0 } else { 0.0 };
                (places.icon.x() + places.icon.width() - n - 2.0, places.icon.y() + 7.0)
            } else {
                (area.x() + tw as f32 + 10.0, height / 2.0)
            };
            let start = x;
            for tag in &tags {
                dot(snapshot, self.in_line(x + 4.0, 0.0), mid, 4.0, &pane.tag_color(*tag));
                x += 11.0;
            }
            if let Some(mark) = badge {
                let color = git_color(mark);
                let side = self.side_layout(&mark.to_string());
                let (w, h) = side.pixel_size();
                draw_text(snapshot, side, self.in_line(x + 1.0 + (12.0 - w as f32) / 2.0, w as f32), mid - h as f32 / 2.0, &color);
                x += 14.0;
            }
            imp.marks.set((start, x));
        }

        if view == ViewMode::Details {
            let edge = places.name.x() + places.name.width() + 7.0;
            let slid = pane.slid() > 0;
            if slid {
                snapshot.append_color(&text.with_alpha(0.12), &self.turned(graphene::Rect::new(edge, 0.0, 1.0, height)));
                snapshot.push_clip(&self.turned(graphene::Rect::new(edge + 1.0, 0.0, width, height)));
            }
            for (column, x, w) in pane.columns_at(self.width()) {
                let label = pane.column_text(column, &entry);
                if label.is_empty() {
                    continue;
                }
                let side = self.side_layout(&label);
                side.set_width(w * pango::SCALE);
                side.set_ellipsize(if matches!(column, Column::Folder | Column::Target) { pango::EllipsizeMode::Start } else { pango::EllipsizeMode::End });
                side.set_alignment(if column.is_number() { pango::Alignment::Right } else { pango::Alignment::Left });
                let y = pane.line_top(height, side);
                self.write(snapshot, side, (x as f32, w as f32), y, column.is_number(), &soft);
            }
            if slid {
                snapshot.pop();
            }
        }
        if view == ViewMode::Columns && entry.is_dir() {
            let mid = height / 2.0;
            let b = gsk::PathBuilder::new();
            b.move_to(self.in_line(width - 15.0, 0.0), mid - 4.0);
            b.line_to(self.in_line(width - 11.0, 0.0), mid);
            b.line_to(self.in_line(width - 15.0, 0.0), mid + 4.0);
            snapshot.append_stroke(&b.to_path(), &gsk::Stroke::builder(1.5).line_cap(gsk::LineCap::Round).line_join(gsk::LineJoin::Round).build(), &soft);
        }
        if faint {
            snapshot.pop();
        }
        self.paint_check(snapshot, &pane, &accent, false);
    }

    /// The picture is the cell: no frame, no name until someone points at it.
    fn paint_photo(&self, snapshot: &gtk::Snapshot, pane: &Pane, entry: &Entry) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let whole = graphene::Rect::new(0.0, 0.0, w, h);
        let round = gsk::RoundedRect::from_rect(whole, 6.0);
        let (text, accent, now) = (self.color(), pane.accent(), self.frame_time());
        let picked = self.state_flags().contains(gtk::StateFlags::SELECTED);
        let cut = pane.is_cut(entry);
        if cut {
            snapshot.push_opacity(0.42);
        }
        snapshot.push_rounded_clip(&round);
        let thumb = self.imp().thumb.borrow();
        let age = if now == 0 { FADE } else { now - self.imp().thumb_since.get() };
        if thumb.is_none() || age < FADE {
            snapshot.append_color(&text.with_alpha(0.06), &whole);
            let size = 48.0f32.min(h - 16.0);
            let at = graphene::Rect::new(((w - size) / 2.0).round(), ((h - size) / 2.0).round(), size, size);
            snapshot.push_opacity(0.6);
            snapshot.append_texture(&icons::texture(icons::of(entry), size as i32 * self.scale_factor(), &accent, adw::StyleManager::default().is_dark()), &at);
            snapshot.pop();
        }
        if let Some(t) = &*thumb {
            let k = (w / t.width() as f32).max(h / t.height() as f32);
            let (tw, th) = (t.width() as f32 * k, t.height() as f32 * k);
            snapshot.push_opacity((age as f64 / FADE as f64).clamp(0.0, 1.0));
            snapshot.append_scaled_texture(t, gsk::ScalingFilter::Trilinear, &graphene::Rect::new((w - tw) / 2.0, (h - th) / 2.0, tw, th));
            snapshot.pop();
        }
        let film = meta::medium(entry) == Some(Medium::Film);
        let named = self.state_flags().contains(gtk::StateFlags::PRELIGHT) && !self.is_renaming();
        if film && thumb.is_some() {
            play_mark(snapshot, &whole);
        }
        let shade = |snapshot: &gtk::Snapshot| {
            let stops = [gsk::ColorStop::new(0.0, gdk::RGBA::new(0.0, 0.0, 0.0, 0.0)), gsk::ColorStop::new(1.0, gdk::RGBA::new(0.0, 0.0, 0.0, 0.66))];
            let foot = graphene::Rect::new(0.0, h - 46.0, w, 46.0);
            snapshot.append_linear_gradient(&foot, &graphene::Point::new(0.0, h - 46.0), &graphene::Point::new(0.0, h), &stops);
        };
        let length = meta::known(entry, Need::MEDIA).filter(|_| film).and_then(|m| m.seconds).map(meta::length);
        if named || length.is_some() {
            shade(snapshot);
        }
        let mut free = w - 20.0;
        if let Some(length) = length {
            let side = self.side_layout(&length);
            let (tw, th) = side.pixel_size();
            draw_text(snapshot, side, self.in_line(w - tw as f32 - 9.0, tw as f32), h - th as f32 - 6.0, &gdk::RGBA::WHITE);
            free -= tw as f32 + 10.0;
        }
        if named && free > 20.0 {
            let side = self.side_layout(&pane.shown_name(entry));
            side.set_width((free * pango::SCALE as f32) as i32);
            side.set_ellipsize(pango::EllipsizeMode::Middle);
            side.set_alignment(pango::Alignment::Left);
            self.write(snapshot, side, (10.0, free), h - side.pixel_size().1 as f32 - 6.0, false, &gdk::RGBA::WHITE);
        }
        let mut x = w - 14.0;
        for tag in pane.tags_of(entry).iter().rev() {
            dot(snapshot, self.in_line(x, 0.0), 14.0, 5.5, &gdk::RGBA::new(0.0, 0.0, 0.0, 0.35));
            dot(snapshot, self.in_line(x, 0.0), 14.0, 4.5, &pane.tag_color(*tag));
            x -= 13.0;
        }
        if picked {
            snapshot.append_color(&accent.with_alpha(0.18), &whole);
            let inner = gsk::RoundedRect::from_rect(graphene::Rect::new(3.0, 3.0, w - 6.0, h - 6.0), 4.0);
            snapshot.append_border(&inner, &[1.0; 4], &[gdk::RGBA::new(1.0, 1.0, 1.0, 0.7); 4]);
            snapshot.append_border(&round, &[3.0; 4], &[accent; 4]);
        } else {
            snapshot.append_border(&round, &[1.0; 4], &[text.with_alpha(0.10); 4]);
        }
        snapshot.pop();
        if cut {
            snapshot.pop();
        }
        self.paint_check(snapshot, pane, &accent, true);
    }

    /// Shown under the pointer, and on every file once one is selected.
    fn paint_check(&self, snapshot: &gtk::Snapshot, pane: &Pane, accent: &gdk::RGBA, over_picture: bool) {
        let flags = self.state_flags();
        let picked = flags.contains(gtk::StateFlags::SELECTED);
        // Columns that only lead here have their folder marked, not picked.
        if !pane.check_boxes() || pane.has_css_class("trail") || !(picked || flags.contains(gtk::StateFlags::PRELIGHT) || pane.selected_count() > 0) {
            return;
        }
        let area = self.turned(self.check_area(pane));
        let round = gsk::RoundedRect::from_rect(area, 6.0);
        snapshot.push_rounded_clip(&round);
        if picked {
            snapshot.append_color(accent, &area);
        } else if over_picture {
            snapshot.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.35), &area);
        }
        snapshot.pop();
        if picked {
            let (x, y, k) = (area.x(), area.y(), area.width() / 18.0);
            let b = gsk::PathBuilder::new();
            b.move_to(x + 5.0 * k, y + 9.4 * k);
            b.line_to(x + 7.8 * k, y + 12.2 * k);
            b.line_to(x + 13.0 * k, y + 6.2 * k);
            snapshot.append_stroke(&b.to_path(), &gsk::Stroke::builder(2.0).line_cap(gsk::LineCap::Round).line_join(gsk::LineJoin::Round).build(), &gdk::RGBA::WHITE);
        } else {
            let line = if over_picture { gdk::RGBA::new(1.0, 1.0, 1.0, 0.9) } else { self.color().with_alpha(0.45) };
            snapshot.append_border(&round, &[1.5; 4], &[line; 4]);
        }
    }

    fn paint_icon(&self, snapshot: &gtk::Snapshot, pane: &Pane, entry: &Entry, area: &graphene::Rect, accent: &gdk::RGBA, now: i64) {
        let scale = self.scale_factor();
        let dark = adw::StyleManager::default().is_dark();
        let size = area.width();
        let age = if now == 0 { FADE } else { now - self.imp().thumb_since.get() };
        let thumb = self.imp().thumb.borrow();
        // What a folder holds is laid on its icon; the picture of a file takes the icon's place.
        let folder = entry.is_dir();
        if thumb.is_none() || age < FADE || folder {
            let px = size as i32 * scale;
            let own = if folder && pane.on_disk() { crate::folder_look::art(self.upcast_ref(), &entry.path(), entry.modified, px, accent, dark) } else { None };
            snapshot.append_texture(&own.unwrap_or_else(|| icons::texture(icons::of(entry), px, accent, dark)), area);
        }
        if let Some(t) = thumb.as_ref().filter(|_| folder) {
            snapshot.push_opacity((age as f64 / FADE as f64).clamp(0.0, 1.0));
            snapshot.append_scaled_texture(t, gsk::ScalingFilter::Trilinear, area);
            snapshot.pop();
        } else if let Some(t) = &*thumb {
            let (tw, th) = (t.width() as f32, t.height() as f32);
            let k = (size / tw).min(size / th).min(if size > 64.0 { 1.0 } else { f32::MAX });
            let (w, h) = ((tw * k).round().max(1.0), (th * k).round().max(1.0));
            // In the grid pictures stand on one line, so names and pictures read as rows.
            let y = if size > 40.0 { area.y() + size - h } else { area.y() + (size - h) / 2.0 };
            let at = graphene::Rect::new(area.x() + ((size - w) / 2.0).round(), y.round(), w, h);
            let round = gsk::RoundedRect::from_rect(at, if size > 40.0 { 5.0 } else { 3.0 });
            snapshot.push_opacity((age as f64 / FADE as f64).clamp(0.0, 1.0));
            snapshot.push_rounded_clip(&round);
            snapshot.append_scaled_texture(t, gsk::ScalingFilter::Trilinear, &at);
            snapshot.pop();
            snapshot.append_border(&round, &[1.0; 4], &[self.color().with_alpha(0.14); 4]);
            if size > 40.0 && icons::file_type(entry).icon == Icon::Video {
                play_mark(snapshot, &at);
            }
            snapshot.pop();
        }
        let emblem = if entry.broken {
            Icon::Broken
        } else if entry.is_link {
            Icon::Link
        } else if pane.is_locked(entry) {
            Icon::Locked
        } else if folder && pane.on_disk() && crate::transfers::is_shared(&entry.path()) {
            Icon::Shared
        } else {
            return;
        };
        let e = (size * 0.42).clamp(11.0, 26.0).round();
        let at = graphene::Rect::new(area.x() - e * 0.12, area.y() + size - e * 0.92, e, e);
        snapshot.append_texture(&icons::texture(emblem, e as i32 * scale, accent, dark), &at);
    }

    fn name_layout(&self, pane: &Pane, entry: &Entry, soft: &gdk::RGBA) -> &pango::Layout {
        let layout = self.imp().name.get_or_init(|| self.create_pango_layout(None));
        if !self.imp().written.replace(true) {
            let name = pane.shown_name(entry).replace(['\n', '\r'], "\u{2424}");
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrInt::new_insert_hyphens(false));
            // The ending is told by the icon and the type; quieter, it lets the name stand out.
            if !entry.is_dir() && !entry.is_hidden() {
                let from = name.len() - name.rfind('.').filter(|&i| i > 0 && name.len() - i <= 6).map_or(0, |i| name.len() - i);
                let mut dim = pango::AttrColor::new_foreground((soft.red() * 65535.0) as u16, (soft.green() * 65535.0) as u16, (soft.blue() * 65535.0) as u16);
                let mut fade = pango::AttrInt::new_foreground_alpha((soft.alpha() * 65535.0) as u16);
                dim.set_start_index(from as u32);
                fade.set_start_index(from as u32);
                attrs.insert(dim);
                attrs.insert(fade);
            }
            layout.set_attributes(Some(&attrs));
            layout.set_text(&name);
            let grid = pane.view() == ViewMode::Grid;
            layout.set_ellipsize(pango::EllipsizeMode::Middle);
            layout.set_wrap(pango::WrapMode::WordChar);
            layout.set_height(if grid { -2 } else { -1 });
            layout.set_alignment(if grid { pango::Alignment::Center } else { pango::Alignment::Left });
        }
        layout
    }

    fn side_layout(&self, text: &str) -> &pango::Layout {
        let layout = self.imp().side.get_or_init(|| {
            let l = self.create_pango_layout(None);
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrFontFeatures::new("tnum=1"));
            l.set_attributes(Some(&attrs));
            l.set_single_paragraph_mode(true);
            l
        });
        layout.set_width(-1);
        layout.set_text(text);
        layout
    }

    /// Text colour is part of the name layout; a new theme needs a new one.
    pub fn restyle(&self) {
        self.imp().written.set(false);
        self.queue_draw();
    }
}

impl Pane {
    pub fn check_room(&self) -> i32 {
        if self.check_boxes() && !matches!(self.view(), ViewMode::Grid | ViewMode::Photos) { CHECK } else { 0 }
    }

    /// Where a line of text begins in a row so `high`: letters of all scripts stand on one line, though some fonts are taller.
    fn line_top(&self, high: f32, layout: &pango::Layout) -> f32 {
        let (line, base) = (self.imp().line.get(), self.imp().base.get());
        ((high - line as f32) / 2.0).floor() + (base - layout.baseline() / pango::SCALE) as f32
    }

    /// How far wide details rows are scrolled to the side.
    pub fn slid(&self) -> i32 {
        if self.view() == ViewMode::Details { self.board().offset().0 } else { 0 }
    }

    /// Left edge of the text in a details row; the header lines up with it.
    pub fn text_x(&self) -> i32 {
        10 + self.check_room() + ROW_ICON + 12
    }
}

fn draw_text(snapshot: &gtk::Snapshot, layout: &pango::Layout, x: f32, y: f32, color: &gdk::RGBA) {
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x, y));
    snapshot.append_layout(layout, color);
    snapshot.restore();
}

fn dot(snapshot: &gtk::Snapshot, x: f32, y: f32, r: f32, color: &gdk::RGBA) {
    let rect = graphene::Rect::new(x - r, y - r, r * 2.0, r * 2.0);
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, r));
    snapshot.append_color(color, &rect);
    snapshot.pop();
}

fn play_mark(snapshot: &gtk::Snapshot, at: &graphene::Rect) {
    let (x, y) = (at.x() + at.width() / 2.0, at.y() + at.height() / 2.0);
    let r = (at.height() * 0.2).clamp(8.0, 22.0);
    dot(snapshot, x, y, r, &gdk::RGBA::new(0.0, 0.0, 0.0, 0.55));
    let b = gsk::PathBuilder::new();
    b.move_to(x - r * 0.3, y - r * 0.45);
    b.line_to(x + r * 0.5, y);
    b.line_to(x - r * 0.3, y + r * 0.45);
    b.close();
    snapshot.append_fill(&b.to_path(), gsk::FillRule::Winding, &gdk::RGBA::WHITE);
}

fn git_color(mark: char) -> gdk::RGBA {
    gdk::RGBA::parse(match mark {
        'A' | '?' => "#6aa84f",
        'D' | 'U' => "#e0604c",
        'R' => "#4a90d9",
        _ => "#d79a3a",
    })
    .expect("a colour")
}
