//! One field that finds every command, place, tab, folder and file.

use obsidra_core::{lang::tr, t};
use crate::actions;
use crate::icons;
use crate::index;
use crate::places;
use crate::session;
use crate::settings;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use crate::pane::open_files;
use obsidra_core::{Cancel, Entry, Location, recent, search, tags};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const SHOWN: usize = 40;
/// Files are found by the thousand; the best few stand among the commands.
const FILES: usize = 12;

#[derive(Clone)]
enum Do {
    Action(&'static str),
    Go(Location),
    Tab(usize),
    File(Arc<Entry>),
    Path(PathBuf),
    /// A command of the user's, by its place in the settings.
    Own(usize),
    Workspace(String),
}

struct Item {
    what: Do,
    icon: gio::Icon,
    title: String,
    /// The English name of a command, which finds it in every language.
    english: &'static str,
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
    let go = |at: Location, title: String, note: String, rank| Item { icon: themed(places::icon(&at)), what: Do::Go(at), title, note, english: "", keys: None, rank };
    let tabs = window.tabs();
    if tabs.tabs.len() > 1 {
        for (i, tab) in tabs.tabs.iter().enumerate().filter(|(i, _)| *i != tabs.selected) {
            let at = &tab.panes[tab.active.min(tab.panes.len() - 1)];
            all.push(Item { what: Do::Tab(i), icon: themed("obsidra-tab-symbolic"), title: at.title(), note: t!("Open tab").into(), english: "", keys: None, rank: 6 });
        }
    }
    for name in crate::workspaces::names() {
        all.push(Item { what: Do::Workspace(name.clone()), icon: themed("obsidra-workspace-symbolic"), title: name, note: t!("Workspace").into(), english: "", keys: None, rank: 5 });
    }
    for folder in session::folders() {
        if window.pane().location().folder() != Some(&folder) {
            all.push(go(Location::Path(folder.clone()), Location::Path(folder.clone()).title(), places::short(&folder), 4));
        }
    }
    for path in settings::get().bookmarks.clone() {
        let label = places::label(&path);
        all.retain(|i| !matches!(&i.what, Do::Go(Location::Path(p)) if *p == path));
        all.push(go(Location::Path(path.clone()), label, places::short(&path), 5));
    }
    for saved in settings::get().searches.clone() {
        all.push(go(saved.at, saved.name, t!("Saved search").into(), 4));
    }
    // The home page is among the actions below, with its shortcut.
    for at in [Location::Recent, Location::Trash] {
        let title = at.title();
        all.push(go(at, title, t!("Place").into(), 3));
    }
    all.push(go(Location::Path(glib::home_dir()), t!("Home folder").into(), "~".into(), 3));
    for drive in places::known_drives() {
        if let Some(path) = drive.path {
            all.push(Item { what: Do::Go(Location::Path(path.clone())), icon: drive.icon, title: drive.name, note: places::short(&path), english: "", keys: None, rank: 3 });
        }
    }
    for tag in tags::TAGS {
        all.push(go(Location::Tag(tag.into()), t!("{colour} tag", colour = tr(tag)), t!("Tagged files").into(), 1));
    }
    for action in actions::all().filter(|a| a.name != "palette" && a.enabled.is_none_or(|on| on(window))) {
        all.push(Item { what: Do::Action(action.name), icon: themed(action.icon), title: action.title().into(), english: action.label, note: tr(action.group).into(), keys: action.key_label(), rank: 2 });
    }
    for (i, own) in settings::get().commands.clone().into_iter().enumerate() {
        let keys = gtk::accelerator_parse(&own.key).map(|(k, m)| actions::key_label(k, m));
        all.push(Item { what: Do::Own(i), icon: themed(own.icon()), title: own.name, note: t!("My command").into(), english: "", keys, rank: 2 });
    }
    all
}

fn file_item(entry: &Arc<Entry>) -> Item {
    Item { what: Do::File(entry.clone()), icon: themed("folder-symbolic"), title: entry.display_name().into(), note: places::short(&entry.dir), english: "", keys: None, rank: 0 }
}

/// The letters of the words in a file's name.
fn hits_in(query: &str, name: &str) -> Vec<usize> {
    let low: Vec<char> = name.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
    query.to_lowercase().split_whitespace().flat_map(|word| {
        let word: Vec<char> = word.chars().collect();
        let at = low.windows(word.len()).position(|w| *w == word[..]);
        at.map_or(0..0, |at| at..at + word.len())
    }).collect()
}

/// The command or place means just these letters, so it stands before any file.
fn is_plain(hits: &[usize]) -> bool {
    hits.first() == Some(&0) && hits.windows(2).all(|w| w[1] - w[0] <= 2)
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
    match &item.what {
        Do::File(entry) => line.append(&icons::image(icons::of(entry), 16)),
        _ => line.append(&gtk::Image::builder().gicon(&item.icon).css_classes([class.as_str()]).build()),
    }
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
    let entry = gtk::Entry::builder().placeholder_text(t!("Find a command, folder or file")).primary_icon_name("system-search-symbolic").primary_icon_activatable(false).css_classes(["palette-entry"]).build();
    entry.update_property(&[gtk::accessible::Property::Label(t!("Find a command, folder or file"))]);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).css_classes(["places", "palette-list"]).build();
    let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&entry);
    column.append(&scroll);
    // What the other Enter does with the selected row.
    let other = gtk::Label::builder().css_classes(["soft", "caption"]).build();
    let foot = gtk::Box::builder().spacing(8).css_classes(["palette-foot"]).build();
    foot.append(&ui::keycaps("Ctrl+Enter"));
    foot.append(&other);
    column.append(&foot);
    let dialog = adw::Dialog::builder().title(t!("Find a command or place")).child(&column).content_width(620).content_height(460).focus_widget(&entry).css_classes(["palette"]).build();

    let all = Rc::new(items(window));
    let shown: Rc<RefCell<Vec<Do>>> = Rc::default();
    let fill = glib::clone!(#[weak] list, #[weak] scroll, #[strong] shown, #[strong] all, move |query: &str, files: &[Arc<Entry>], again: bool| {
        let query = query.trim();
        let mut found: Vec<(i32, Vec<usize>, &Item)> = if query.is_empty() {
            all.iter().map(|i| (i.rank, vec![], i)).collect()
        } else {
            all.iter().filter_map(|i| {
                let (score, hits) = fuzzy(query, &i.title).or_else(|| fuzzy(query, i.english).map(|(s, _)| (s, vec![]))).or_else(|| fuzzy(query, &i.note).map(|(s, _)| (s - 14, vec![])))?;
                Some((score * 10 + i.rank, hits, i))
            }).collect()
        };
        found.sort_by_key(|(score, ..)| std::cmp::Reverse(*score));
        found.truncate(SHOWN);
        let files: Vec<Item> = files.iter().map(file_item).collect();
        let first = found.iter().position(|(_, hits, _)| !is_plain(hits)).unwrap_or(found.len()).min(6);
        found.splice(first..first, files.iter().map(|i| (0, hits_in(query, &i.title), i)));
        // Files that come in late must not move the row someone went to meanwhile.
        let chosen = list.selected_row().map_or(0, |r| r.index()) as usize;
        let chosen = if again && chosen > 0 { shown.borrow().get(chosen).cloned() } else { None };
        ui::clear(&list);
        let mut doing: Vec<Do> = vec![];
        if query.starts_with(['/', '~', '$']) {
            let path = places::expand(query, &glib::home_dir());
            list.append(&row(&Item { icon: themed("folder-open-symbolic"), title: t!("Go to {path}", path = places::short(&path)), note: t!("Path").into(), english: "", keys: None, rank: 0, what: Do::Path(path.clone()) }, &[]));
            doing.push(Do::Path(path));
        }
        for (_, hits, item) in found {
            list.append(&row(item, &hits));
            doing.push(item.what.clone());
        }
        if doing.is_empty() {
            list.append(&gtk::ListBoxRow::builder().activatable(false).selectable(false).child(&gtk::Label::builder().label(t!("Nothing by that name. Press Ctrl+Shift+F to search everywhere.")).wrap(true).margin_top(28).margin_bottom(28).css_classes(["soft"]).build()).build());
        }
        let row = chosen.and_then(|c| doing.iter().position(|d| same(d, &c))).unwrap_or(0);
        shown.replace(doing);
        list.select_row(list.row_at_index(row as i32).as_ref());
        if row == 0 {
            scroll.vadjustment().set_value(0.0);
        }
    });
    list.connect_row_selected(glib::clone!(#[strong] shown, #[weak] foot, #[weak] other, move |_, row| {
        let text = match row.and_then(|r| shown.borrow().get(r.index() as usize).cloned()) {
            Some(Do::File(_)) => t!("Show in its folder"),
            Some(Do::Go(_)) => t!("Open in new tab"),
            _ => "",
        };
        other.set_label(text);
        foot.set_opacity(if text.is_empty() { 0.0 } else { 1.0 });
    }));
    fill("", &[], false);
    index::refresh(index::Want::WhenOld);
    let near = window.pane().location().folder().map_or_else(obsidra_core::index::home, Into::into);
    let used = Arc::new(Mutex::new(None::<Vec<PathBuf>>));
    let files: Rc<RefCell<Vec<Arc<Entry>>>> = Rc::default();
    let running = Rc::new(RefCell::new(Cancel::default()));
    dialog.connect_closed(glib::clone!(#[strong] running, move |_| running.borrow().cancel()));
    entry.connect_changed(move |e| {
        let query = e.text().trim().to_string();
        let cancel = Cancel::default();
        running.replace(cancel.clone()).cancel();
        // Those from the last letter that still fit stay until the new ones are there.
        let low = query.to_lowercase();
        files.borrow_mut().retain(|f| !low.is_empty() && low.split_whitespace().all(|w| f.display_name().to_lowercase().contains(w)));
        fill(&query, &files.borrow(), false);
        if query.is_empty() || query.starts_with(['/', '~', '$']) {
            return;
        }
        let (near, used, asked) = (near.clone(), used.clone(), query.clone());
        glib::spawn_future_local(glib::clone!(#[strong] fill, #[strong] files, async move {
            let stop = cancel.clone();
            let found = gio::spawn_blocking(move || {
                let mut used = used.lock().unwrap();
                let used = used.get_or_insert_with(|| recent::files(200).into_iter().map(|f| f.0.path()).collect());
                search::best(&asked, &near, used, FILES, &stop)
            });
            let Ok(Some(found)) = found.await else { return };
            if !cancel.is_cancelled() {
                let found: Vec<_> = found.into_iter().map(Arc::new).collect();
                // Often the letter changed nothing.
                if *files.borrow() != found {
                    files.replace(found);
                    fill(&query, &files.borrow(), true);
                }
            }
        }));
    });

    let run = glib::clone!(#[weak] window, #[weak] dialog, move |index: usize, new_tab: bool| {
        let Some(what) = shown.borrow().get(index).cloned() else { return };
        // A command runs once the dialog is gone: some refuse to touch files under an open one.
        let what = std::cell::RefCell::new(Some(what));
        dialog.connect_closed(glib::clone!(#[weak] window, move |_| {
            let Some(what) = what.take() else { return };
            glib::idle_add_local_once(move || match what {
                Do::Action(name) => _ = WidgetExt::activate_action(&window, &format!("win.{name}"), None),
                Do::File(entry) if new_tab => window.show_in_folder(&entry.path()),
                Do::File(entry) if entry.is_dir() => window.go(&Location::Path(entry.path())),
                Do::File(entry) => _ = glib::spawn_future_local(open_files(window, vec![entry])),
                Do::Go(at) if new_tab => window.open_tab(&at),
                Do::Go(at) => window.go(&at),
                Do::Own(index) => crate::commands::run_own(&window, index),
                Do::Workspace(name) => crate::workspaces::open(&window, &name),
                Do::Tab(index) => window.select_tab(index),
                Do::Path(path) => {
                    glib::spawn_future_local(async move {
                        if !window.go_path(&path).await {
                            window.toast(&t!("There is nothing at {path}", path = places::short(&path)));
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

fn same(a: &Do, b: &Do) -> bool {
    match (a, b) {
        (Do::Action(a), Do::Action(b)) => a == b,
        (Do::Go(a), Do::Go(b)) => a == b,
        (Do::Tab(a), Do::Tab(b)) | (Do::Own(a), Do::Own(b)) => a == b,
        (Do::File(a), Do::File(b)) => a.path() == b.path(),
        (Do::Path(a), Do::Path(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_are_meant_come_before_files() {
        let plain = |q, t| is_plain(&fuzzy(q, t).unwrap().1);
        assert!(plain("pref", "Preferences") && plain("newt", "New tab") && !plain("report", "Restore permissions or not"));
        assert_eq!(hits_in("tea INV", "Invoice tea.pdf"), [8, 9, 10, 0, 1, 2]);
    }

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
