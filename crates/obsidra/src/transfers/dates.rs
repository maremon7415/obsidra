//! Changing when files were modified and last opened, with the result in view before it happens.

use obsidra_core::{lang::tr, mark, t};
use super::parts::label;
use super::{start, what};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::format;
use obsidra_core::ops::info::When;
use obsidra_core::ops::{self, Request};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

/// Files whose new dates are shown.
const SHOWN: usize = 3;
const UNITS: [(&str, i64); 4] = [(mark!("minutes"), 60), (mark!("hours"), 3600), (mark!("days"), 86400), (mark!("weeks"), 7 * 86400)];

struct Form {
    modified: gtk::CheckButton,
    opened: gtk::CheckButton,
    way: gtk::Stack,
    time: gtk::Entry,
    /// "Now" means the moment the button is pressed.
    now: Cell<bool>,
    amount: gtk::SpinButton,
    unit: gtk::DropDown,
    earlier: gtk::DropDown,
}

impl Form {
    /// None: what is written there is no date.
    fn when(&self) -> Option<When> {
        if self.way.visible_child_name().is_some_and(|n| n == "shift") {
            let span = self.amount.value() as i64 * UNITS[self.unit.selected().min(3) as usize].1;
            return Some(When::Shift(if self.earlier.selected() == 1 { -span } else { span }));
        }
        if self.now.get() { Some(When::At(glib::real_time() / 1_000_000)) } else { format::parse_stamp(&self.time.text()).map(When::At) }
    }

    fn set(&self, seconds: i64) {
        self.time.set_text(&format::stamp(seconds));
    }
}

pub fn show(window: &Window, on: &gtk::Widget, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    glib::spawn_future_local(glib::clone!(#[weak] window, #[weak] on, async move {
        let first = paths.iter().take(SHOWN).cloned().collect::<Vec<_>>();
        let read = gio::spawn_blocking(move || {
            use std::os::unix::fs::MetadataExt;
            first.iter().filter_map(|p| std::fs::metadata(p).ok().map(|m| (ops::name_of(p).to_string_lossy().into_owned(), m.mtime(), m.atime()))).collect::<Vec<_>>()
        }).await.unwrap_or_default();
        if read.is_empty() {
            return window.toast(&t!("{what} is no longer there", what = what(&paths)));
        }
        build(&window, &on, paths, read);
    }));
}

