//! The page of the editor: GTK's text view, with the current line, the matches, and covers over secret values
//! drawn into it, and the numbers of the lines at its side.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use obsidra_core::text::secret::{Finder, Hide};
use std::cell::{Cell, RefCell};

/// How far above the screen a value may begin that is still going on.
const ABOVE: i32 = 120;

/// The cover of one value, or the mark behind one that is shown.
#[derive(Clone, Copy)]
pub struct Cover {
    pub line: i32,
    area: gdk::Rectangle,
    shown: bool,
}

mod imp {
    use super::*;

    pub struct Sheet {
        pub hide: Cell<Hide>,
        pub show_all: Cell<bool>,
        pub covers: RefCell<Vec<Cover>>,
        /// Characters from and to, in order.
        pub matches: RefCell<Vec<(i32, i32)>>,
        pub now: Cell<Option<usize>>,
        /// The bracket at the cursor and its other half.
        pub pair: Cell<Option<(i32, i32)>>,
        pub eyes: RefCell<Option<[gtk::IconPaintable; 2]>>,
    }

    impl Default for Sheet {
        fn default() -> Self {
            Sheet { hide: Cell::new(Hide::Nothing), show_all: Cell::default(), covers: RefCell::default(), matches: RefCell::default(), now: Cell::default(), pair: Cell::default(), eyes: RefCell::default() }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sheet {
        const NAME: &'static str = "ObsidraTextSheet";
        type Type = super::Sheet;
        type ParentType = gtk::TextView;
    }

    impl ObjectImpl for Sheet {}
    impl WidgetImpl for Sheet {}
    impl TextViewImpl for Sheet {
        fn snapshot_layer(&self, layer: gtk::TextViewLayer, snapshot: gtk::Snapshot) {
            let view = self.obj();
            match layer {
                gtk::TextViewLayer::BelowText => {
                    view.draw_line(&snapshot);
                    view.draw_matches(&snapshot);
                    view.draw_pair(&snapshot);
                }
                gtk::TextViewLayer::AboveText => view.draw_covers(&snapshot),
                _ => {}
            }
        }
    }
}

glib::wrapper! {
    pub struct Sheet(ObjectSubclass<imp::Sheet>) @extends gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

fn rect(r: &gdk::Rectangle) -> graphene::Rect {
    graphene::Rect::new(r.x() as f32, r.y() as f32, r.width() as f32, r.height() as f32)
}

fn round(snapshot: &gtk::Snapshot, colour: &gdk::RGBA, r: &gdk::Rectangle, radius: f32) {
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect(r), radius));
    snapshot.append_color(colour, &rect(r));
    snapshot.pop();
}

impl Sheet {
    pub fn new() -> Self {
        glib::Object::builder()
            .property("monospace", true)
            .property("css-classes", ["sheet", "monospace"].to_value())
            .property("top-margin", 10)
            .property("bottom-margin", 60)
            .property("left-margin", 8)
            .property("right-margin", 16)
            .build()
    }

    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    fn colour(&self, name: &str) -> gdk::RGBA {
        self.style_context().lookup_color(name).unwrap_or(self.color())
    }

    /// The first and the last line on the screen.
    pub fn lines_seen(&self) -> (i32, i32) {
        let seen = self.visible_rect();
        (self.line_at_y(seen.y()).0.line(), self.line_at_y(seen.y() + seen.height()).0.line())
    }

    fn draw_line(&self, snapshot: &gtk::Snapshot) {
        let buffer = self.buffer();
        if buffer.has_selection() || !self.has_focus() {
            return;
        }
        let (y, height) = self.line_yrange(&buffer.iter_at_mark(&buffer.get_insert()));
        let seen = self.visible_rect();
        snapshot.append_color(&self.colour("hover"), &graphene::Rect::new(seen.x() as f32, y as f32, seen.width() as f32, height as f32));
    }

