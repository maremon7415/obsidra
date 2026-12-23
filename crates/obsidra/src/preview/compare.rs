//! Two files beside each other: texts with their differences marked, pictures under one slider,
//! and for anything else whether the bytes are the same.

use obsidra_core::{t, tn};
use super::{Turn, read};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::diff::{self, Row};
use obsidra_core::{Cancel, Entry, format};
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::rc::Rc;

/// More than this is compared as bytes only.
const TEXT: u64 = 4 << 20;
/// Equal lines kept around each difference.
const AROUND: usize = 3;
const LINE: usize = 600;

pub enum Both {
    Texts { a: Vec<String>, b: Vec<String>, rows: Vec<Row> },
    Pictures(gdk::Texture, gdk::Texture),
    /// A sentence, and whether it is good news.
    Told(String, bool),
}

/// Reads both on a worker thread. The second value goes under them.
pub fn compare(a: &Entry, b: &Entry, cancel: &Cancel) -> (Both, Vec<String>) {
    let same = same_bytes(a, b, cancel);
    let Ok(same) = same else { return (Both::Told(t!("One of these files can't be read. You may not have permission.").into(), false), vec![]) };
    if same {
        return (Both::Told(t!("These two files are the same, byte for byte").into(), true), vec![format::size(a.size)]);
    }
    if let (Some(one), Some(two)) = (read::still(a), read::still(b)) {
        let size = |t: &gdk::Texture| format!("{} \u{d7} {}", t.width(), t.height());
        let facts = vec![size(&one), size(&two)];
        return (Both::Pictures(one, two), facts);
    }
    if let (Some(one), Some(two)) = (lines(a), lines(b)) {
        let rows = diff::lines(&one, &two);
        let count = |wanted: fn(&Row) -> bool| rows.iter().filter(|r| wanted(r)).count();
        let (changed, gone, new) = (count(|r| matches!(r, Row::Changed(..))), count(|r| matches!(r, Row::Gone(_))), count(|r| matches!(r, Row::New(_))));
        let mut facts = vec![];
        if changed + gone + new == 0 {
            facts.push(t!("Only the line endings differ").into());
        }
        if changed > 0 {
            facts.push(tn!("{n} line changed", "{n} lines changed", n = changed));
        }
        if gone > 0 {
            facts.push(tn!("{n} line only on the left", "{n} lines only on the left", n = gone));
        }
        if new > 0 {
            facts.push(tn!("{n} line only on the right", "{n} lines only on the right", n = new));
        }
        return (Both::Texts { a: one, b: two, rows }, facts);
    }
    let text = if a.size == b.size { t!("These two files have the same size, but not the same contents") } else { t!("These two files are different") };
    (Both::Told(text.into(), false), vec![format::size(a.size), format::size(b.size)])
}

fn same_bytes(a: &Entry, b: &Entry, cancel: &Cancel) -> std::io::Result<bool> {
    let (mut one, mut two) = (std::fs::File::open(a.path())?, std::fs::File::open(b.path())?);
    if one.metadata()?.len() != two.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0; 1 << 18], vec![0; 1 << 18]);
    while !cancel.is_cancelled() {
        let n = one.read(&mut x)?;
        if n == 0 {
            return Ok(true);
        }
        match two.read_exact(&mut y[..n]) {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            other => other?,
        }
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
    Ok(false)
}

fn lines(entry: &Entry) -> Option<Vec<String>> {
    if entry.size > TEXT {
        return None;
    }
    let mut bytes = vec![];
    std::fs::File::open(entry.path()).ok()?.take(TEXT).read_to_end(&mut bytes).ok()?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).lines().map(Into::into).collect())
}

/// What is on screen: a line of the comparison, or equal lines folded away.
#[derive(Clone, Copy)]
enum Item {
    Row(usize),
    Fold(usize, usize),
}

fn fold(rows: &[Row]) -> Vec<Item> {
    let mut out = vec![];
    let mut at = 0;
    while at < rows.len() {
        let same = rows[at..].iter().take_while(|r| matches!(r, Row::Same(..))).count();
        let (from, to) = (at, at + same);
        // Nothing to keep near before the first difference and after the last.
        let (head, tail) = (if from == 0 { 0 } else { AROUND }, if to == rows.len() { 0 } else { AROUND });
        if same > head + tail + 3 {
            out.extend((from..from + head).map(Item::Row));
            out.push(Item::Fold(from + head, to - tail));
            out.extend((to - tail..to).map(Item::Row));
        } else {
            out.extend((from..to).map(Item::Row));
        }
        at = to;
        while at < rows.len() && !matches!(rows[at], Row::Same(..)) {
            out.push(Item::Row(at));
            at += 1;
        }
    }
    out
}

