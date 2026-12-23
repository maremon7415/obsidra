//! Two files beside each other: texts with their differences marked, pictures under one slider,
//! and for anything else whether the bytes are the same.

use obsidra_core::{t, tn};
use super::{Turn, read};
use adw::prelude::*;
use crate::viewer::picture::load::Loaded;
use crate::viewer::picture::pair;
use gtk::{gio, glib, pango};
use obsidra_core::diff::{self, Row};
use obsidra_core::{Cancel, Entry, format};
use std::cell::Cell;
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;

/// More than this is compared as bytes only.
const TEXT: u64 = 4 << 20;
/// Equal lines kept around each difference.
const AROUND: usize = 3;
const LINE: usize = 600;

pub enum Both {
    Texts { a: Vec<String>, b: Vec<String>, rows: Vec<Row> },
    Pictures(Box<[(PathBuf, Loaded); 2]>),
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
        let size = |l: &Loaded, e: &Entry| format!("{} \u{d7} {}, {}", l.size.0, l.size.1, format::size(e.size));
        let facts = vec![size(&one, a), size(&two, b)];
        return (Both::Pictures(Box::new([(a.path(), one), (b.path(), two)])), facts);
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
        Both::Pictures(both) => {
            let (widget, turn) = pair::widget(*both, names);
            (widget, Some(turn))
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