    /// Where the text between two places is, one part for each line of the screen.
    fn areas(&self, from: &gtk::TextIter, to: &gtk::TextIter) -> Vec<gdk::Rectangle> {
        let mut out = vec![];
        let mut at = *from;
        while at < *to && out.len() < 200 {
            // Where the next line of the screen begins.
            let mut next = at;
            if self.forward_display_line(&mut next) {
                if !self.starts_display_line(&next) {
                    self.backward_display_line_start(&mut next);
                }
            } else {
                next = *to;
            }
            let last = next.min(*to);
            let (a, b) = (self.iter_location(&at), self.iter_location(&last));
            let right = if b.y() == a.y() {
                b.x()
            } else {
                let mut before = last;
                before.backward_char();
                let r = self.iter_location(&before);
                r.x() + r.width()
            };
            out.push(gdk::Rectangle::new(a.x().min(right), a.y(), (right - a.x()).abs().max(2), a.height()));
            if next <= at {
                break;
            }
            at = next;
        }
        out
    }

    fn draw_matches(&self, snapshot: &gtk::Snapshot) {
        let matches = self.imp().matches.borrow();
        if matches.is_empty() {
            return;
        }
        let (first, last) = self.lines_seen();
        let buffer = self.buffer();
        let from = buffer.iter_at_line(first).map_or(0, |i| i.offset());
        let to = buffer.iter_at_line(last + 1).unwrap_or(buffer.end_iter()).offset();
        let (found, now) = (self.colour("found"), self.colour("found_now"));
        let start = matches.partition_point(|m| m.1 < from);
        for (i, m) in matches.iter().enumerate().skip(start).take_while(|(_, m)| m.0 <= to).take(2000) {
            for area in self.areas(&buffer.iter_at_offset(m.0), &buffer.iter_at_offset(m.1)) {
                round(snapshot, if self.imp().now.get() == Some(i) { &now } else { &found }, &area, 3.0);
            }
        }
    }

    fn draw_pair(&self, snapshot: &gtk::Snapshot) {
        let Some((a, b)) = self.imp().pair.get() else { return };
        let ground = self.colour("picked");
        for at in [a, b] {
            round(snapshot, &ground, &self.iter_location(&self.buffer().iter_at_offset(at)), 3.0);
        }
    }

    pub fn set_pair(&self, pair: Option<(i32, i32)>) {
        self.imp().pair.set(pair);
    }

    /// The values to hide between two lines: line, and characters from and to.
    fn secrets(&self, first: i32, last: i32) -> Vec<(i32, i32, i32)> {
        let hide = self.imp().hide.get();
        if hide == Hide::Nothing {
            return vec![];
        }
        let buffer = self.buffer();
        let mut finder = Finder::new(hide);
        let mut out = vec![];
        let mut at = buffer.iter_at_line((first - ABOVE).max(0)).unwrap_or(buffer.start_iter());
        while at.line() <= last {
            let mut end = at;
            if !end.ends_line() {
                end.forward_to_line_end();
            }
            let text = at.text(&end);
            for r in finder.next(&text).into_iter().filter(|_| at.line() >= first) {
                out.push((at.line(), text[..r.start].chars().count() as i32, text[..r.end].chars().count() as i32));
            }
            if !at.forward_line() {
                break;
            }
        }
        out
    }

    /// Whether the text between two places touches a value that is covered now.
    pub fn is_covered(&self, line: i32) -> bool {
        self.imp().covers.borrow().iter().any(|c| c.line == line && !c.shown)
    }

    fn shown_tag(&self) -> gtk::TextTag {
        let table = self.buffer().tag_table();
        table.lookup("shown").unwrap_or_else(|| {
            let tag = gtk::TextTag::new(Some("shown"));
            table.add(&tag);
            tag
        })
    }