/// The widget, and what the arrows of the window's head do.
pub fn widget(both: Both, names: [&str; 2]) -> (gtk::Widget, Option<Turn>) {
    match both {
        Both::Told(text, good) => {
            let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).valign(gtk::Align::Center).halign(gtk::Align::Center).css_classes(["nothing"]).build();
            column.append(&gtk::Image::builder().icon_name(if good { "object-select-symbolic" } else { "view-dual-symbolic" }).pixel_size(56).css_classes([if good { "ops-good" } else { "soft" }]).build());
            column.append(&gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).max_width_chars(40).build());
            (column.upcast(), None)
        }
        Both::Pictures(a, b) => {
            let slider = Slider::new(a, b);
            let over = gtk::Overlay::builder().child(&slider).build();
            for (name, side) in names.into_iter().zip([gtk::Align::Start, gtk::Align::End]) {
                over.add_overlay(&gtk::Label::builder().label(name).halign(side).valign(gtk::Align::Start).ellipsize(pango::EllipsizeMode::Middle).max_width_chars(28).css_classes(["tab-name"]).can_target(false).build());
            }
            let turn = glib::clone!(#[weak] slider, move |by: i32| slider.move_to(slider.imp().at.get() + by as f64 * 0.05));
            (over.upcast(), Some(Rc::new(turn)))
        }
        Both::Texts { a, b, rows } => texts(a, b, rows, names),
    }
}

