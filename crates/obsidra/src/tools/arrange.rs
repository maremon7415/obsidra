//! Sort into folders: a messy folder's files go into subfolders, and the tree that comes of it is shown first.

use obsidra_core::{lang::{self, tr}, mark, t, tn};
use super::{folder, short};
use crate::icons;
use crate::pane::kind;
use crate::transfers;
use crate::window::Window;
use crate::settings;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::group;
use obsidra_core::meta::{self, Need};
use obsidra_core::ops::{Request, TEMP, names};
use obsidra_core::rules::{self, Rule};
use obsidra_core::{Cancel, Entry, format, list, tags};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Kind,
    Year,
    Month,
    Letter,
    Extension,
    Tag,
    Rules,
}

/// How to sort, its name, and what else there is to know about it.
const CHOICES: [(By, &str, &str); 7] = [
    (By::Kind, mark!("Kind"), mark!("Pictures, documents, music and so on")),
    (By::Year, mark!("Year"), mark!("By the last change, photos by the day they were taken")),
    (By::Month, mark!("Month"), mark!("By the last change, photos by the day they were taken")),
    (By::Letter, mark!("First letter"), mark!("Names that start with a digit or a sign share a folder")),
    (By::Extension, mark!("Extension"), mark!("Files without one stay where they are")),
    (By::Tag, mark!("Tag"), mark!("By the first tag, files without one stay where they are")),
    (By::Rules, mark!("My rules"), mark!("A file goes into the folder of the first rule it fits. Write the words as in the search: invoice, type:image, ext:zip, size:>10mb, modified:>30d.")),
];

/// Files of one folder that are named before the rest is only counted.
const NAMED: usize = 4;
/// Folders that are shown. By extension or month there can be many, but not this many.
const SHOWN: usize = 300;

#[derive(Debug)]
struct Shelf {
    name: String,
    /// The folder is there already.
    old: bool,
    files: Vec<Arc<Entry>>,
}

/// The folder a file goes to, with its place in the order. None: it stays.
fn place(e: &Entry, by: By) -> Option<(i64, String)> {
    let day = || format::local_time(meta::known(e, Need::MEDIA).and_then(|m| m.taken).unwrap_or(e.modified));
    match by {
        By::Kind => Some(kind(e)),
        By::Year => Some((0, format!("{:04}", day().tm_year + 1900))),
        By::Month => Some((0, format!("{:04}-{:02}", day().tm_year + 1900, day().tm_mon + 1))),
        By::Letter => Some(group::letter(&e.display_name())),
        By::Extension => Some(e.extension()).filter(|x| !x.is_empty()).map(|x| (0, x)),
        // Rules are about several files at once, see `plan`.
        By::Rules => None,
        By::Tag => tags::of(&e.path()).first().map(|&t| (t.into(), tr(tags::TAGS[usize::from(t)]).into())),
    }
}

/// `all` is everything in the folder, `files` what is to be sorted.
fn plan(all: &[Arc<Entry>], files: &[Arc<Entry>], by: By, own: &[Rule]) -> anyhow::Result<Vec<Shelf>> {
    let fit = if by == By::Rules { rules::fits(own, files)? } else { Vec::new() };
    let folders: HashSet<&OsString> = all.iter().filter(|e| e.is_dir()).map(|e| &e.name).collect();
    let others: HashSet<&OsString> = all.iter().filter(|e| !e.is_dir()).map(|e| &e.name).collect();
    let mut shelves: BTreeMap<(i64, String), Vec<Arc<Entry>>> = BTreeMap::new();
    for (i, e) in files.iter().enumerate() {
        let at = match by {
            By::Rules => fit[i].map(|rule| (rule as i64, own[rule].into.trim().to_owned())),
            _ => place(e, by),
        };
        if let Some(at) = at.filter(|(_, name)| names::problem(name.as_ref()).is_none()) {
            shelves.entry(at).or_default().push(e.clone());
        }
    }
    let shelf = |((_, mut name), files): ((i64, String), Vec<Arc<Entry>>)| {
        // A file can have the very name the folder would get.
        while others.contains(&OsString::from(&name)) {
            name = t!("{name} files", name);
        }
        Shelf { old: folders.contains(&OsString::from(&name)), name, files }
    };
    Ok(shelves.into_iter().map(shelf).collect())
}

/// Everything in the folder, and what of it is to be sorted.
type Files = (Vec<Arc<Entry>>, Vec<Arc<Entry>>);

