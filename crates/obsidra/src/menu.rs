//! Right-click menus, put together from the ACTIONS tables by name. A command that does not
//! exist (yet) is simply left out.

use obsidra_core::{lang::tr, t};
use crate::actions;
use crate::commands;
use crate::icons;
use crate::pane::{Column, GROUPS, Pane, column_action, sort_name};
use crate::settings::ViewMode;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::group::GroupBy;
use obsidra_core::sort::SortBy;
use obsidra_core::{Location, archive, tags};

/// A group of commands. `*` in front hides a command instead of greying it out.
fn group(menu: &gio::Menu, title: Option<&str>, names: &[&str]) -> gio::Menu {
    let section = gio::Menu::new();
    fill(&section, names);
    if section.n_items() > 0 {
        menu.append_section(title, &section);
    }
    section
}

fn fill(section: &gio::Menu, names: &[&str]) {
    for name in names {
        let (name, hide) = name.strip_prefix('*').map_or((*name, false), |n| (n, true));
        if let Some(item) = item(name) {
            if hide {
                item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
            }
            section.append_item(&item);
        }
    }
}

fn item(name: &str) -> Option<gio::MenuItem> {
    let action = actions::all().find(|a| a.name == name)?;
    let item = gio::MenuItem::new(Some(action.title()), Some(&format!("win.{name}")));
    item.set_attribute_value("verb-icon", Some(&action.icon.to_variant()));
    Some(item)
}

fn icon_row(menu: &gio::Menu, names: &[&str]) {
    let section = gio::Menu::new();
    names.iter().filter_map(|n| item(n)).for_each(|i| section.append_item(&i));
    let holder = gio::MenuItem::new_section(None, &section);
    holder.set_attribute_value("display-hint", Some(&"inline-buttons".to_variant()));
    menu.append_item(&holder);
}

fn choice(menu: &gio::Menu, label: &str, action: &str, value: &str) {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&value.to_variant()));
    menu.append_item(&item);
}

pub fn popup(pane: &Pane, x: f64, y: f64) {
    let menu = gio::Menu::new();
    let picked = pane.selected();
    if pane.root().and_downcast::<Window>().is_some_and(|w| w.chooser().is_some()) {
        if picked.is_empty() {
            icon_row(&menu, &["view-details", "view-grid", "view-compact", "view-columns", "view-photos", "reload"]);
            group(&menu, None, &["new-folder"]);
            order(pane, &menu);
            group(&menu, None, &["filter", "select-all", "toggle-hidden", "copy-path"]);
        } else {
            group(&menu, None, &["open", "*preview"]);
            group(&menu, None, &["rename", "copy-path"]);
        }
        return show(pane, &menu, x, y);
    }
    if pane.location() == Location::Trash {
        if picked.is_empty() {
            group(&menu, None, &["empty-trash", "select-all", "reload"]);
        } else {
            group(&menu, None, &["restore", "delete-permanently"]);
            group(&menu, None, &["properties"]);
        }
        return show(pane, &menu, x, y);
    }
    if !pane.on_disk() {
        if !picked.is_empty() {
            for_items(pane, &menu, &picked, None);
            return show(pane, &menu, x, y);
        }
        group(&menu, None, &["*new-folder", "*new-file", "*paste"]);
        group(&menu, None, &["extract-here", "extract-to", "test-archive", "*read-names"]);
        group(&menu, None, &["filter", "select-all"]);
        return show(pane, &menu, x, y);
    }
    // The templates folder is on disk; reading it takes no noticeable time but is never done here.
    glib::spawn_future_local(glib::clone!(
        #[weak]
        pane,
        async move {
            let Some(window) = pane.root().and_downcast::<Window>() else { return };
            let outside = commands::section(&window).await;
            if picked.is_empty() {
                let found = gio::spawn_blocking(templates).await.unwrap_or_default();
                for_space(&pane, &menu, &found, outside.as_ref());
            } else {
                for_items(&pane, &menu, &picked, outside.as_ref());
            }
            show(&pane, &menu, x, y);
        }
    ));
}

