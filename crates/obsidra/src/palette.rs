//! One field that finds every command, place, tab and folder.

use crate::actions;
use crate::places;
use crate::session;
use crate::settings;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::{Location, tags};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

const SHOWN: usize = 40;

#[derive(Clone)]
enum Do {
    Action(&'static str),
    Go(Location),
    Tab(usize),
    Path(PathBuf),
    /// A command of the user's, by its place in the settings.
    Own(usize),
    Workspace(String),
}

struct Item {
    what: Do,
    icon: gio::Icon,
    title: String,
    /// What kind of thing it is, or where it lives.
    note: String,
    keys: Option<String>,
    /// Settles equal matches: commands you can use now, then places.
    rank: i32,
}

fn themed(name: &str) -> gio::Icon {
    gio::ThemedIcon::new(name).upcast()
}

fn items(window: &Window) -> Vec<Item> {
    let mut all = vec![];
    let go = |at: Location, title: String, note: String, rank| Item { icon: themed(places::icon(&at)), what: Do::Go(at), title, note, keys: None, rank };
    let tabs = window.tabs();
    if tabs.tabs.len() > 1 {
        for (i, tab) in tabs.tabs.iter().enumerate().filter(|(i, _)| *i != tabs.selected) {
            let at = &tab.panes[tab.active.min(tab.panes.len() - 1)];
            all.push(Item { what: Do::Tab(i), icon: themed("obsidra-tab-symbolic"), title: at.title(), note: "Open tab".into(), keys: None, rank: 6 });
        }
    }
    for name in crate::workspaces::names() {
        all.push(Item { what: Do::Workspace(name.clone()), icon: themed("obsidra-workspace-symbolic"), title: name, note: "Workspace".into(), keys: None, rank: 5 });
    }
    for folder in session::folders() {
        if window.pane().location().folder() != Some(&folder) {
            all.push(go(Location::Path(folder.clone()), Location::Path(folder.clone()).title(), places::short(&folder), 4));
        }
    }
    for path in settings::get().bookmarks {
        let label = places::label(&path);
        all.retain(|i| !matches!(&i.what, Do::Go(Location::Path(p)) if *p == path));
        all.push(go(Location::Path(path.clone()), label, places::short(&path), 5));
    }
    // The home page is among the actions below, with its shortcut.
    for at in [Location::Recent, Location::Trash] {
        let title = at.title();
        all.push(go(at, title, "Place".into(), 3));
    }
    all.push(go(Location::Path(glib::home_dir()), "Home folder".into(), "~".into(), 3));
    for drive in places::known_drives() {
        if let Some(path) = drive.path {
            all.push(Item { what: Do::Go(Location::Path(path.clone())), icon: drive.icon, title: drive.name, note: places::short(&path), keys: None, rank: 3 });
        }
    }
    for tag in tags::TAGS {
        all.push(go(Location::Tag(tag.into()), format!("{tag} tag"), "Tagged files".into(), 1));
    }
    for action in actions::all().filter(|a| a.name != "palette" && a.enabled.is_none_or(|on| on(window))) {
        all.push(Item { what: Do::Action(action.name), icon: themed(action.icon), title: action.label.into(), note: action.group.into(), keys: action.key_label(), rank: 2 });
    }
    for (i, own) in settings::get().commands.into_iter().enumerate() {
        let keys = gtk::accelerator_parse(&own.key).map(|(k, m)| actions::key_label(k, m));
        all.push(Item { what: Do::Own(i), icon: themed(own.icon()), title: own.name, note: "My command".into(), keys, rank: 2 });
    }
    all
}

/// How well `query` fits `text`, and which characters it hit. Letters must come in order;
/// starts of words and runs of letters count for more.
fn fuzzy(query: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let want: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let have: Vec<char> = text.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
    let real: Vec<char> = text.chars().collect();
    let (first, rest) = want.split_first()?;
    let start_of_word = |i: usize| i == 0 || !real[i - 1].is_alphanumeric() || (real[i].is_uppercase() && real[i - 1].is_lowercase());
    let mut best: Option<(i32, Vec<usize>)> = None;
    for start in (0..have.len()).filter(|&i| have[i] == *first) {
        let mut hits = vec![start];
        let mut score = if start_of_word(start) { 12 } else { 0 } - (start as i32).min(10) / 2;
        for c in rest {
            let from = hits[hits.len() - 1] + 1;
            let near = have.get(from) == Some(c);
            // The next letter if it matches, else the next word that starts with it, else anywhere.
            let next = if near { Some(from) } else { (from..have.len()).find(|&i| have[i] == *c && start_of_word(i)).or_else(|| (from..have.len()).find(|&i| have[i] == *c)) };
            let Some(next) = next else { break };
            score += if near { 8 } else if start_of_word(next) { 7 } else { -((next - from) as i32).min(6) };
            hits.push(next);
        }
        if hits.len() == want.len() && best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, hits));
        }
    }
    best.map(|(s, hits)| (s - have.len() as i32 / 8, hits))
}