fn read(root: &Path, only: Option<&HashSet<OsString>>) -> anyhow::Result<Files> {
    let all: Vec<_> = list::list_dir(root)?.into_iter().filter(|e| !e.name.as_encoded_bytes().starts_with(TEMP.as_bytes())).map(Arc::new).collect();
    // A link that says "../notes" would lead nowhere from one folder further down.
    let mut files: Vec<_> = all.iter().filter(|e| !e.is_dir() && !e.is_link && !e.is_hidden() && only.is_none_or(|o| o.contains(&e.name))).cloned().collect();
    obsidra_core::sort::sort(&mut files, Default::default());
    Ok((all, files))
}

pub fn open(window: &Window) {
    let pane = window.pane();
    // Two or more chosen files are what is meant, and otherwise the whole folder.
    let picked = pane.selected();
    let here = pane.location();
    let (Some(root), only) = (match here.folder() {
        Some(here) if picked.len() > 1 && picked.iter().all(|e| *e.dir == *here && !e.is_dir()) => (Some(here.to_owned()), Some(picked.iter().map(|e| e.name.clone()).collect::<HashSet<_>>())),
        _ => (folder(window), None),
    }) else {
        return;
    };

    let choices = gtk::Box::builder().css_classes(["linked", "levels"]).homogeneous(true).build();
    let note = gtk::Label::builder().css_classes(["soft", "caption"]).xalign(0.0).wrap(true).build();
    let head = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["cleanup-head"]).build();
    head.append(&choices);
    head.append(&note);
    let saved = settings::get().rules.clone();
    let own = Rc::new(RefCell::new(if saved.is_empty() { starting_rules() } else { saved }));
    let editor = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).visible(false).build();
    head.append(&editor);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["arrange-list"]).build();
    list.update_property(&[gtk::accessible::Property::Label(t!("The folders this makes"))]);
    let nothing = adw::StatusPage::builder().icon_name("obsidra-arrange-symbolic").css_classes(["compact"]).build();
    let stack = gtk::Stack::builder().vexpand(true).build();
    stack.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("wait"));
    stack.add_named(&gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).build(), Some("tree"));
    stack.add_named(&nothing, Some("nothing"));
    let sum = gtk::Label::builder().xalign(0.0).hexpand(true).wrap(true).css_classes(["soft"]).build();
    let go = gtk::Button::builder().label(t!("Sort")).css_classes(["suggested-action", "pill"]).valign(gtk::Align::Center).sensitive(false).build();
    let foot = gtk::Box::builder().spacing(12).css_classes(["tool-foot"]).build();
    foot.append(&sum);
    foot.append(&go);
    let whole = gtk::Box::new(gtk::Orientation::Vertical, 0);
    whole.append(&head);
    whole.append(&stack);
    let page = adw::ToolbarView::builder().content(&whole).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Sort into folders"), &short(&root))).build());
    page.add_bottom_bar(&foot);
    let dialog = adw::Dialog::builder().title(t!("Sort into folders")).content_width(620).content_height(620).child(&page).default_widget(&go).build();
    let cancel = Cancel::default();
    dialog.connect_closed(glib::clone!(#[strong] cancel, #[strong] own, move |_| {
        cancel.cancel();
        let own = own.borrow().clone();
        if own != starting_rules() && own != settings::get().rules {
            settings::update(|s| s.rules = own);
        }
    }));

    let read_in: Rc<RefCell<Option<Arc<Files>>>> = Rc::default();
    let pairs: Rc<RefCell<Vec<(PathBuf, PathBuf)>>> = Rc::default();
    let (by, turn) = (Rc::new(Cell::new(By::Kind)), Rc::new(Cell::new(0)));
    let show = Rc::new(glib::clone!(#[strong] by, #[strong] turn, #[strong] pairs, #[strong] read_in, #[strong] root, #[strong] cancel, #[strong] own, #[weak] editor, #[weak] note, #[weak] list, #[weak] stack, #[weak] nothing, #[weak] sum, #[weak] go, move || {
        note.set_label(tr(CHOICES.iter().find(|c| c.0 == by.get()).expect("every way has a note").2));
        editor.set_visible(by.get() == By::Rules);
        turn.set(turn.get() + 1);
        let (mine, by, own) = (turn.get(), by.get(), own.borrow().clone());
        let Some(files) = read_in.borrow().clone() else { return };
        glib::spawn_future_local(glib::clone!(#[strong] turn, #[strong] pairs, #[strong] root, #[strong] cancel, #[weak] note, async move {
            let work = files.clone();
            let shelves = gio::spawn_blocking(move || {
                if matches!(by, By::Year | By::Month) {
                    meta::learn(&work.1, Need::MEDIA, None, &cancel);
                }
                plan(&work.0, &work.1, by, &own)
            }).await.unwrap_or_else(|_| Ok(Vec::new()));
            if turn.get() != mine {
                return;
            }
            // A mistake in the words of a rule is said in place of the note, and nothing moves.
            let shelves = shelves.unwrap_or_else(|e| {
                note.set_label(&format!("{e:#}"));
                Vec::new()
            });
            let moved: usize = shelves.iter().map(|s| s.files.len()).sum();
            let stay = files.1.len() - moved;
            list.remove_all();
            shelves.iter().take(SHOWN).for_each(|s| list.append(&row(s)));
            if shelves.len() > SHOWN {
                list.append(&words(&tn!("and {n} folder more", "and {n} folders more", n = shelves.len() - SHOWN)));
            }
            pairs.replace(shelves.iter().flat_map(|s| s.files.iter().map(|f| (f.path(), root.join(&s.name).join(&f.name)))).collect());
            let (title, text) = if files.1.is_empty() { (t!("No files to sort"), t!("Folders, links and hidden files stay where they are.")) } else { (t!("Nothing would move"), t!("None of these files has what it takes to be sorted this way.")) };
            nothing.set_title(title);
            nothing.set_description(Some(text));
            stack.set_visible_child_name(if moved > 0 { "tree" } else { "nothing" });
            let folders = tn!("{n} folder", "{n} folders", n = shelves.len());
            sum.set_label(&match (moved, stay) {
                (0, _) => String::new(),
                (n, 0) => tn!("{n} file goes into {folders}", "{n} files go into {folders}", n = n, folders),
                (n, s) => tn!("{n} file goes into {folders}, {stay} stay", "{n} files go into {folders}, {stay} stay", n = n, folders, stay = lang::number(s as u64)),
            });
            go.set_sensitive(moved > 0);
        }));
    }));
    let mut first: Option<gtk::ToggleButton> = None;
    for (way, name, _) in CHOICES {
        let button = gtk::ToggleButton::builder().label(tr(name)).active(way == By::Kind).build();
        button.set_group(first.as_ref());
        first.get_or_insert(button.clone());
        choices.append(&button);
        button.connect_toggled(glib::clone!(#[strong] by, #[strong] show, move |b| if b.is_active() {
            by.set(way);
            show();
        }));
    }
    fill_editor(&editor, &own, &show);
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, #[strong] pairs, move |_| {
        dialog.close();
        transfers::start(&window, Request::Sort(pairs.take()));
    }));
    show();
    dialog.present(Some(window));
    go.grab_focus();
    glib::spawn_future_local(glib::clone!(#[weak] stack, #[weak] nothing, async move {
        match gio::spawn_blocking(move || read(&root, only.as_ref())).await {
            Ok(Ok(files)) => {
                read_in.replace(Some(Arc::new(files)));
                show();
            }
            Ok(Err(e)) => {
                nothing.set_title(t!("This folder could not be read"));
                nothing.set_description(Some(&format!("{e:#}")));
                stack.set_visible_child_name("nothing");
            }
            Err(_) => {}
        }
    }));
}

