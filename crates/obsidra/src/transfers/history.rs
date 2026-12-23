//! What was done lately, to go back to any point of it.

use obsidra_core::t;
use super::parts::{label, moment};
use super::{Entered, Stack, turn_back};
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;

struct Line {
    title: String,
    when: i64,
    admin: bool,
    /// How many steps this many entries away is, and in which direction.
    stack: Stack,
    steps: usize,
}

fn lines() -> Vec<Line> {
    let of = |e: &Entered, stack, steps| Line { title: e.undo.label.clone(), when: e.when, admin: e.admin, stack, steps };
    // Undone ones first, the furthest away on top; then what counts now, newest first.
    let mut all: Vec<_> = Stack::Redo.with(|s| s.iter().enumerate().map(|(i, e)| of(e, Stack::Redo, s.len() - i)).collect());
    all.extend(Stack::Undo.with(|s| s.iter().rev().enumerate().map(|(i, e)| of(e, Stack::Undo, i)).collect::<Vec<_>>()));
    all
}

pub fn show(window: &Window) {
    let dialog = adw::Dialog::builder().title(t!("History")).content_width(460).content_height(560).css_classes(["ops-history"]).build();
    let all = lines();
    let page = adw::ToolbarView::new();
    page.add_top_bar(&adw::HeaderBar::new());
    if all.is_empty() {
        page.set_content(Some(&adw::StatusPage::builder().icon_name("obsidra-history-symbolic").title(t!("Nothing to undo yet")).description(t!("What you copy, move, rename or delete is listed here until you quit.")).css_classes(["compact"]).margin_start(24).margin_end(24).build()));
    } else {
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["ops-timeline"]).build();
        for (at, line) in all.iter().enumerate() {
            let now = line.stack == Stack::Undo && line.steps == 0;
            list.append(&row(line, now, at + 1 == all.len()));
        }
        // Before the first one: everything undone.
        let undoable = all.iter().filter(|l| l.stack == Stack::Undo).count();
        let start = Line { title: t!("Before all of this").into(), when: 0, admin: false, stack: Stack::Undo, steps: undoable };
        list.append(&row(&start, undoable == 0, true));
        let targets: Vec<_> = all.iter().chain([&start]).map(|l| (l.stack, l.steps)).collect();
        list.connect_row_activated(glib::clone!(#[weak] window, #[weak] dialog, move |_, row| {
            let (stack, steps) = targets[row.index() as usize];
            dialog.close();
            if steps > 0 {
                turn_back(&window, stack, None, steps - 1);
            }
        }));
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
        inside.append(&gtk::Label::builder().label(t!("Click a line to go back or forward to that point.")).wrap(true).xalign(0.0).css_classes(["soft", "ops-hint"]).build());
        inside.append(&list);
        page.set_content(Some(&gtk::ScrolledWindow::builder().child(&inside).hscrollbar_policy(gtk::PolicyType::Never).build()));
    }
    dialog.set_child(Some(&page));
    dialog.present(Some(window));
}

fn row(line: &Line, now: bool, last: bool) -> gtk::ListBoxRow {
    let undone = line.stack == Stack::Redo;
    let face = gtk::Box::builder().spacing(12).build();
    let rail = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["ops-rail"]).build();
    rail.append(&gtk::Box::builder().css_classes(["ops-dot"]).halign(gtk::Align::Center).build());
    if !last {
        rail.append(&gtk::Box::builder().css_classes(["ops-thread"]).halign(gtk::Align::Center).vexpand(true).build());
    }
    face.append(&rail);
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).css_classes(["ops-event"]).build();
    let title = label(&line.title, &[]);
    title.set_tooltip_text(Some(&line.title));
    text.append(&title);
    let under = match (undone, line.admin) {
        _ if line.when == 0 => String::new(),
        (false, false) => moment(line.when),
        (false, true) => t!("{when}, as administrator", when = moment(line.when)),
        (true, false) => t!("{when}, undone", when = moment(line.when)),
        (true, true) => t!("{when}, as administrator, undone", when = moment(line.when)),
    };
    if !under.is_empty() {
        text.append(&label(&under, &["soft", "caption"]));
    }
    face.append(&text);
    if now {
        face.append(&gtk::Label::builder().label(t!("Now")).css_classes(["ops-badge"]).valign(gtk::Align::Center).build());
    }
    let row = gtk::ListBoxRow::builder().child(&face).build();
    if now {
        row.add_css_class("now");
    } else if undone {
        row.add_css_class("undone");
    }
    row
}
