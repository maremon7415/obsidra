//! One file on screen, in any of the three views. A cell draws itself: no child widgets, no work
//! on bind beyond taking a reference, and text is only laid out when the row is really painted.

use super::{Column, Pane};
use crate::icons::{self, Icon};
use crate::model::FileItem;
use crate::settings::ViewMode;
use crate::thumbs;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use obsidra_core::{Entry, format};
use std::cell::{Cell as Slot, OnceCell, RefCell};
use std::sync::Arc;

pub const ROW_ICON: i32 = 24;
const COMPACT_ICON: i32 = 20;
/// Left edge of the text in a details row; the header lines up with it.
pub const TEXT_X: i32 = 10 + ROW_ICON + 12;
const FADE: i64 = 120_000;
const FRESH: i64 = 1_600_000;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Cell {
        pub pane: glib::WeakRef<Pane>,
        pub item: glib::WeakRef<gtk::ListItem>,
        pub entry: RefCell<Option<Arc<Entry>>>,
        pub name: OnceCell<pango::Layout>,
        pub side: OnceCell<pango::Layout>,
        /// The name layout holds this entry's text.
        pub written: Slot<bool>,
        pub thumb: RefCell<Option<gdk::Texture>>,
        /// Frame time the picture appeared; 0 when it was there from the start.
        pub thumb_since: Slot<i64>,
        pub fresh_since: Slot<i64>,
        pub ticking: Slot<bool>,
        pub editor: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Cell {
        const NAME: &'static str = "ObsidraCell";
        type Type = super::Cell;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("filecell");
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
            let size = if orientation == gtk::Orientation::Horizontal { w } else { h };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            if let Some(editor) = &*self.editor.borrow() {
                let r = self.obj().editor_rect();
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

        fn query_tooltip(&self, _: i32, _: i32, _: bool, tooltip: &gtk::Tooltip) -> bool {
            let cut = self.name.get().is_some_and(|l| self.written.get() && l.is_ellipsized());
            if let (true, Some(e)) = (cut, &*self.entry.borrow()) {
                tooltip.set_text(Some(&e.display_name()));
            }
            cut
        }
    }
}

glib::wrapper! {
    pub struct Cell(ObjectSubclass<imp::Cell>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Where things are inside a cell of the current size.
struct Places {
    icon: graphene::Rect,
    name: graphene::Rect,
}

impl Cell {
    pub fn new(pane: &Pane) -> Self {
        let cell: Self = glib::Object::builder().property("has-tooltip", true).build();
        cell.imp().pane.set(Some(pane));
        cell
    }

    pub fn bind(&self, item: &gtk::ListItem) {
        self.imp().item.set(Some(item));
        self.show(&item.item().and_downcast::<FileItem>().expect("our model").entry());
    }

    pub fn unbind(&self) {
        let imp = self.imp();
        imp.entry.take();
        imp.thumb.take();
        imp.fresh_since.set(0);
    }

    pub fn entry(&self) -> Option<Arc<Entry>> {
        self.imp().entry.borrow().clone()
    }

    pub fn position(&self) -> Option<u32> {
        self.imp().item.upgrade().map(|i| i.position()).filter(|&p| p != gtk::INVALID_LIST_POSITION)
    }

    pub fn show(&self, entry: &Arc<Entry>) {
        let imp = self.imp();
        if let Some(item) = imp.item.upgrade() {
            item.set_accessible_label(&format!("{}, {}", entry.display_name(), icons::file_type(entry).label));
        }
        imp.entry.replace(Some(entry.clone()));
        imp.written.set(false);
        imp.thumb.take();
        if let Some(ready) = self.want().and_then(|w| thumbs::cached(&w)) {
            imp.thumb.replace(Some(ready));
            imp.thumb_since.set(0);
        }
        self.queue_draw();
    }

    /// The same entry with a changed file behind it, only when it did change.
    pub fn refresh(&self) {
        let now = self.imp().item.upgrade().and_then(|i| i.item()).and_downcast::<FileItem>().map(|i| i.entry());
        if let Some(now) = now
            && !self.imp().entry.borrow().as_ref().is_some_and(|e| Arc::ptr_eq(e, &now))
        {
            self.show(&now);
        }
    }

    /// The picture this cell could show and does not have yet.
    pub fn missing(&self) -> Option<thumbs::Want> {
        if self.imp().thumb.borrow().is_some() { None } else { self.want() }
    }

    fn want(&self) -> Option<thumbs::Want> {
        let pane = self.imp().pane.upgrade()?;
        if !pane.shows_thumbnails() {
            return None;
        }
        thumbs::want(self.imp().entry.borrow().as_ref()?, self.icon_size(&pane) * self.scale_factor())
    }

    pub fn arrived(&self, want: &thumbs::Want, picture: &gdk::Texture) {
        if self.missing().as_ref() != Some(want) {
            return;
        }
        self.imp().thumb.replace(Some(picture.clone()));
        self.imp().thumb_since.set(self.frame_time());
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
            ViewMode::Compact => COMPACT_ICON,
            ViewMode::Grid => pane.icon_size(),
        }
    }

    fn places(&self, pane: &Pane) -> Places {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let size = self.icon_size(pane) as f32;
        let rect = graphene::Rect::new;
        match pane.view() {
            ViewMode::Grid => Places { icon: rect(((w - size) / 2.0).round(), 10.0, size, size), name: rect(8.0, size + 16.0, w - 16.0, h - size - 22.0) },
            ViewMode::Compact => Places { icon: rect(8.0, ((h - size) / 2.0).round(), size, size), name: rect(size + 17.0, 0.0, w - size - 25.0, h) },
            ViewMode::Details => {
                let end = pane.columns_at(self.width()).first().map_or(self.width() - 10, |c| c.1 - 16);
                Places { icon: rect(10.0, ((h - size) / 2.0).round(), size, size), name: rect(TEXT_X as f32, 0.0, (end - TEXT_X) as f32, h) }
            }
        }
    }

    /// Whether the point is on the icon or the name rather than on the empty part of the row.
    pub fn on_content(&self, x: f64, y: f64) -> bool {
        let Some(pane) = self.imp().pane.upgrade() else { return false };
        let at = graphene::Point::new(x as f32, y as f32);
        let mut p = self.places(&pane);
        if pane.view() != ViewMode::Grid
            && let Some(l) = self.imp().name.get()
        {
            p.name = graphene::Rect::new(p.name.x(), 0.0, (l.pixel_size().0 as f32 + 8.0).min(p.name.width()), p.name.height());
        }
        p.icon.contains_point(&at) || p.name.contains_point(&at) || (p.name.y() == 0.0 && x < p.name.x() as f64)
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
        self.paint_icon(snapshot, &pane, &entry, &places.icon, &accent, now);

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
            let (tw, th) = layout.pixel_size();
            let y = if view == ViewMode::Grid { area.y() } else { ((height - th as f32) / 2.0).floor() };
            draw_text(snapshot, layout, area.x(), y, &text);

            // Tags and git state sit right behind the name, where the eye already is.
            let (mut x, mid) = if view == ViewMode::Grid {
                let n = tags.len() as f32 * 11.0 + if badge.is_some() { 16.0 } else { 0.0 };
                (places.icon.x() + places.icon.width() - n - 2.0, places.icon.y() + 7.0)
            } else {
                (area.x() + tw as f32 + 10.0, height / 2.0)
            };
            for tag in &tags {
                dot(snapshot, x + 4.0, mid, 4.0, &pane.tag_color(*tag));
                x += 11.0;
            }
            if let Some(mark) = badge {
                let color = git_color(mark);
                let side = self.side_layout(&mark.to_string());
                let (w, h) = side.pixel_size();
                draw_text(snapshot, side, x + 1.0 + (12.0 - w as f32) / 2.0, mid - h as f32 / 2.0, &color);
            }
        }

        if view == ViewMode::Details {
            for (column, x, w) in pane.columns_at(self.width()) {
                let label = match column {
                    Column::Modified => pane.date(entry.modified),
                    Column::Kind => icons::file_type(&entry).label.to_string(),
                    Column::Size if entry.is_dir() => continue,
                    Column::Size => format::size(entry.size),
                    Column::Folder => pane.folder_label(&entry),
                };
                let side = self.side_layout(&label);
                side.set_width(w * pango::SCALE);
                side.set_ellipsize(if column == Column::Folder { pango::EllipsizeMode::Start } else { pango::EllipsizeMode::End });
                side.set_alignment(if column == Column::Size { pango::Alignment::Right } else { pango::Alignment::Left });
                let y = ((height - side.pixel_size().1 as f32) / 2.0).floor();
                draw_text(snapshot, side, x as f32, y, &soft);
            }
        }
        if faint {
            snapshot.pop();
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
            snapshot.append_texture(&icons::texture(icons::of(entry), size as i32 * scale, accent, dark), area);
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