fn starting_rules() -> Vec<Rule> {
    [("type:image", t!("Pictures")), ("ext:zip,7z,rar,gz,xz,zst", t!("Archives")), ("modified:>30d", t!("Older than a month"))].map(|(when, into)| Rule { when: when.into(), into: into.into() }).into()
}

/// One line for each rule: the words, the folder, and a button that drops it.
fn fill_editor(editor: &gtk::Box, own: &Rc<RefCell<Vec<Rule>>>, show: &Rc<impl Fn() + 'static>) {
    while let Some(child) = editor.first_child() {
        editor.remove(&child);
    }
    let lines = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    for (at, rule) in own.borrow().iter().enumerate() {
        let line = gtk::Box::builder().spacing(8).build();
        let field = |text: &str, hint: &str, into: bool| {
            let field = gtk::Entry::builder().text(text).placeholder_text(hint).hexpand(true).build();
            field.update_property(&[gtk::accessible::Property::Label(hint)]);
            field.connect_changed(glib::clone!(#[strong] own, #[strong] show, move |f| {
                if let Some(rule) = own.borrow_mut().get_mut(at) {
                    if into { rule.into = f.text().into() } else { rule.when = f.text().into() }
                }
                show();
            }));
            field
        };
        line.append(&field(&rule.when, t!("Words of a search"), false));
        line.append(&gtk::Image::from_icon_name(if line.direction() == gtk::TextDirection::Rtl { "go-previous-symbolic" } else { "go-next-symbolic" }));
        line.append(&field(&rule.into, t!("Name of the folder"), true));
        let drop = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text(t!("Remove this rule")).css_classes(["flat"]).build();
        drop.connect_clicked(glib::clone!(#[weak] editor, #[strong] own, #[strong] show, move |_| {
            own.borrow_mut().remove(at);
            fill_editor(&editor, &own, &show);
            show();
        }));
        line.append(&drop);
        lines.append(&line);
    }
    editor.append(&gtk::ScrolledWindow::builder().child(&lines).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(200).build());
    let add = gtk::Button::builder().label(t!("Add a rule")).halign(gtk::Align::Start).css_classes(["flat"]).build();
    add.connect_clicked(glib::clone!(#[weak] editor, #[strong] own, #[strong] show, move |_| {
        own.borrow_mut().push(Rule::default());
        fill_editor(&editor, &own, &show);
    }));
    editor.append(&add);
}