fn marked(text: &str, hits: &[usize]) -> String {
    text.chars().enumerate().map(|(i, c)| {
        let c = glib::markup_escape_text(&c.to_string());
        if hits.contains(&i) { format!("<b>{c}</b>") } else { c.into() }
    }).collect()
}

fn row(item: &Item, hits: &[usize]) -> gtk::ListBoxRow {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    // The seven tags share a picture; their colour tells them apart.
    let class = match &item.what {
        Do::Go(Location::Tag(tag)) => format!("tag-{}", tag.to_lowercase()),
        Do::Action(name) if name.starts_with("tag-") => (*name).into(),
        _ => "soft".into(),
    };
    line.append(&gtk::Image::builder().gicon(&item.icon).css_classes([class.as_str()]).build());
    line.append(&gtk::Label::builder().label(marked(&item.title, hits)).use_markup(true).ellipsize(pango::EllipsizeMode::Middle).css_classes(["found"]).build());
    line.append(&gtk::Label::builder().label(&item.note).ellipsize(pango::EllipsizeMode::Middle).hexpand(true).xalign(0.0).css_classes(["soft", "caption"]).build());
    if let Some(keys) = &item.keys {
        line.append(&ui::keycaps(keys));
    }
    let row = gtk::ListBoxRow::builder().child(&line).build();
    row.update_property(&[gtk::accessible::Property::Label(&format!("{}, {}", item.title, item.note))]);
    row
}