    fn draw_covers(&self, snapshot: &gtk::Snapshot) {
        let (first, last) = self.lines_seen();
        let mut covers = vec![];
        let buffer = self.buffer();
        let secrets = self.secrets(first, last);
        if secrets.is_empty() {
            self.imp().covers.take();
            return;
        }
        let tag = self.shown_tag();
        // The page itself, so that nothing shines through, and a shade on it.
        let (ground, shade, ink) = (self.colour("view_bg_color").with_alpha(1.0), self.colour("cover"), self.colour("ink_soft"));
        let eye = 16;
        for (line, from, to) in secrets {
            let (Some(a), Some(b)) = (buffer.iter_at_line_offset(line, from), buffer.iter_at_line_offset(line, to)) else { continue };
            let shown = self.imp().show_all.get() || buffer.iter_at_line(line).is_some_and(|i| i.has_tag(&tag));
            let areas = self.areas(&a, &b);
            if shown {
                // A way to hide this one again, behind it.
                if !self.imp().show_all.get()
                    && let Some(r) = areas.last()
                {
                    let area = gdk::Rectangle::new(r.x() + r.width() + 6, r.y() + (r.height() - eye) / 2, eye, eye);
                    self.eye(snapshot, true, &area, &ink);
                    covers.push(Cover { line, area, shown });
                }
                continue;
            }
            for (i, area) in areas.into_iter().enumerate() {
                // Behind the value the line is empty, so a short one gets a cover that can be clicked.
                let mut area = area;
                if b.ends_line() {
                    area.set_width(area.width().max(96));
                }
                snapshot.append_color(&ground, &rect(&area));
                let inner = gdk::Rectangle::new(area.x(), area.y() + 1, area.width(), area.height() - 2);
                round(snapshot, &shade, &inner, 5.0);
                if i == 0 && area.width() >= eye + 8 {
                    self.eye(snapshot, false, &gdk::Rectangle::new(area.x() + 6, area.y() + (area.height() - eye) / 2, eye, eye), &ink);
                    let room = (area.width() - eye - 22) / 7;
                    for dot in 0..room.min(8) {
                        round(snapshot, &ink, &gdk::Rectangle::new(area.x() + eye + 14 + dot * 7, area.y() + area.height() / 2 - 2, 4, 4), 2.0);
                    }
                }
                covers.push(Cover { line, area, shown });
            }
        }
        self.imp().covers.replace(covers);
    }

    fn eye(&self, snapshot: &gtk::Snapshot, open: bool, at: &gdk::Rectangle, ink: &gdk::RGBA) {
        let eyes = self.imp().eyes.borrow_mut().get_or_insert_with(|| {
            let theme = gtk::IconTheme::for_display(&self.display());
            ["view-reveal-symbolic", "view-conceal-symbolic"].map(|name| theme.lookup_icon(name, &[], 16, self.scale_factor(), gtk::TextDirection::None, gtk::IconLookupFlags::empty()))
        }).clone();
        snapshot.save();
        snapshot.translate(&graphene::Point::new(at.x() as f32, at.y() as f32));
        gtk::prelude::SymbolicPaintableExt::snapshot_symbolic(&eyes[usize::from(open)], snapshot, at.width() as f64, at.height() as f64, &[*ink]);
        snapshot.restore();
    }

    /// The cover, or the mark of a shown value, under a place in the window.
    pub fn cover_at(&self, x: f64, y: f64) -> Option<Cover> {
        let (x, y) = self.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        self.imp().covers.borrow().iter().find(|c| c.area.contains_point(x, y)).copied()
    }

    /// Shows or hides the value on this line. A value of several lines, such as a key, goes as a whole.
    pub fn toggle_value(&self, line: i32) {
        let buffer = self.buffer();
        let tag = self.shown_tag();
        let last = (line + 200).min(buffer.line_count() - 1);
        let all = self.secrets((line - ABOVE).max(0), last);
        let Some(at) = all.iter().position(|s| s.0 == line) else { return };
        let joined = |a: &(i32, i32, i32), b: &(i32, i32, i32)| {
            // The next line of the same value begins where the line does; a new one stands behind its key.
            b.0 == a.0 + 1 && buffer.iter_at_line(b.0).is_some_and(|i| { let mut end = i; end.set_line_offset(b.1); i.text(&end).trim().is_empty() })
        };
        let mut from = at;
        while from > 0 && joined(&all[from - 1], &all[from]) {
            from -= 1;
        }
        let mut to = all.iter().rposition(|s| s.0 == line).unwrap_or(at);
        while to + 1 < all.len() && joined(&all[to], &all[to + 1]) {
            to += 1;
        }
        let start = buffer.iter_at_line(all[from].0).unwrap_or(buffer.start_iter());
        let mut end = buffer.iter_at_line(all[to].0).unwrap_or(buffer.end_iter());
        end.forward_line();
        if buffer.iter_at_line(line).is_some_and(|i| i.has_tag(&tag)) { buffer.remove_tag(&tag, &start, &end) } else { buffer.apply_tag(&tag, &start, &end) }
        self.queue_draw();
    }