fn texts(a: Vec<String>, b: Vec<String>, rows: Vec<Row>, names: [&str; 2]) -> (gtk::Widget, Option<Turn>) {
    let items = fold(&rows);
    let boxed = |i: &Item| glib::BoxedAnyObject::new(*i);
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    store.extend_from_slice(&items.iter().map(boxed).collect::<Vec<_>>());
    let digits = a.len().max(b.len()).to_string().len() as i32;
    let texts = Rc::new((a, b, rows));
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let line = gtk::Box::builder().homogeneous(true).css_classes(["diff-line"]).build();
        for _ in 0..2 {
            let half = gtk::Box::builder().spacing(10).css_classes(["diff-half"]).build();
            half.append(&gtk::Label::builder().width_chars(digits).xalign(1.0).yalign(0.0).css_classes(["soft", "numeric"]).build());
            half.append(&gtk::Label::builder().xalign(0.0).yalign(0.0).hexpand(true).wrap(true).wrap_mode(pango::WrapMode::WordChar).build());
            line.append(&half);
        }
        let folded = gtk::Label::builder().css_classes(["soft", "diff-fold"]).build();
        let both = gtk::Box::new(gtk::Orientation::Vertical, 0);
        both.append(&line);
        both.append(&folded);
        item.downcast_ref::<gtk::ListItem>().expect("a list item").set_child(Some(&both));
    });
    factory.connect_bind(glib::clone!(#[strong] texts, move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
        let (Some(what), Some(both)) = (item.item().and_downcast::<glib::BoxedAnyObject>(), item.child()) else { return };
        let (Some(line), Some(folded)) = (both.first_child(), both.last_child().and_downcast::<gtk::Label>()) else { return };
        let what = *what.borrow::<Item>();
        line.set_visible(matches!(what, Item::Row(_)));
        folded.set_visible(matches!(what, Item::Fold(..)));
        item.set_activatable(matches!(what, Item::Fold(..)));
        let (a, b, rows) = &*texts;
        let row = match what {
            Item::Fold(from, to) => {
                let text = tn!("{n} equal line, select to show", "{n} equal lines, select to show", n = to - from);
                folded.set_label(&text);
                item.set_accessible_label(&text);
                return;
            }
            Item::Row(i) => rows[i],
        };
        let (left, right, class) = match row {
            Row::Same(x, y) => (Some(x), Some(y), None),
            Row::Gone(x) => (Some(x), None, Some(["gone", "none"])),
            Row::New(y) => (None, Some(y), Some(["none", "new"])),
            Row::Changed(x, y) => (Some(x), Some(y), Some(["gone", "new"])),
        };
        let marks = if let Row::Changed(x, y) = row { Some(diff::within(&a[x], &b[y])) } else { None };
        let mut half = line.first_child();
        for (i, (text, at)) in [(a, left), (b, right)].into_iter().enumerate() {
            let Some(side) = half.take() else { return };
            half = side.next_sibling();
            for c in ["gone", "new", "none"] {
                side.remove_css_class(c);
            }
            if let Some(c) = class {
                side.add_css_class(c[i]);
            }
            let (Some(number), Some(words)) = (side.first_child().and_downcast::<gtk::Label>(), side.last_child().and_downcast::<gtk::Label>()) else { return };
            number.set_label(&at.map_or(String::new(), |n| (n + 1).to_string()));
            let shown: String = at.map_or(String::new(), |n| text[n].chars().take(LINE).collect());
            let list = pango::AttrList::new();
            if let Some(marks) = marks {
                let (from, to) = if i == 0 { marks.0 } else { marks.1 };
                let byte = |c: usize| shown.char_indices().nth(c).map_or(shown.len(), |(b, _)| b) as u32;
                // Lines with nothing in common need no second mark.
                if from > 0 || to < shown.chars().count() {
                    let mut thick = pango::AttrInt::new_weight(pango::Weight::Bold);
                    thick.set_start_index(byte(from));
                    thick.set_end_index(byte(to));
                    let mut line = pango::AttrInt::new_underline(pango::Underline::Single);
                    line.set_start_index(byte(from));
                    line.set_end_index(byte(to));
                    list.insert(thick);
                    list.insert(line);
                }
            }
            words.set_attributes(Some(&list));
            words.set_label(&shown);
        }
        let say = |n: Option<usize>, t: &[String]| n.map_or("nothing".to_owned(), |n| t[n].clone());
        item.set_accessible_label(&match row {
            Row::Same(x, _) => t!("Same: {value}", value = say(Some(x), a)),
            _ => t!("Left: {left}. Right: {right}", left = say(left, a), right = say(right, b)),
        });
    }));
    let list = gtk::ListView::builder().model(&gtk::NoSelection::new(Some(store.clone()))).factory(&factory).single_click_activate(true).css_classes(["diff", "monospace"]).build();
    list.update_property(&[gtk::accessible::Property::Label(t!("Differences"))]);
    list.connect_activate(glib::clone!(#[weak] store, move |_, at| {
        let what = store.item(at).and_downcast::<glib::BoxedAnyObject>().map(|o| *o.borrow::<Item>());
        if let Some(Item::Fold(from, to)) = what {
            let lines: Vec<_> = (from..to).map(|i| glib::BoxedAnyObject::new(Item::Row(i))).collect();
            store.splice(at, 1, &lines);
        }
    }));
    let head = gtk::Box::builder().homogeneous(true).css_classes(["diff-head"]).build();
    for name in names {
        head.append(&gtk::Label::builder().label(name).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).css_classes(["heading"]).build());
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&head);
    column.append(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).hexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build());
    let now = Cell::new(-1i64);
    let turn = glib::clone!(#[weak] store, #[weak] list, move |by: i32| {
        let (_, _, rows) = &*texts;
        let differs = |i: i64| {
            let what = store.item(i as u32).and_downcast::<glib::BoxedAnyObject>().map(|o| *o.borrow::<Item>());
            matches!(what, Some(Item::Row(r)) if !matches!(rows[r], Row::Same(..)))
        };
        let step = by.signum() as i64;
        let mut i = now.get() + step;
        // To the first line of the next group of them.
        while (0..store.n_items() as i64).contains(&i) {
            if differs(i) && !differs(i - 1) && i != now.get() {
                now.set(i);
                // A little of what comes before gives it context.
                let info = gtk::ScrollInfo::new();
                info.set_enable_vertical(true);
                list.scroll_to((i - 2).max(0) as u32, gtk::ListScrollFlags::NONE, Some(info.clone()));
                list.scroll_to((i + 6).min(store.n_items() as i64 - 1) as u32, gtk::ListScrollFlags::NONE, Some(info));
                return;
            }
            i += step;
        }
    });
    (column.upcast(), Some(Rc::new(turn)))
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Slider {
        pub pictures: RefCell<Option<(gdk::Texture, gdk::Texture)>>,
        /// Where the edge between them is, from 0 to 1.
        pub at: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Slider {
        const NAME: &'static str = "ObsidraCompare";
        type Type = super::Slider;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Slider);
        }
    }

    impl ObjectImpl for Slider {}
    impl WidgetImpl for Slider {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (80, 320, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let Some((a, b)) = &*self.pictures.borrow() else { return };
            let frame = widget.frame();
            let edge = frame.x() + frame.width() * self.at.get() as f32;
            let (left, width) = (edge - frame.x(), frame.width());
            for (texture, clip) in [(a, graphene::Rect::new(frame.x(), frame.y(), left, frame.height())), (b, graphene::Rect::new(edge, frame.y(), width - left, frame.height()))] {
                // Both fill the same frame's height or width, each in its own shape.
                let k = (frame.width() / texture.width() as f32).min(frame.height() / texture.height() as f32);
                let (w, h) = (texture.width() as f32 * k, texture.height() as f32 * k);
                snapshot.push_clip(&clip);
                snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Trilinear, &graphene::Rect::new(frame.x() + (frame.width() - w) / 2.0, frame.y() + (frame.height() - h) / 2.0, w, h));
                snapshot.pop();
            }
            let white = gdk::RGBA::WHITE;
            let shade = gdk::RGBA::new(0.0, 0.0, 0.0, 0.35);
            snapshot.append_color(&shade, &graphene::Rect::new(edge - 2.0, frame.y(), 4.0, frame.height()));
            snapshot.append_color(&white, &graphene::Rect::new(edge - 1.0, frame.y(), 2.0, frame.height()));
            let (r, mid) = (17.0, frame.y() + frame.height() / 2.0);
            let knob = gsk::RoundedRect::from_rect(graphene::Rect::new(edge - r, mid - r, 2.0 * r, 2.0 * r), r);
            snapshot.append_outset_shadow(&knob, &shade, 0.0, 1.0, 0.0, 6.0);
            snapshot.push_rounded_clip(&knob);
            snapshot.append_color(&white, knob.bounds());
            snapshot.pop();
            let arrows = gsk::PathBuilder::new();
            for side in [-1.0, 1.0] {
                arrows.move_to(edge + side * 4.5, mid - 5.0);
                arrows.line_to(edge + side * 9.5, mid);
                arrows.line_to(edge + side * 4.5, mid + 5.0);
            }
            let stroke = gsk::Stroke::new(2.0);
            stroke.set_line_cap(gsk::LineCap::Round);
            stroke.set_line_join(gsk::LineJoin::Round);
            snapshot.append_stroke(&arrows.to_path(), &stroke, &gdk::RGBA::new(0.1, 0.12, 0.13, 1.0));
        }
    }
}

