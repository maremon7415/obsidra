//! The one row at the top.

use obsidra_core::{lang::tr, mark, t};
use super::Window;
use crate::actions;
use crate::settings::{self, ViewMode};
use crate::ui;
use crate::pane::Pane;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use obsidra_core::sort::SortBy;
use std::cell::Cell;
use std::rc::Rc;

const VIEWS: [(ViewMode, &str, &str); 5] = [
    (ViewMode::Details, mark!("Details"), "view-list-symbolic"),
    (ViewMode::Grid, mark!("Grid"), "view-grid-symbolic"),
    (ViewMode::Compact, mark!("Compact"), "obsidra-compact-symbolic"),
    (ViewMode::Columns, mark!("Columns"), "obsidra-columns-symbolic"),
    (ViewMode::Photos, mark!("Photos"), "obsidra-photos-symbolic"),
];
const SORTS: [(SortBy, &str); 4] = [(SortBy::Name, mark!("Name")), (SortBy::Modified, mark!("Date modified")), (SortBy::Size, mark!("Size")), (SortBy::Type, mark!("Type"))];

/// The header, and what rearranges it: a small window gives the path bar a row of its own.
pub fn build(window: &Window) -> (gtk::WindowHandle, impl Fn(bool) + 'static) {
    let row = gtk::Box::builder().spacing(4).css_classes(["header"]).build();
    let controls = |side| {
        let controls = gtk::WindowControls::new(side);
        controls.bind_property("empty", &controls, "visible").invert_boolean().sync_create().build();
        controls
    };
    let choosing = window.chooser().is_some();
    if !choosing {
        row.append(&controls(gtk::PackType::Start));
    }
    row.append(&ui::action_button("sidebar"));
    let steps = gtk::Box::builder().css_classes(["steps"]).build();
    steps.append(&ui::action_button("back"));
    let more = ["forward", "up"].map(ui::action_button);
    more.iter().for_each(|b| steps.append(b));
    row.append(&steps);
    let path = window.pathbar().widget.clone();
    row.append(&path);
    let gap = gtk::Box::builder().hexpand(true).visible(false).build();
    row.append(&gap);
    row.append(&ui::action_button("search"));
    let views = views(window);
    row.append(&views);
    let menus = [view_menu(window), new_menu(), main_menu()];
    menus.iter().filter_map(|m| m.popover()).for_each(|p| ui::back_to_files(&p));
    row.append(&menus[0]);
    row.append(&if choosing { ui::action_button("new-folder").upcast::<gtk::Widget>() } else { menus[1].clone().upcast() });
    let terminal = ui::action_button("terminal");
    follow(window, glib::clone!(#[weak] window, #[weak] terminal, move |_| {
        let open = window.try_tab().and_then(|t| t.console().map(|c| c.is_open())).unwrap_or(false);
        if open { terminal.add_css_class("engaged") } else { terminal.remove_css_class("engaged") }
        terminal.update_state(&[gtk::accessible::State::Pressed(if open { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False })]);
    }));
    let transfers = crate::transfers::indicator(window);
    if !choosing {
        row.append(&terminal);
        row.append(&transfers);
        row.append(&menus[2]);
        row.append(&controls(gtk::PackType::End));
    }
    let second = gtk::Box::builder().css_classes(["header", "second"]).visible(false).build();
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    if let Some(chooser) = window.chooser() {
        // What is asked for has a line of its own: another program wrote it.
        let title = gtk::Label::builder().label(chooser.title()).tooltip_text(chooser.title()).ellipsize(gtk::pango::EllipsizeMode::End).single_line_mode(true).css_classes(["heading"]).build();
        rows.append(&gtk::CenterBox::builder().start_widget(&controls(gtk::PackType::Start)).center_widget(&title).end_widget(&controls(gtk::PackType::End)).css_classes(["asked"]).build());
    }
    rows.append(&row);
    rows.append(&second);
    let arrange = move |small: bool| {
        if small == second.is_visible() {
            return;
        }
        path.unparent();
        if small { second.append(&path) } else { row.insert_child_after(&path, Some(&steps)) }
        if !choosing {
            transfers.unparent();
            if small { second.append(&transfers) } else { row.insert_child_after(&transfers, Some(&terminal)) }
        }
        row.set_spacing(if small { 1 } else { 4 });
        second.set_visible(small);
        gap.set_visible(small);
        views.set_visible(!small);
        more[0].set_visible(!small);
        terminal.set_visible(!small);
    };
    (gtk::WindowHandle::builder().child(&rows).build(), arrange)
}