fn for_items(pane: &Pane, menu: &gio::Menu, picked: &[std::sync::Arc<obsidra_core::Entry>], outside: Option<&gio::Menu>) {
    icon_row(menu, &["cut", "copy", "paste", "rename", "trash"]);
    let opening = group(menu, None, &["open", "*open-new-tab", "*show-in-folder"]);
    if pane.on_disk() && picked.iter().all(|e| !e.is_dir()) {
        let with = gio::Menu::new();
        let mime = crate::icons::mime(&picked[0]);
        let apps = gio::Menu::new();
        if crate::viewer::knows(&picked[0].display_name(), &mime) {
            choice(&apps, "Obsidra", "listing.open-app", "");
        }
        for app in crate::apps::of(&mime).recommended.iter().take(6) {
            if let Some(id) = app.id().filter(|i| !i.starts_with(crate::APP_ID)) {
                choice(&apps, &app.display_name(), "listing.open-app", &id);
            }
        }
        with.append_section(None, &apps);
        group(&with, None, &["open-with"]);
        opening.append_submenu(Some(t!("Open with")), &with);
    }
    if pane.on_disk() && pane.selected().iter().all(|e| icons::is_for_editors(e)) {
        open_in(&opening);
        group(&opening, None, &["*run-in-terminal"]);
    }
    let editing = group(menu, None, &["*compare", "*paste-into", "duplicate", "*copy-across", "*move-across", "add-to-shelf", "copy-path"]);
    let copies = gio::Menu::new();
    if pane.on_disk() {
        crate::tools::handy::copy_choices(pane, picked).into_iter().for_each(|(how, name)| choice(&copies, name, "listing.copy-as", how));
    }
    group(&copies, None, &["copy-names"]);
    editing.append_submenu(Some(t!("Copy as")), &copies);
    fill(&editing, &["*send-to", "*share-link"]);
    group(menu, None, &["*git-changes", "*git-link", "*git-ignore"]);
    let packed = picked.iter().all(|e| !e.is_dir() && archive::is_archive(&e.display_name()));
    if packed || !pane.on_disk() {
        // One archive already gets a folder when it needs one.
        let own = if picked.len() > 1 { "*extract-own" } else { "" };
        group(menu, Some(t!("Archive")), &["extract-here", own, "extract-to", "*test-archive", "*read-names", "*join-parts"]);
    } else {
        group(menu, None, &["*look-inside", "compress", "*convert", "*join-pdf", "*make-pdf", "*join-parts"]);
    }
    if actions::all().any(|a| a.name == "tag-red") {
        let row = gio::Menu::new();
        let holder = gio::MenuItem::new(None, None);
        holder.set_attribute_value("custom", Some(&"tags".to_variant()));
        row.append_item(&holder);
        menu.append_section(Some(t!("Tags")), &row);
    }
    let more = gio::Menu::new();
    group(&more, None, &["*rotate-left", "*rotate-right", "*resize-picture", "*strip-details"]);
    group(&more, None, &["*music-details", "*change-dates", "*split-file", "*verify-checksums", "*create-checksums", "*make-executable"]);
    let tools = group(menu, None, &["*mount-image", "*open-terminal-here", "*disk-usage", "*wallpaper"]);
    if pane.on_disk() && picked.iter().all(|e| !e.is_dir()) {
        tools.append_submenu(Some(t!("Tools")), &more);
    }
    if let Some(outside) = outside {
        menu.append_section(None, outside);
    }
    group(menu, None, &["*open-as-admin", "*delete-permanently", "*folder-icon", "*versions", "properties"]);
}

fn for_space(pane: &Pane, menu: &gio::Menu, templates: &[(String, String)], outside: Option<&gio::Menu>) {
    icon_row(menu, &["paste", "view-details", "view-grid", "view-compact", "view-columns", "view-photos", "reload"]);
    let places = gio::Menu::new();
    menu.append_section(None, &places);
    let new = gio::Menu::new();
    group(&new, None, &["new-folder", "new-file"]);
    let made = gio::Menu::new();
    templates.iter().for_each(|(name, path)| choice(&made, name, "listing.template", path));
    if made.n_items() > 0 {
        new.append_section(Some(t!("From a template")), &made);
    }
    let kinds = gio::Menu::new();
    crate::tools::handy::new_kinds().for_each(|(ending, name)| choice(&kinds, name, "listing.new-kind", ending));
    new.append_section(Some(t!("New file")), &kinds);
    if pane.on_disk() {
        open_in(&places);
    }
    if new.n_items() > 0 {
        places.append_submenu(Some(t!("New")), &new);
    }
    if crate::clipboard::has_files() {
        let links = gio::Menu::new();
        group(&links, None, &["paste-link", "paste-relative-link", "paste-hard-link"]);
        places.append_submenu(Some(t!("Paste as link")), &links);
    }
    order(pane, &places);
    group(menu, None, &["filter", "select-all", "select-pattern", "toggle-hidden", "*everything-below", "copy-path", "*git-link"]);
    group(menu, None, &["open-terminal-here", "*open-as-admin", "folder-sizes", "disk-usage", "find-duplicates", "clean-up", "sort-into-folders", "save-list", "share-link", "pin-folder"]);
    if let Some(outside) = outside {
        menu.append_section(None, outside);
    }
    group(menu, None, &["folder-icon", "properties"]);
}