fn words(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["soft", "caption", "arrange-more"]).build()
}

/// A folder and the first files in it, as a small tree.
fn row(shelf: &Shelf) -> gtk::ListBoxRow {
    let name = gtk::Label::builder().label(&shelf.name).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).css_classes(["heading"]).build();
    let count = gtk::Label::builder().label(tn!("{n} file", "{n} files", n = shelf.files.len())).hexpand(true).xalign(0.0).css_classes(["soft"]).build();
    let head = gtk::Box::builder().spacing(10).build();
    head.append(&icons::image(icons::Icon::Folder(None), 24));
    head.append(&name);
    head.append(&count);
    if !shelf.old {
        head.append(&gtk::Label::builder().label(t!("New folder")).css_classes(["badge"]).valign(gtk::Align::Center).build());
    }
    let tree = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["arrange-files"]).build();
    // One more name takes no more room than "and 1 more".
    let named = if shelf.files.len() == NAMED + 1 { NAMED + 1 } else { NAMED };
    for file in shelf.files.iter().take(named) {
        let line = gtk::Box::builder().spacing(8).build();
        line.append(&icons::image(icons::of(file), 16));
        line.append(&gtk::Label::builder().label(&*file.display_name()).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build());
        tree.append(&line);
    }
    if shelf.files.len() > named {
        tree.append(&words(&t!("and {more} more", more = lang::number((shelf.files.len() - named) as u64))));
    }
    let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
    all.append(&head);
    all.append(&tree);
    gtk::ListBoxRow::builder().child(&all).activatable(false).build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_messy_folder() {
        let t = tempfile::tempdir().unwrap();
        for f in ["b.pdf", "a.PDF", "txt", "7.txt", "plain", ".hidden.txt"] {
            std::fs::write(t.path().join(f), "").unwrap();
        }
        std::fs::create_dir(t.path().join("pdf")).unwrap();
        std::os::unix::fs::symlink("../x", t.path().join("link.pdf")).unwrap();
        let (all, files) = read(t.path(), None).unwrap();
        let show = |by| plan(&all, &files, by, &[]).unwrap().into_iter().map(|s| (s.name, s.old, s.files.iter().map(|f| f.display_name().into_owned()).collect::<Vec<_>>().join(" "))).collect::<Vec<_>>();
        let text = |n: &str, old, f: &str| (n.to_string(), old, f.to_string());
        // "txt" is a file here, so the folder gets another name.
        assert_eq!(show(By::Extension), [text("pdf", true, "a.PDF b.pdf"), text("txt files", false, "7.txt")]);
        assert_eq!(show(By::Letter), [text("0 to 9", false, "7.txt"), text("A", false, "a.PDF"), text("B", false, "b.pdf"), text("P", false, "plain"), text("T", false, "txt")]);
        assert_eq!(show(By::Year).len(), 1);
        assert_eq!(read(t.path(), Some(&["7.txt".into()].into())).unwrap().1.len(), 1);
    }
}
