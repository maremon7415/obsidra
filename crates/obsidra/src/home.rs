//! The start page: the user's folders, what they worked on last, and their drives.

use obsidra_core::{t, tn};
use crate::icons;
use crate::places;
use crate::preview::open_file;
use crate::session;
use crate::settings;
use crate::ui::{self, Meter};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::{Entry, Location, format, recent};
use std::path::{Path, PathBuf};

const FILES: usize = 14;

pub struct Home {
    pub widget: gtk::ScrolledWindow,
}

fn text(label: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().label(label).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes(classes.to_vec()).build()
}

fn window_of(widget: &impl IsA<gtk::Widget>) -> Option<Window> {
    widget.root().and_downcast()
}

impl Home {
    pub fn new() -> Self {
        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["home"]).build();
        page.append(&folders());

        // Two columns when there is room; the drives go under the files when there isn't.
        let halves = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).min_children_per_line(1).max_children_per_line(2).column_spacing(36).row_spacing(24).homogeneous(false).css_classes(["home-halves"]).build();
        halves.set_focusable(false);
        for column in [files(), rest()] {
            halves.append(&gtk::FlowBoxChild::builder().child(&column).focusable(false).valign(gtk::Align::Start).build());
        }
        page.append(&halves);
        let clamp = adw::Clamp::builder().maximum_size(1040).tightening_threshold(900).child(&page).build();
        Home { widget: gtk::ScrolledWindow::builder().child(&clamp).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).hexpand(true).build() }
    }
}

/// The pinned folders with one true thing about each: how much is in it.
fn folders() -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let grid = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(true).min_children_per_line(2).max_children_per_line(4).row_spacing(8).column_spacing(8).css_classes(["tiles"]).build();
    let mut all = vec![glib::home_dir()];
    all.extend(settings::get().bookmarks.iter().take(11).filter(|p| **p != glib::home_dir()).cloned());
    for path in all {
        let at = Location::Path(path.clone());
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&gtk::Image::builder().icon_name(places::icon(&at)).pixel_size(22).css_classes(["tile-icon"]).build());
        let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
        let name = places::label(&path);
        let under = text("", &["soft", "caption"]);
        words.append(&text(&name, &["tile-name"]));
        words.append(&under);
        line.append(&words);
        let tile = gtk::Button::builder().child(&line).css_classes(["tile"]).tooltip_text(places::short(&path)).build();
        tile.update_property(&[gtk::accessible::Property::Label(&name)]);
        go_on_click(&tile, at.clone());
        places::accept_files(&tile, move || Some(at.clone()));
        grid.append(&gtk::FlowBoxChild::builder().child(&tile).focusable(false).build());
        glib::spawn_future_local(async move {
            let count = gio::spawn_blocking(move || std::fs::read_dir(&path).map(|d| d.flatten().filter(|e| !e.file_name().as_encoded_bytes().starts_with(b".")).count())).await;
            under.set_label(&match count {
                Ok(Ok(0)) => t!("Empty").into(),
                Ok(Ok(n)) => tn!("{n} item", "{n} items", n = n),
                _ => t!("Can't be opened").into(),
            });
        });
    }
    section.append(&grid);
    section
}

fn go_on_click(button: &gtk::Button, at: Location) {
    let to = at.clone();
    button.connect_clicked(move |b| if let Some(w) = window_of(b) { w.go(&to) });
    let middle = gtk::GestureClick::builder().button(2).build();
    middle.connect_released(move |g, _, _, _| if let Some(w) = g.widget().and_then(|w| window_of(&w)) { w.open_tab(&at) });
    button.add_controller(middle);
}

/// Files used lately, under the day they were used.
fn files() -> gtk::Box {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(300).css_classes(["home-files"]).build();
    column.append(&text(t!("Where you left off"), &["home-title"]));
    glib::spawn_future_local(glib::clone!(#[weak] column, async move {
        let used = gio::spawn_blocking(|| recent::files(FILES)).await.unwrap_or_default();
        if used.is_empty() {
            column.append(&gtk::Label::builder().label(t!("Files you open will be listed here, newest first.")).xalign(0.0).wrap(true).css_classes(["soft"]).build());
            return;
        }
        let now = glib::DateTime::now_local().map(|d| d.to_unix()).unwrap_or_default();
        let mut heading = String::new();
        let mut list: Option<gtk::ListBox> = None;
        for (entry, at) in used {
            let day = day(at, now);
            let list = match &list {
                Some(list) if day == heading => list,
                _ => {
                    column.append(&text(&day, &["soft", "caption-heading", "day"]));
                    heading = day;
                    let new = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["places", "recent"]).build();
                    new.connect_row_activated(|_, row| _ = row.activate_action("file.open", None));
                    column.append(&new);
                    &*list.insert(new)
                }
            };
            list.append(&file_row(entry, at));
        }
    }));
    column
}

