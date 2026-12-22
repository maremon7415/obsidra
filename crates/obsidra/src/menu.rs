//! Right-click menus, put together from the ACTIONS tables by name. A command that does not
//! exist (yet) is simply left out.

use crate::actions;
use crate::pane::{Column, Pane};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::{Location, archive, tags};

/// A group of commands. `*` in front hides a command instead of greying it out.
fn group(menu: &gio::Menu, title: Option<&str>, names: &[&str]) -> gio::Menu {
    let section = gio::Menu::new();
    for name in names {
        let (name, hide) = name.strip_prefix('*').map_or((*name, false), |n| (n, true));
        if let Some(item) = item(name) {
            if hide {
                item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
            }
            section.append_item(&item);
        }
    }
    if section.n_items() > 0 {
        menu.append_section(title, &section);
    }
    section
}

fn item(name: &str) -> Option<gio::MenuItem> {
    let action = actions::all().find(|a| a.name == name)?;
    let item = gio::MenuItem::new(Some(action.label), Some(&format!("win.{name}")));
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

/// "✓" stands in for a check mark: these commands also work without a state.
fn marked(label: &str, on: bool) -> String {
    if on { format!("{label}  ✓") } else { label.to_string() }
}

pub fn popup(pane: &Pane, x: f64, y: f64) {
    let menu = gio::Menu::new();
    let picked = pane.selected();
    if pane.location() == Location::Trash {
        if picked.is_empty() {
            group(&menu, None, &["empty-trash", "select-all", "reload"]);
        } else {
            group(&menu, None, &["restore", "delete-permanently"]);
            group(&menu, None, &["properties"]);
        }
        return show(pane, &menu, x, y);
    }
    if !picked.is_empty() {
        for_items(pane, &menu, &picked);
        return show(pane, &menu, x, y);
    }
    if !pane.on_disk() {
        group(&menu, None, &["extract-all", "extract-here", "extract-to", "select-all"]);
        return show(pane, &menu, x, y);
    }
    // The templates folder is on disk; reading it takes no noticeable time but is never done here.
    glib::spawn_future_local(glib::clone!(
        #[weak]
        pane,
        async move {
            let found = gio::spawn_blocking(templates).await.unwrap_or_default();
            for_space(&pane, &menu, &found);
            show(&pane, &menu, x, y);
        }
    ));
}

fn for_items(pane: &Pane, menu: &gio::Menu, picked: &[std::sync::Arc<obsidra_core::Entry>]) {
    icon_row(menu, &["cut", "copy", "paste", "rename", "trash"]);
    let opening = group(menu, None, &["open", "*open-new-tab"]);
    let one = if let [one] = picked { Some(one) } else { None };
    if pane.on_disk() && picked.iter().all(|e| !e.is_dir()) {
        let with = gio::Menu::new();
        let (mime, _) = gio::content_type_guess(Some(&picked[0].name), None::<&[u8]>);
        let apps = gio::Menu::new();
        for app in gio::AppInfo::recommended_for_type(&mime).iter().take(6) {
            if let Some(id) = app.id() {
                choice(&apps, &app.display_name(), "listing.open-app", &id);
            }
        }
        with.append_section(None, &apps);
        group(&with, None, &["open-with"]);
        opening.append_submenu(Some("Open with"), &with);
    }
    group(menu, None, &["*paste-into", "duplicate", "copy-to", "move-to", "copy-path", "create-link"]);
    let packed = one.is_some_and(|e| !e.is_dir() && archive::is_archive(&e.display_name()));
    if packed || !pane.on_disk() {
        group(menu, Some("Archive"), &["extract-here", "extract-to", "test-archive"]);
    } else {
        group(menu, None, &["compress", "checksums"]);
    }
    if actions::all().any(|a| a.name == "tag-red") {
        let row = gio::Menu::new();
        let holder = gio::MenuItem::new(None, None);
        holder.set_attribute_value("custom", Some(&"tags".to_variant()));
        row.append_item(&holder);
        menu.append_section(Some("Tags"), &row);
    }
    group(menu, None, &["bookmark", "open-terminal", "disk-usage"]);
    group(menu, None, &["*delete-permanently", "properties"]);
}

fn for_space(pane: &Pane, menu: &gio::Menu, templates: &[(String, String)]) {
    icon_row(menu, &["paste", "view-details", "view-grid", "view-compact", "reload"]);
    let places = gio::Menu::new();
    menu.append_section(None, &places);
    let new = gio::Menu::new();
    group(&new, None, &["new-folder", "new-file"]);
    let made = gio::Menu::new();
    templates.iter().for_each(|(name, path)| choice(&made, name, "listing.template", path));
    if made.n_items() > 0 {
        new.append_section(Some("From a template"), &made);
    }
    if new.n_items() > 0 {
        places.append_submenu(Some("New"), &new);
    }
    let sort = pane.sort();
    let by = gio::Menu::new();
    use obsidra_core::sort::SortBy;
    for (label, kind, value) in [("Name", SortBy::Name, "name"), ("Modified", SortBy::Modified, "modified"), ("Type", SortBy::Type, "type"), ("Size", SortBy::Size, "size")] {
        choice(&by, &marked(label, sort.by == kind), "listing.sort", value);
    }
    let order = gio::Menu::new();
    choice(&order, &marked("Reverse order", sort.descending), "listing.sort", "descending");
    choice(&order, &marked("Folders first", sort.folders_first), "listing.sort", "folders-first");
    let sorting = gio::Menu::new();
    sorting.append_section(None, &by);
    sorting.append_section(None, &order);
    places.append_submenu(Some("Sort by"), &sorting);
    group(menu, None, &["filter", "select-all", "toggle-hidden", "copy-path"]);
    group(menu, None, &["open-terminal", "disk-usage", "find-duplicates"]);
    group(menu, None, &["properties"]);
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

/// Which columns the details view shows.
pub fn columns(pane: &Pane, at: &gtk::Widget, x: f64, y: f64) {
    let menu = gio::Menu::new();
    let list = gio::Menu::new();
    for c in Column::ALL.into_iter().filter(|c| *c != Column::Folder) {
        choice(&list, &marked(c.title(false), !pane.column_hidden(c)), "listing.column", c.title(false));
    }
    menu.append_section(Some("Columns"), &list);
    present(at, &menu, x, y, None);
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
        let dot = gtk::Button::builder().css_classes(["flat", "tag-dot", &action]).tooltip_text(name).action_name(format!("win.{action}")).build();
        dot.update_property(&[gtk::accessible::Property::Label(name)]);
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
    popover.popup();
}