/// "Sort by" and "Group by".
fn order(pane: &Pane, menu: &gio::Menu) {
    pane.refresh_choices();
    let sorting = gio::Menu::new();
    let by = gio::Menu::new();
    let rest = gio::Menu::new();
    let mixed = pane.lists_many_folders();
    if pane.is_everywhere() {
        group(&sorting, None, &["sort-match"]);
    }
    for name in std::iter::once(t!("Name")).chain(Column::all().filter(|c| mixed || *c != Column::Folder).filter_map(Column::sort).map(sort_name)) {
        let usual = [SortBy::Name, SortBy::Modified, SortBy::Type, SortBy::Size].iter().any(|b| sort_name(*b) == name);
        choice(if usual { &by } else { &rest }, name, "listing.sort", name);
    }
    by.append_submenu(Some(t!("More")), &rest);
    let order = gio::Menu::new();
    order.append(Some(t!("Reverse order")), Some("listing.descending"));
    order.append(Some(t!("Folders first")), Some("listing.folders-first"));
    sorting.append_section(None, &by);
    sorting.append_section(None, &order);
    if pane.view() == ViewMode::Details {
        let part = gio::Menu::new();
        part.append_submenu(Some(t!("Columns")), &column_menu(pane));
        sorting.append_section(None, &part);
    }
    menu.append_submenu(Some(t!("Sort by")), &sorting);
    let grouping = gio::Menu::new();
    GROUPS.iter().filter(|g| mixed || g.0 != GroupBy::Folder).for_each(|(_, name)| choice(&grouping, tr(name), "listing.group", name));
    group(&grouping, None, &["*fold-groups"]);
    menu.append_submenu(Some(t!("Group by")), &grouping);
}

/// The editors that are installed.
fn open_in(menu: &gio::Menu) {
    let editors = gio::Menu::new();
    crate::tools::handy::editors().iter().for_each(|(id, name)| choice(&editors, name, "listing.open-in", id));
    if editors.n_items() > 0 {
        menu.append_submenu(Some(t!("Open in editor")), &editors);
    }
}

/// Name without its ending, and path, of every file in the desktop's templates folder.
fn templates() -> Vec<(String, String)> {
    let dir = glib::user_special_dir(glib::UserDirectory::Templates).filter(|d| *d != glib::home_dir());
    let mut found: Vec<_> = dir
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| Some((e.path().file_stem()?.to_string_lossy().into_owned(), e.path().to_str()?.to_owned())))
        .collect();
    found.sort();
    found.truncate(20);
    found
}

/// The columns to choose from, and what to do with the choice.
fn column_menu(pane: &Pane) -> gio::Menu {
    let menu = gio::Menu::new();
    pane.refresh_choices();
    let mut all = Column::all().filter(|c| *c != Column::Folder || pane.lists_many_folders());
    // What every file has, what only some have, and what is written inside pictures and songs.
    for last in [Some(Column::Extension), Some(Column::Target), None] {
        let part = gio::Menu::new();
        for c in all.by_ref() {
            part.append(Some(c.title(false)), Some(&format!("listing.{}", column_action(c))));
            if Some(c) == last {
                break;
            }
        }
        menu.append_section(None, &part);
    }
    let whole = gio::Menu::new();
    choice(&whole, t!("Use these columns everywhere"), "listing.columns-everywhere", "");
    choice(&whole, t!("Back to the usual columns"), "listing.columns-standard", "");
    menu.append_section(None, &whole);
    menu
}

/// Which columns the details view shows.
pub fn columns(pane: &Pane, at: &gtk::Widget, x: f64, y: f64) {
    let menu = column_menu(pane);
    // The header is too low a widget to hold a popover: GTK would cut it to fit.
    let point = at.compute_point(pane, &gtk::graphene::Point::new(x as f32, y as f32)).map_or((x, y), |p| (p.x() as f64, p.y() as f64));
    present(pane.upcast_ref(), &menu, point.0, point.1, None);
}

fn show(pane: &Pane, menu: &gio::Menu, x: f64, y: f64) {
    // Above everything that moves or gets rebuilt while the menu is open.
    let point = pane.stage_point(x, y);
    let dots = tag_row(pane);
    present(pane.upcast_ref(), menu, point.0, point.1, Some(&dots));
}

fn tag_row(pane: &Pane) -> gtk::Box {
    let row = gtk::Box::builder().spacing(4).css_classes(["tag-row"]).build();
    for name in tags::TAGS {
        let action = format!("tag-{}", name.to_lowercase());
        let dot = gtk::Button::builder().css_classes(["flat", "tag-dot", &action]).tooltip_text(tr(name)).action_name(format!("win.{action}")).build();
        dot.update_property(&[gtk::accessible::Property::Label(tr(name))]);
        dot.connect_clicked(glib::clone!(
            #[weak]
            pane,
            move |b| {
                if let Some(menu) = b.ancestor(gtk::PopoverMenu::static_type()).and_downcast::<gtk::Popover>() {
                    menu.popdown();
                }
                pane.focus_list();
            }
        ));
        row.append(&dot);
    }
    row
}

fn present(parent: &gtk::Widget, menu: &gio::Menu, x: f64, y: f64, dots: Option<&gtk::Box>) {
    let popover = gtk::PopoverMenu::from_model_full(menu, gtk::PopoverMenuFlags::NESTED);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.add_css_class("context-menu");
    popover.set_parent(parent);
    if let Some(dots) = dots {
        popover.add_child(dots, "tags");
    }
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    // The chosen command still needs the menu's place in the window to find its action.
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    // A desktop without a mouse, where the script runs, would close it at once.
    #[cfg(debug_assertions)]
    popover.set_autohide(std::env::var_os("OBSIDRA_SCRIPT").is_none());
    popover.popup();
}