fn file_row(entry: Entry, at: i64) -> gtk::ListBoxRow {
    let name = entry.display_name().into_owned();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&icons::image(icons::of(&entry), 24));
    let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
    words.append(&gtk::Label::builder().label(&name).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build());
    words.append(&text(&places::short(&entry.dir), &["soft", "caption"]));
    line.append(&words);
    let time = crate::lang::moment(at, "%H:%M");
    line.append(&text(&time, &["soft", "caption"]));
    let row = gtk::ListBoxRow::builder().child(&line).build();
    row.update_property(&[gtk::accessible::Property::Label(&name)]);
    let (file, folder) = (entry.path(), entry.path());
    let actions = gio::SimpleActionGroup::new();
    let open = gio::SimpleAction::new("open", None);
    open.connect_activate(glib::clone!(#[weak] row, move |_, _| if let Some(w) = window_of(&row) { open_file(&w, &file) }));
    actions.add_action(&open);
    row.insert_action_group("file", Some(&actions));
    ui::on_context(&row, glib::clone!(#[weak] row, move |at| {
        let show = folder.clone();
        ui::popup(&row, at, vec![
            (t!("Open"), Box::new(glib::clone!(#[weak] row, move || _ = row.activate_action("file.open", None)))),
            (t!("Show in its folder"), Box::new(glib::clone!(#[weak] row, move || if let Some(w) = window_of(&row) { show_file(&w, show.clone()) }))),
        ]);
    }));
    row
}

fn show_file(window: &Window, path: PathBuf) {
    let window = window.clone();
    glib::spawn_future_local(async move { window.go_path(&path).await });
}

/// "Today", "Yesterday", "Monday" within a week, then the date.
fn day(at: i64, now: i64) -> String {
    let local = |t| glib::DateTime::from_unix_local(t).ok();
    let (Some(then), Some(today)) = (local(at), local(now)) else { return String::new() };
    let midnight = |d: &glib::DateTime| glib::DateTime::from_local(d.year(), d.month(), d.day_of_month(), 12, 0, 0.0).map(|d| d.to_unix()).unwrap_or_default();
    match (midnight(&today) - midnight(&then) + 7200) / 86400 {
        ..=0 => t!("Today").into(),
        1 => t!("Yesterday").into(),
        2..=6 => crate::lang::date(&then, "%A"),
        _ => crate::lang::date(&then, if then.year() == today.year() { t!("%-d %B") } else { t!("%-d %B %Y") }),
    }
}

/// Drives with how full they are, then the folders visited last.
fn rest() -> gtk::Box {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(260).build();
    column.append(&text(t!("Drives"), &["home-title"]));
    let drives = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    column.append(&drives);
    // The first window shows before the drives are known; they arrive a moment later.
    let fill = glib::clone!(#[weak] drives, #[upgrade_or] false, move || {
        let known: Vec<_> = places::known_drives().into_iter().filter(|d| d.path.is_some()).collect();
        for drive in &known {
            drives.append(&drive_row(drive.clone()));
        }
        !known.is_empty()
    });
    if !fill() {
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || if fill() || drives_gone(&drives) { glib::ControlFlow::Break } else { glib::ControlFlow::Continue });
    }

    let pins = settings::get().bookmarks.clone();
    let visited: Vec<PathBuf> = session::folders().into_iter().filter(|f| !pins.contains(f) && *f != glib::home_dir() && f.parent().is_some()).take(6).collect();
    if !visited.is_empty() {
        column.append(&text(t!("Folders you were in"), &["home-title", "second"]));
        for folder in visited {
            column.append(&folder_row(&folder));
        }
    }
    column
}

fn drives_gone(drives: &gtk::Box) -> bool {
    drives.root().is_none()
}

fn drive_row(drive: places::Drive) -> gtk::Button {
    let path = drive.path.clone().unwrap_or_default();
    let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).hexpand(true).build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    top.append(&gtk::Image::from_gicon(&drive.icon));
    let name = text(&drive.name, &[]);
    name.set_hexpand(true);
    top.append(&name);
    let free = text("", &["soft", "caption"]);
    top.append(&free);
    words.append(&top);
    let button = gtk::Button::builder().child(&words).css_classes(["flat", "drive"]).build();
    button.update_property(&[gtk::accessible::Property::Label(&drive.name)]);
    go_on_click(&button, Location::Path(path.clone()));
    glib::spawn_future_local(async move {
        let Some(space) = places::space(&path).await else { return };
        let meter = Meter::new(120);
        meter.set(space.used());
        words.append(&meter);
        free.set_label(&t!("{free} free of {total}", free = format::size(space.free), total = format::size(space.total)));
    });
    button
}

fn folder_row(folder: &Path) -> gtk::Button {
    let at = Location::Path(folder.into());
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.append(&gtk::Image::builder().icon_name(places::icon(&at)).css_classes(["soft"]).build());
    line.append(&text(&at.title(), &[]));
    if let Some(parent) = folder.parent() {
        line.append(&text(&places::short(parent), &["soft", "caption"]));
    }
    let button = gtk::Button::builder().child(&line).css_classes(["flat", "drive"]).tooltip_text(places::short(folder)).build();
    go_on_click(&button, at);
    button
}

#[cfg(test)]
mod tests {
    #[test]
    fn days() {
        let now = gtk::glib::DateTime::from_local(2026, 12, 22, 0, 30, 0.0).unwrap().to_unix();
        assert_eq!(super::day(now - 60, now), "Today");
        assert_eq!(super::day(now - 3600, now), "Yesterday");
        assert_eq!(super::day(now - 3 * 86400, now), "Saturday");
        assert_eq!(super::day(now - 30 * 86400, now), "22 November");
    }
}