fn build(window: &Window, on: &gtk::Widget, paths: Vec<PathBuf>, files: Vec<(String, i64, i64)>) {
    let row = |spacing| gtk::Box::new(gtk::Orientation::Horizontal, spacing);
    let form = Rc::new(Form {
        modified: gtk::CheckButton::builder().label(t!("Modified")).active(true).build(),
        opened: gtk::CheckButton::with_label(t!("Last opened")),
        way: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).build(),
        time: gtk::Entry::builder().hexpand(true).activates_default(true).placeholder_text("2026-05-31 14:05:00").build(),
        now: Cell::new(false),
        amount: gtk::SpinButton::with_range(1.0, 100_000.0, 1.0),
        unit: gtk::DropDown::from_strings(&UNITS.map(|u| tr(u.0))),
        earlier: gtk::DropDown::from_strings(&["later", "earlier"]),
    });
    form.unit.set_selected(1);
    form.time.update_property(&[gtk::accessible::Property::Label(t!("Date and time"))]);
    form.amount.update_property(&[gtk::accessible::Property::Label(t!("How far"))]);
    form.unit.update_property(&[gtk::accessible::Property::Label(t!("Unit"))]);
    form.earlier.update_property(&[gtk::accessible::Property::Label(t!("Direction"))]);
    form.set(files[0].1);

    let which = row(18);
    which.append(&form.modified);
    which.append(&form.opened);

    let exact = row(8);
    let calendar = gtk::Calendar::new();
    // GTK leaves its arrows without a name.
    let arrows = calendar.first_child().into_iter().flat_map(|head| std::iter::successors(head.first_child(), |w| w.next_sibling())).filter_map(|w| w.downcast::<gtk::Button>().ok());
    for (arrow, name) in arrows.zip([t!("Month before"), t!("Next month"), t!("Year before"), t!("Next year")]) {
        arrow.set_tooltip_text(Some(name));
        arrow.update_property(&[gtk::accessible::Property::Label(name)]);
    }
    let popover = gtk::Popover::builder().child(&calendar).build();
    let pick = gtk::MenuButton::builder().icon_name("obsidra-calendar-symbolic").tooltip_text(t!("Choose a day")).popover(&popover).build();
    pick.update_property(&[gtk::accessible::Property::Label(t!("Choose a day"))]);
    let now = gtk::Button::with_label(t!("Now"));
    exact.append(&form.time);
    exact.append(&pick);
    exact.append(&now);
    form.way.add_titled(&exact, Some("exact"), t!("Set a time"));
    let shift = row(8);
    shift.append(&form.amount);
    shift.append(&form.unit);
    shift.append(&form.earlier);
    form.way.add_titled(&shift, Some("shift"), t!("Move by"));

    let preview = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["ops-slab", "ops-dates"]).build();
    let status = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft"]).build();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["ops-bulk"]).build();
    body.append(&which);
    body.append(&gtk::StackSwitcher::builder().stack(&form.way).halign(gtk::Align::Start).build());
    body.append(&form.way);
    body.append(&preview);
    body.append(&status);

    let apply = gtk::Button::builder().label(t!("Change")).css_classes(["suggested-action"]).build();
    let cancel = gtk::Button::with_label(t!("Cancel"));
    let header = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
    header.pack_start(&cancel);
    header.pack_end(&apply);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&header);
    let title = if paths.len() == 1 { t!("Change dates").to_owned() } else { t!("Change dates of {what}", what = what(&paths)) };
    let dialog = adw::Dialog::builder().title(title).content_width(560).child(&page).default_widget(&apply).focus_widget(&form.time).build();
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));

    let more = paths.len() - files.len();
    let refresh = Rc::new(glib::clone!(#[weak] form, #[weak] preview, #[weak] status, #[weak] apply, move || {
        let when = form.when();
        let (modified, opened) = (form.modified.is_active(), form.opened.is_active());
        if when.is_some() { form.time.remove_css_class("error") } else { form.time.add_css_class("error") }
        apply.set_sensitive(when.is_some() && (modified || opened));
        status.set_label(match () {
            _ if when.is_none() => t!("Write the time like 2026-05-31 14:05"),
            _ if !modified && !opened => t!("Choose which date to change"),
            _ => "",
        });
        status.set_visible(!status.label().is_empty());
        while let Some(old) = preview.first_child() {
            preview.remove(&old);
        }
        for (name, mtime, atime) in &files {
            let one = gtk::Box::new(gtk::Orientation::Vertical, 2);
            one.append(&label(name, &["heading"]));
            for (on, title, old) in [(modified, t!("Modified"), *mtime), (opened, t!("Last opened"), *atime)] {
                if let (true, Some(when)) = (on, when) {
                    let line = row(8);
                    line.append(&label(title, &["soft"]));
                    line.append(&label(&format::stamp(old), &["soft"]));
                    line.append(&gtk::Image::from_icon_name("go-next-symbolic"));
                    line.append(&label(&format::stamp(when.on(old)), &[]));
                    one.append(&line);
                }
            }
            preview.append(&one);
        }
        if more > 0 {
            preview.append(&label(&t!("and {more} more", more), &["soft", "caption"]));
        }
    }));
    for check in [&form.modified, &form.opened] {
        check.connect_toggled(glib::clone!(#[strong] refresh, move |_| refresh()));
    }
    form.time.connect_changed(glib::clone!(#[weak] form, #[strong] refresh, move |_| {
        form.now.set(false);
        refresh();
    }));
    form.amount.connect_value_changed(glib::clone!(#[strong] refresh, move |_| refresh()));
    for list in [&form.unit, &form.earlier] {
        list.connect_selected_notify(glib::clone!(#[strong] refresh, move |_| refresh()));
    }
    form.way.connect_visible_child_notify(glib::clone!(#[strong] refresh, move |_| refresh()));
    now.connect_clicked(glib::clone!(#[weak] form, #[strong] refresh, move |_| {
        form.set(glib::real_time() / 1_000_000);
        form.now.set(true);
        refresh();
    }));
    popover.connect_show(glib::clone!(#[weak] form, #[weak] calendar, move |_| {
        if let Some(day) = format::parse_stamp(&form.time.text()).and_then(|t| glib::DateTime::from_unix_local(t).ok()) {
            calendar.select_day(&day);
        }
    }));
    calendar.connect_day_selected(glib::clone!(#[weak] form, move |c| {
        // Only the day: the time of day stays.
        let text = form.time.text();
        let clock = text.split_once(' ').map_or("12:00:00", |t| t.1);
        let day = c.date();
        let new = format!("{:04}-{:02}-{:02} {clock}", day.year(), day.month(), day.day_of_month());
        if new != text {
            form.time.set_text(&new);
        }
    }));
    refresh();
    let paths = RefCell::new(paths);
    apply.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, #[strong] form, move |_| {
        let Some(when) = form.when() else { return };
        let only = |on: &gtk::CheckButton| on.is_active().then_some(when);
        let request = Request::Dates { paths: paths.take(), modified: only(&form.modified), opened: only(&form.opened) };
        dialog.close();
        start(&window, request);
    }));
    dialog.present(Some(on));
}