pub fn present(window: &Window) {
    let entry = gtk::Entry::builder().placeholder_text("Find a command, folder or tab").primary_icon_name("system-search-symbolic").primary_icon_activatable(false).css_classes(["palette-entry"]).build();
    entry.update_property(&[gtk::accessible::Property::Label("Find a command, folder or tab")]);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).css_classes(["places", "palette-list"]).build();
    let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&entry);
    column.append(&scroll);
    let dialog = adw::Dialog::builder().title("Find a command or place").child(&column).content_width(620).content_height(460).focus_widget(&entry).css_classes(["palette"]).build();

    let all = Rc::new(items(window));
    let shown: Rc<RefCell<Vec<Do>>> = Rc::default();
    let fill = glib::clone!(#[weak] list, #[weak] scroll, #[strong] shown, #[strong] all, move |query: &str| {
        let query = query.trim();
        let mut found: Vec<(i32, Vec<usize>, &Item)> = if query.is_empty() {
            all.iter().map(|i| (i.rank, vec![], i)).collect()
        } else {
            all.iter().filter_map(|i| {
                let (score, hits) = fuzzy(query, &i.title).or_else(|| fuzzy(query, &i.note).map(|(s, _)| (s - 14, vec![])))?;
                Some((score * 10 + i.rank, hits, i))
            }).collect()
        };
        found.sort_by_key(|(score, ..)| std::cmp::Reverse(*score));
        found.truncate(SHOWN);
        ui::clear(&list);
        let mut doing: Vec<Do> = vec![];
        if query.starts_with(['/', '~', '$']) {
            let path = places::expand(query, &glib::home_dir());
            list.append(&row(&Item { icon: themed("folder-open-symbolic"), title: format!("Go to {}", places::short(&path)), note: "Path".into(), keys: None, rank: 0, what: Do::Path(path.clone()) }, &[]));
            doing.push(Do::Path(path));
        }
        for (_, hits, item) in found {
            list.append(&row(item, &hits));
            doing.push(item.what.clone());
        }
        if doing.is_empty() {
            list.append(&gtk::ListBoxRow::builder().activatable(false).selectable(false).child(&gtk::Label::builder().label("Nothing by that name. Press Ctrl+F to search your files instead.").wrap(true).margin_top(28).margin_bottom(28).css_classes(["soft"]).build()).build());
        }
        shown.replace(doing);
        list.select_row(list.row_at_index(0).as_ref());
        scroll.vadjustment().set_value(0.0);
    });
    fill("");
    entry.connect_changed(move |e| fill(&e.text()));

    let run = glib::clone!(#[weak] window, #[weak] dialog, move |index: usize, new_tab: bool| {
        let Some(what) = shown.borrow().get(index).cloned() else { return };
        // A command runs once the dialog is gone: some refuse to touch files under an open one.
        let what = std::cell::RefCell::new(Some(what));
        dialog.connect_closed(glib::clone!(#[weak] window, move |_| {
            let Some(what) = what.take() else { return };
            glib::idle_add_local_once(move || match what {
                Do::Action(name) => _ = WidgetExt::activate_action(&window, &format!("win.{name}"), None),
                Do::Go(at) if new_tab => window.open_tab(&at),
                Do::Go(at) => window.go(&at),
                Do::Own(index) => crate::commands::run_own(&window, index),
                Do::Workspace(name) => crate::workspaces::open(&window, &name),
                Do::Tab(index) => window.select_tab(index),
                Do::Path(path) => {
                    glib::spawn_future_local(async move {
                        if !window.go_path(&path).await {
                            window.toast(&format!("There is nothing at {}", places::short(&path)));
                        }
                    });
                }
            });
        }));
        dialog.close();
    });
    list.connect_row_activated(glib::clone!(#[strong] run, move |_, row| run(row.index() as usize, false)));
    entry.connect_activate(glib::clone!(#[strong] run, #[weak] list, move |_| run(list.selected_row().map_or(0, |r| r.index()) as usize, false)));
    let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    keys.connect_key_pressed(glib::clone!(#[weak] list, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
        let now = list.selected_row().map_or(0, |r| r.index());
        let by: i32 = match key {
            gdk::Key::Down => 1,
            gdk::Key::Up => -1,
            gdk::Key::Page_Down => 8,
            gdk::Key::Page_Up => -8,
            // Plain Enter is the field's own "activate".
            gdk::Key::Return | gdk::Key::KP_Enter if mods.contains(gdk::ModifierType::CONTROL_MASK) => {
                run(now as usize, true);
                return glib::Propagation::Stop;
            }
            _ => return glib::Propagation::Proceed,
        };
        let last = list.last_child().and_downcast::<gtk::ListBoxRow>().map_or(0, |r| r.index());
        // One step past the end comes around; a page stops there.
        let to = if by.abs() == 1 { (now + by).rem_euclid(last + 1) } else { (now + by).clamp(0, last) };
        if let Some(row) = list.row_at_index(to) {
            list.select_row(Some(&row));
            if let (Some(b), Some(port)) = (row.compute_bounds(&list), list.adjustment()) {
                port.clamp_page(b.y() as f64 - 6.0, (b.y() + b.height()) as f64 + 6.0);
            }
        }
        glib::Propagation::Stop
    }));
    entry.add_controller(keys);
    dialog.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_match_wins() {
        let score = |q, t| fuzzy(q, t).map(|(s, _)| s);
        assert_eq!(fuzzy("nt", "New tab").unwrap().1, [0, 4]);
        assert!(score("nt", "New tab") > score("nt", "Documents"));
        assert!(score("down", "Downloads") > score("down", "Do you own"));
        assert_eq!(score("xyz", "New tab"), None);
        assert_eq!(score("", "New tab"), None);
        assert_eq!(fuzzy("é", "Été").unwrap().1, [0]);
        assert_eq!(marked("a<b", &[1]), "a<b>&lt;</b>b");
    }
}