/// The choice counts for the panes on screen, and for every folder that has none of its own.
fn set_view(from: &gtk::Widget, view: ViewMode) {
    settings::update(|s| s.view = view);
    if let Some(window) = from.root().and_downcast::<Window>() {
        window.panes().iter().for_each(|p| p.set_view(view));
    }
}

/// Calls `show` whenever the active pane may look different, until `widget` is gone.
fn follow(window: &Window, show: impl Fn(&Pane) + 'static) {
    window.imp().looks.borrow_mut().push(Box::new(show));
}

/// The looks as joined buttons, always showing the one in use.
fn views(window: &Window) -> gtk::Box {
    let group = gtk::Box::builder().css_classes(["linked", "views"]).valign(gtk::Align::Center).build();
    let quiet = Rc::new(Cell::new(false));
    let mut buttons: Vec<gtk::ToggleButton> = vec![];
    for (view, name, icon) in VIEWS {
        let label = tr(name);
        let key = actions::all().find(|a| a.name == format!("view-{}", name.to_lowercase())).and_then(|a| a.key_label());
        let button = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(key.map_or(label.into(), |k| format!("{label} ({k})"))).active(settings::get().view == view).focus_on_click(false).css_classes(["flat"]).build();
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        button.set_group(buttons.first());
        button.connect_toggled(glib::clone!(#[strong] quiet, move |b| if b.is_active() && !quiet.get() { set_view(b.upcast_ref(), view) }));
        group.append(&button);
        buttons.push(button);
    }
    follow(window, move |pane| {
        quiet.set(true);
        for (button, (view, ..)) in buttons.iter().zip(VIEWS) {
            button.set_active(pane.view() == view);
        }
        quiet.set(false);
    });
    group
}

fn view_menu(window: &Window) -> gtk::MenuButton {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).css_classes(["view-menu"]).build();
    let heading = |text: &str| gtk::Label::builder().label(text).xalign(0.0).css_classes(["soft", "caption-heading"]).build();
    column.append(&views(window));
    column.append(&heading(t!("Sort by")));
    let mut first: Option<gtk::CheckButton> = None;
    let mut sorts = vec![];
    for (by, label) in SORTS {
        let radio = gtk::CheckButton::builder().label(tr(label)).build();
        radio.set_group(first.as_ref());
        first.get_or_insert(radio.clone());
        column.append(&radio);
        sorts.push((radio, by));
    }
    // Orders by other columns are picked in the listing itself.
    let other = gtk::CheckButton::builder().visible(false).build();
    other.set_group(first.as_ref());
    column.append(&other);
    let groups = gtk::DropDown::from_strings(&crate::pane::GROUPS.map(|g| tr(g.1)));
    groups.update_property(&[gtk::accessible::Property::Label(t!("Group by"))]);
    let group_line = gtk::Box::builder().spacing(12).css_classes(["group-choice"]).build();
    let group_label = heading(t!("Group by"));
    group_label.set_hexpand(true);
    group_line.append(&group_label);
    group_line.append(&groups);
    let down = gtk::CheckButton::with_label(t!("Largest, newest, Z first"));
    let folders = gtk::CheckButton::with_label(t!("Folders before files"));
    let hidden = gtk::CheckButton::with_label(t!("Hidden files"));
    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let below = gtk::CheckButton::with_label(t!("Everything below"));
    // A window for choosing a file has no such command.
    below.set_visible(window.chooser().is_none());
    below.set_tooltip_text(Some(t!("One list of all files in this folder and the folders in it")));
    [&down, &folders, &hidden, &below].into_iter().for_each(|b| column.append(b));
    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    column.append(&group_line);
    column.append(&heading(t!("Icon size")));
    let size = gtk::Scale::builder().adjustment(&gtk::Adjustment::new(96.0, 48.0, 256.0, 16.0, 32.0, 0.0)).round_digits(0).width_request(200).build();
    size.update_property(&[gtk::accessible::Property::Label(t!("Icon size"))]);
    column.append(&size);

    let quiet = Rc::new(Cell::new(true));
    let show = glib::clone!(#[strong] quiet, #[strong] sorts, #[strong] groups, #[strong] other, #[strong] down, #[strong] folders, #[strong] hidden, #[strong] below, #[strong] size, move |pane: &Pane| {
        let (s, order) = (settings::get(), pane.sort());
        quiet.set(true);
        let known = sorts.iter().any(|(_, by)| order.by == *by);
        sorts.iter().for_each(|(radio, by)| radio.set_active(order.by == *by));
        other.set_label(Some(crate::pane::sort_name(order.by)));
        other.set_visible(!known);
        other.set_active(!known);
        groups.set_selected(crate::pane::GROUPS.iter().position(|g| g.0 == pane.group()).unwrap_or(0) as u32);
        down.set_active(order.descending);
        folders.set_active(order.folders_first);
        hidden.set_active(s.show_hidden);
        below.set_active(pane.is_flat());
        below.set_sensitive(pane.location().folder().is_some() && !pane.is_admin());
        size.set_value(pane.icon_size() as f64);
        quiet.set(false);
    });
    follow(window, show);
    let sort = move |from: &gtk::CheckButton, change: &dyn Fn(&mut obsidra_core::sort::Sort)| {
        if let Some(window) = from.root().and_downcast::<Window>() {
            let mut new = window.pane().sort();
            change(&mut new);
            settings::update(|s| s.sort = new);
            window.panes().iter().for_each(|p| p.set_sort(new));
        }
    };
    for (radio, by) in sorts {
        radio.connect_toggled(glib::clone!(#[strong] quiet, move |r| if r.is_active() && !quiet.get() { sort(r, &|s| s.by = by) }));
    }
    down.connect_toggled(glib::clone!(#[strong] quiet, move |b| if !quiet.get() { sort(b, &|s| s.descending = b.is_active()) }));
    folders.connect_toggled(glib::clone!(#[strong] quiet, move |b| if !quiet.get() { sort(b, &|s| s.folders_first = b.is_active()) }));
    hidden.connect_toggled(glib::clone!(#[strong] quiet, move |b| if !quiet.get() {
        settings::update(|s| s.show_hidden = b.is_active());
    }));
    below.connect_toggled(glib::clone!(#[strong] quiet, move |b| if !quiet.get() { _ = b.activate_action("win.everything-below", None) }));
    groups.connect_selected_notify(glib::clone!(#[strong] quiet, move |g| if !quiet.get() && let Some(window) = g.root().and_downcast::<Window>() {
        let by = crate::pane::GROUPS[g.selected() as usize].0;
        settings::update(|s| s.group = by);
        window.panes().iter().for_each(|p| p.set_group(by));
    }));
    size.connect_value_changed(move |s| if let (false, Some(window)) = (quiet.get(), s.root().and_downcast::<Window>()) { crate::pane::size_icons(&window, s.value() as i32) });

    let button = gtk::MenuButton::builder().icon_name("view-sort-descending-symbolic").tooltip_text(t!("Sort and view")).css_classes(["flat"]).valign(gtk::Align::Center).popover(&gtk::Popover::builder().child(&column).build()).build();
    button.update_property(&[gtk::accessible::Property::Label(t!("Sort and view"))]);
    button
}

/// Commands by name, leaving out any that this build does not have.
fn menu(sections: &[&[&str]]) -> gio::Menu {
    let menu = gio::Menu::new();
    for names in sections {
        let part = gio::Menu::new();
        for action in names.iter().filter_map(|n| actions::all().find(|a| a.name == *n)) {
            part.append(Some(action.title()), Some(&format!("win.{}", action.name)));
        }
        if part.n_items() > 0 {
            menu.append_section(None, &part);
        }
    }
    menu
}

fn menu_button(icon: &str, name: &str, sections: &[&[&str]]) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder().icon_name(icon).tooltip_text(name).menu_model(&menu(sections)).css_classes(["flat"]).valign(gtk::Align::Center).build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

fn new_menu() -> gtk::MenuButton {
    menu_button("list-add-symbolic", t!("New"), &[&["new-folder", "new-file", "new-from-template", "new-link"], &["new-tab", "new-window", "connect"]])
}

fn main_menu() -> gtk::MenuButton {
    let button = menu_button(
        "open-menu-symbolic",
        t!("Main menu"),
        &[&["palette", "undo", "redo"], &["split", "compare-panes", "terminal", "folder-tree", "shelf", "side-preview", "fullscreen"], &["disk-usage", "find-duplicates", "clean-up", "sort-into-folders"], &["preferences", "shortcuts", "about", "quit"]],
    );
    let spaces = gio::Menu::new();
    if let Some(all) = button.menu_model().and_downcast::<gio::Menu>() {
        let part = gio::Menu::new();
        part.append_submenu(Some(t!("Workspaces")), &spaces);
        all.insert_section(2, None, &part);
    }
    button.connect_active_notify(move |b| if let (true, Some(window)) = (b.is_active(), b.root().and_downcast::<Window>()) {
        crate::workspaces::menu(&window, &spaces);
    });
    button.set_primary(true);
    button.set_tooltip_text(Some(t!("Main menu (F10)")));
    button
}
