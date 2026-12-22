//! A table of text cells.

use gtk::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::table::is_number;
use std::rc::Rc;

pub const ROWS: usize = 2000;
pub const COLUMNS: usize = 40;

pub fn widget(mut rows: Vec<Vec<String>>) -> gtk::Widget {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    // A first line of words over the rest is a heading; one with numbers in it is already data.
    let titled = rows.len() > 1 && rows[0].iter().all(|c| !is_number(c)) && rows[0].iter().any(|c| !c.trim().is_empty());
    let titles = if titled { rows.remove(0) } else { vec![] };
    let numbers: Vec<bool> = (0..columns).map(|i| {
        let mut cells = rows.iter().take(50).filter_map(|r| r.get(i)).filter(|c| !c.trim().is_empty()).peekable();
        cells.peek().is_some() && cells.all(|c| is_number(c))
    }).collect();
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    store.extend_from_slice(&rows.into_iter().map(|r| glib::BoxedAnyObject::new(Rc::new(r))).collect::<Vec<_>>());
    let view = gtk::ColumnView::builder().model(&gtk::NoSelection::new(Some(store))).show_column_separators(true).show_row_separators(true).css_classes(["cells"]).build();
    view.update_property(&[gtk::accessible::Property::Label("Table")]);
    for (i, &number) in numbers.iter().enumerate() {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, item| {
            let label = gtk::Label::builder().xalign(if number { 1.0 } else { 0.0 }).ellipsize(pango::EllipsizeMode::End).max_width_chars(36).build();
            item.downcast_ref::<gtk::ListItem>().expect("a list item").set_child(Some(&label));
        });
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            let (Some(row), Some(label)) = (item.item().and_downcast::<glib::BoxedAnyObject>(), item.child().and_downcast::<gtk::Label>()) else { return };
            let row = row.borrow::<Rc<Vec<String>>>().clone();
            let text = row.get(i).map_or("", String::as_str);
            label.set_label(&text.replace('\n', " "));
            label.set_tooltip_text(Some(text).filter(|t| t.chars().count() > 36));
        });
        let title = titles.get(i).filter(|t| !t.trim().is_empty()).cloned().unwrap_or_else(|| if titled { String::new() } else { letter(i) });
        view.append_column(&gtk::ColumnViewColumn::builder().title(title).factory(&factory).resizable(true).build());
    }
    // Takes the room that is left, so that numbers stay near their neighbours.
    view.append_column(&gtk::ColumnViewColumn::builder().factory(&gtk::SignalListItemFactory::new()).expand(true).build());
    gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build().upcast()
}

/// A, B, … Z, AA, as spreadsheets count.
fn letter(i: usize) -> String {
    let last = (b'A' + (i % 26) as u8) as char;
    if i < 26 { last.into() } else { format!("{}{last}", letter(i / 26 - 1)) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn letters() {
        assert_eq!([0, 25, 26, 27, 52].map(super::letter), ["A", "Z", "AA", "AB", "BA"]);
    }
}