    /// What is changed can be seen, or a slip of the hand would spoil a password unnoticed.
    pub fn typed_in(&self, line: i32, column: i32) {
        if self.hide() != Hide::Nothing && (!self.is_covered(line) || self.secrets(line, line).iter().any(|s| (s.1..=s.2).contains(&column))) {
            let buffer = self.buffer();
            let start = buffer.iter_at_line(line).unwrap_or(buffer.start_iter());
            let mut end = start;
            end.forward_line();
            buffer.apply_tag(&self.shown_tag(), &start, &end);
        }
    }

    pub fn set_hide(&self, hide: Hide) {
        self.imp().hide.set(hide);
        self.queue_draw();
    }

    pub fn hide(&self) -> Hide {
        self.imp().hide.get()
    }

    pub fn show_all(&self, on: bool) {
        self.imp().show_all.set(on);
        let buffer = self.buffer();
        buffer.remove_tag(&self.shown_tag(), &buffer.start_iter(), &buffer.end_iter());
        self.queue_draw();
    }

    pub fn set_matches(&self, all: Vec<(i32, i32)>) {
        self.imp().now.set(None);
        self.imp().matches.replace(all);
        self.queue_draw();
    }

    pub fn matches(&self) -> std::cell::RefMut<'_, Vec<(i32, i32)>> {
        self.imp().matches.borrow_mut()
    }

    pub fn now(&self) -> Option<usize> {
        self.imp().now.get()
    }

    pub fn set_now(&self, now: Option<usize>) {
        self.imp().now.set(now);
        self.queue_draw();
    }
}

mod numbers {
    use super::*;

    #[derive(Default)]
    pub struct Numbers {
        pub view: glib::WeakRef<super::Sheet>,
        pub digits: Cell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Numbers {
        const NAME: &'static str = "ObsidraNumbers";
        type Type = super::Numbers;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for Numbers {}
    impl WidgetImpl for Numbers {
        fn measure(&self, way: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            if way == gtk::Orientation::Vertical {
                return (0, 0, -1, -1);
            }
            let layout = self.obj().create_pango_layout(Some(&"0".repeat(self.digits.get().max(3))));
            let wide = layout.pixel_size().0 + 26;
            (wide, wide, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (Some(view), widget) = (self.view.upgrade(), self.obj()) else { return };
            let seen = view.visible_rect();
            let cursor = view.buffer().iter_at_offset(view.buffer().cursor_position()).line();
            let (soft, strong) = (view.colour("number"), view.colour("ink_soft"));
            let layout = widget.create_pango_layout(None);
            layout.set_alignment(pango::Alignment::Right);
            layout.set_width((widget.width() - 14) * pango::SCALE);
            let (mut at, _) = view.line_at_y(seen.y());
            loop {
                let (y, _) = view.line_yrange(&at);
                if y > seen.y() + seen.height() {
                    break;
                }
                layout.set_text(&(at.line() + 1).to_string());
                snapshot.save();
                snapshot.translate(&graphene::Point::new(0.0, view.buffer_to_window_coords(gtk::TextWindowType::Left, 0, y).1 as f32));
                snapshot.append_layout(&layout, if at.line() == cursor { &strong } else { &soft });
                snapshot.restore();
                // It says false for the last line as well when that one is empty.
                let line = at.line();
                at.forward_line();
                if at.line() == line {
                    break;
                }
            }
        }
    }
}

glib::wrapper! {
    /// The numbers of the lines.
    pub struct Numbers(ObjectSubclass<numbers::Numbers>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Numbers {
    pub fn new(view: &Sheet) -> Self {
        let widget: Self = glib::Object::builder().property("css-classes", ["numbers", "monospace"].to_value()).build();
        widget.imp().view.set(Some(view));
        widget
    }

    /// Wide enough for this many lines.
    pub fn count(&self, lines: i32) {
        if self.imp().digits.replace(lines.to_string().len()) != lines.to_string().len() {
            self.queue_resize();
        }
        self.queue_draw();
    }
}