glib::wrapper! {
    pub struct Slider(ObjectSubclass<imp::Slider>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Slider {
    fn new(a: gdk::Texture, b: gdk::Texture) -> Self {
        let slider: Self = glib::Object::builder().property("hexpand", true).property("vexpand", true).build();
        slider.set_cursor_from_name(Some("ew-resize"));
        slider.imp().pictures.replace(Some((a, b)));
        slider.update_property(&[gtk::accessible::Property::Label(t!("How much of the left picture shows")), gtk::accessible::Property::ValueMin(0.0), gtk::accessible::Property::ValueMax(100.0)]);
        slider.move_to(0.5);
        let drag = gtk::GestureDrag::new();
        let place = |s: &Self, x: f64| {
            let frame = s.frame();
            s.move_to((x - frame.x() as f64) / frame.width().max(1.0) as f64);
        };
        drag.connect_drag_begin(glib::clone!(#[weak] slider, move |_, x, _| place(&slider, x)));
        drag.connect_drag_update(glib::clone!(#[weak] slider, move |d, x, _| if let Some((from, _)) = d.start_point() { place(&slider, from + x) }));
        slider.add_controller(drag);
        slider
    }

    fn move_to(&self, at: f64) {
        let at = at.clamp(0.0, 1.0);
        self.imp().at.set(at);
        self.update_property(&[gtk::accessible::Property::ValueNow((at * 100.0).round())]);
        self.queue_draw();
    }

    /// Where the larger of the two pictures goes.
    fn frame(&self) -> graphene::Rect {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let pictures = self.imp().pictures.borrow();
        let Some((a, b)) = &*pictures else { return graphene::Rect::zero() };
        let (tw, th) = (a.width().max(b.width()) as f32, a.height().max(b.height()) as f32);
        // A very small picture is enlarged a little: this is for looking closely.
        let k = (w / tw).min(h / th).min(4.0);
        graphene::Rect::new((w - tw * k) / 2.0, (h - th * k) / 2.0, tw * k, th * k)
    }
}

/// Whether the two picked files can be compared.
pub fn can(picked: &[std::sync::Arc<Entry>]) -> bool {
    matches!(picked, [a, b] if [a, b].iter().all(|e| e.kind == obsidra_core::Kind::File && !e.broken))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_equal_parts_fold() {
        let mut rows: Vec<Row> = (0..50).map(|i| Row::Same(i, i)).collect();
        rows[20] = Row::Changed(20, 20);
        let items = fold(&rows);
        assert!(matches!(items[0], Item::Fold(0, 17)) && matches!(items[4], Item::Row(20)) && matches!(items[8], Item::Fold(24, 50)));
        let all: usize = items.iter().map(|i| if let Item::Fold(a, b) = i { b - a } else { 1 }).sum();
        assert_eq!(all, 50);
        assert_eq!(fold(&rows[15..25]).len(), 10, "short runs stay");
    }
}
