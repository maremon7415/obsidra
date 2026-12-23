//! Changing which pages a PDF has: turned, moved, gone, or in from other files. Nothing is written until it is saved.

use super::{Paged, save};
use crate::chooser::{self, What};
use crate::pages::write::{Leaf, Plan};
use crate::pages::{self, Book, More, Opened};
use crate::thumbs::sandbox::Desk;
use crate::viewer::{Done, picture};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::ops::{self, Undo};
use obsidra_core::{Cancel, paper, t};
use std::path::PathBuf;
use std::rc::Rc;

/// A file that pages come from.
struct Origin {
    path: PathBuf,
    password: String,
    book: Rc<Book>,
    sizes: Vec<[f32; 2]>,
}

#[derive(Default)]
pub struct Change {
    /// The first is the file that is open.
    files: Vec<Origin>,
    now: Vec<Leaf>,
    undo: Vec<Vec<Leaf>>,
    redo: Vec<Vec<Leaf>>,
    saved: Vec<Leaf>,
}

impl Change {
    pub fn is_unsaved(&self) -> bool {
        self.now != self.saved
    }

    pub fn forget(&mut self) {
        self.saved = self.now.clone();
    }

    pub fn can_undo(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }

    /// For saving some of these pages, or all.
    pub fn plan(&self, leaves: Option<Vec<Leaf>>) -> Plan {
        let mut leaves = leaves.unwrap_or_else(|| self.now.clone());
        // Files that nothing is taken from any more stay out of it.
        let used: Vec<usize> = (0..self.files.len()).filter(|f| *f == 0 || leaves.iter().any(|l| l.file == *f)).collect();
        leaves.iter_mut().for_each(|l| l.file = used.iter().position(|f| *f == l.file).unwrap_or(0));
        Plan { files: used.iter().map(|f| (self.files[*f].path.clone(), self.files[*f].password.clone())).collect(), leaves, names: vec![] }
    }

    pub fn leaves(&self, pages: &[usize]) -> Vec<Leaf> {
        pages.iter().filter_map(|p| self.now.get(*p).copied()).collect()
    }
}

/// These pages, in front of the one at `gap`. Also says where they are then.
fn moved<T: Copy>(all: &[T], pages: &[usize], gap: usize) -> (Vec<T>, std::ops::Range<usize>) {
    let take: Vec<T> = pages.iter().filter_map(|p| all.get(*p).copied()).collect();
    let mut rest: Vec<T> = all.iter().enumerate().filter(|(i, _)| !pages.contains(i)).map(|(_, t)| *t).collect();
    let at = (gap - pages.iter().filter(|p| **p < gap).count()).min(rest.len());
    rest.splice(at..at, take.iter().copied());
    (rest, at..at + take.len())
}

impl Paged {
    /// The file was opened, so there is nothing to undo.
    pub(super) fn begin(&self, book: &Rc<Book>, sizes: &[[f32; 2]]) {
        let Some(frame) = self.frame.upgrade() else { return };
        let now: Vec<Leaf> = (0..sizes.len()).map(|page| Leaf { file: 0, page, turn: 0 }).collect();
        let main = Origin { path: frame.path(), password: self.password.borrow().clone(), book: book.clone(), sizes: sizes.to_vec() };
        self.change.replace(Change { files: vec![main], saved: now.clone(), now, ..Change::default() });
        frame.unnotice("changed");
        self.enable();
    }

    /// Whether pages can be changed at all.
    pub(super) fn may_change(&self) -> bool {
        self.kind == pages::Kind::Pdf && self.book.borrow().is_some() && self.more.borrow().fixed.is_none()
    }

    fn apply(&self, leaves: Vec<Leaf>) {
        {
            let mut change = self.change.borrow_mut();
            if leaves == change.now {
                return;
            }
            let before = std::mem::replace(&mut change.now, leaves);
            change.undo.push(before);
            change.redo.clear();
        }
        self.show_leaves();
    }

    pub(super) fn step(&self, back: bool) {
        {
            let change = &mut *self.change.borrow_mut();
            let (from, to) = if back { (&mut change.undo, &mut change.redo) } else { (&mut change.redo, &mut change.undo) };
            let Some(leaves) = from.pop() else { return };
            to.push(std::mem::replace(&mut change.now, leaves));
        }
        self.show_leaves();
    }

    fn show_leaves(&self) {
        let (books, leaves, sizes) = {
            let change = self.change.borrow();
            let size = |l: &Leaf| change.files[l.file].sizes.get(l.page).map_or([600.0; 2], |s| if l.turn % 2 == 1 { [s[1], s[0]] } else { *s });
            (change.files.iter().map(|f| f.book.clone()).collect::<Vec<_>>(), change.now.clone(), change.now.iter().map(size).collect::<Vec<_>>())
        };
        // Matches lie elsewhere now.
        self.search.set(self.search.get() + 1);
        self.searched.set(None);
        self.words.take();
        for view in [&self.view, &self.side.small] {
            view.arrange_leaves(books.clone(), leaves.clone(), sizes.clone());
        }
        self.tell_more();
        self.enable();
        self.moved();
    }

    /// Contents and names of the pages, for where they are now.
    pub(super) fn tell_more(&self) {
        let shown = {
            let (more, change) = (self.more.borrow(), self.change.borrow());
            let place = |page: usize| change.now.iter().position(|l| (l.file, l.page) == (0, page));
            let labels = if more.labels.is_empty() { vec![] } else { change.now.iter().map(|l| if l.file == 0 { more.labels.get(l.page).cloned().unwrap_or_default() } else { t!("New").into() }).collect() };
            let mut outline = more.outline.clone();
            if change.now != change.saved {
                outline.iter_mut().for_each(|m| m.page = m.page.and_then(place));
            }
            More { labels, outline, ..More::default() }
        };
        self.view.set_labels(shown.labels.clone());
        self.side.set(&shown);
        self.labels.replace(shown.labels);
    }

    /// The chosen pages, or the one in front.
    fn chosen(&self) -> Vec<usize> {
        let chosen = self.side.small.chosen();
        if chosen.is_empty() { vec![self.view.now()] } else { chosen }
    }

    pub(super) fn turn_pages(&self, by: u8) {
        let mut leaves = self.change.borrow().now.clone();
        for page in self.chosen() {
            if let Some(leaf) = leaves.get_mut(page) {
                leaf.turn = (leaf.turn + by) % 4;
            }
        }
        self.apply(leaves);
    }

    pub(super) fn delete_pages(&self) {
        let chosen = self.chosen();
        let mut leaves = self.change.borrow().now.clone();
        if chosen.len() >= leaves.len() {
            return self.toast(t!("A document needs at least one page"));
        }
        let mut at = 0;
        leaves.retain(|_| { at += 1; !chosen.contains(&(at - 1)) });
        self.side.small.choose([]);
        self.apply(leaves);
    }

    pub(super) fn move_pages(&self, gap: usize) {
        let (leaves, place) = moved(&self.change.borrow().now, &self.side.small.chosen(), gap);
        self.apply(leaves);
        self.side.small.choose(place);
    }

    fn toast(&self, text: &str) {
        if let Some(frame) = self.frame.upgrade() {
            frame.toast(text);
        }
    }

    // ---- pages from elsewhere

    pub(super) fn ask_for_pages(self: &Rc<Self>) {
        let me = self.clone();
        glib::spawn_future_local(async move {
            let Some(frame) = me.frame.upgrade() else { return };
            let question = chooser::Ask { what: What::Files, title: t!("Add pages of PDFs, or pictures").into(), accept: t!("_Add").into(), filter: Some(crate::tools::join::filter()), app: "obsidra:add-pages".into(), ..Default::default() };
            let Some(answer) = chooser::ask(&frame.window, question).await else { return };
            let gap = me.chosen().last().map_or(0, |p| p + 1);
            me.insert(answer.paths, gap).await;
        });
    }

    pub(super) async fn insert(self: Rc<Self>, paths: Vec<PathBuf>, gap: usize) {
        let Some(frame) = self.frame.upgrade() else { return };
        if !self.may_change() || self.busy.borrow().is_some() {
            return;
        }
        self.busy.replace(Some(t!("Reading the new pages…").into()));
        frame.refresh();
        let opening = self.opening.get();
        let (mut origins, mut bad) = (vec![], vec![]);
        for path in paths {
            let name = ops::name_of(&path).to_string_lossy().into_owned();
            match read(path).await {
                Ok(origin) => origins.push(origin),
                Err(why) => bad.push(t!("“{name}” can’t be added. {why}", name, why)),
            }
        }
        self.busy.take();
        // Meanwhile it may show another file.
        if self.opening.get() != opening {
            return;
        }
        if !origins.is_empty() {
            let (mut leaves, mut new) = (self.change.borrow().now.clone(), vec![]);
            for origin in origins {
                let mut change = self.change.borrow_mut();
                let file = change.files.len();
                new.extend((0..origin.sizes.len()).map(|page| Leaf { file, page, turn: 0 }));
                change.files.push(origin);
            }
            let (gap, count) = (gap.min(leaves.len()), new.len());
            leaves.splice(gap..gap, new);
            self.apply(leaves);
            self.side.small.choose(gap..gap + count);
            self.view.go(gap, 0.0, true);
        }
        frame.refresh();
        if let Some(why) = bad.first() {
            frame.toast(why);
        }
    }

    // ---- saving

    pub(super) fn save_change(self: &Rc<Self>, to: Option<PathBuf>, done: Done) {
        let Some(frame) = self.frame.upgrade() else { return done(false) };
        if self.busy.borrow().is_some() {
            return done(false);
        }
        if to.is_none() && !self.change.borrow().is_unsaved() {
            return done(true);
        }
        let plan = self.change.borrow().plan(None);
        self.busy.replace(Some(t!("Saving…").into()));
        self.all.set_sensitive(false);
        frame.refresh();
        let me = self.clone();
        glib::spawn_future_local(async move {
            let over = to.is_none();
            let saved = gio::spawn_blocking(move || plan.save(to.as_deref(), &Cancel::default())).await;
            me.busy.take();
            me.all.set_sensitive(true);
            match saved {
                Ok(Ok(steps)) => {
                    if over {
                        let change = &mut *me.change.borrow_mut();
                        change.saved = change.now.clone();
                    }
                    frame.refresh();
                    done(true);
                    if over {
                        let name = ops::name_of(&frame.path()).to_string_lossy().into_owned();
                        frame.saved(&name, Undo { label: t!("Change “{name}”", name), steps });
                        if !frame.closing.get() {
                            me.adopt.set(true);
                            me.open(me.password.borrow().clone(), false);
                        }
                    }
                }
                Ok(Err(why)) => {
                    frame.refresh();
                    frame.toast(&t!("The document was not saved. {why}", why));
                    done(false);
                }
                Err(_) => {
                    frame.refresh();
                    frame.toast(t!("The document was not saved. Something went wrong on the way."));
                    done(false);
                }
            }
        });
    }

    /// Saves the chosen pages as a file of their own.
    pub(super) fn take_out(self: &Rc<Self>) {
        let pages = self.chosen();
        let me = self.clone();
        glib::spawn_future_local(async move { save::take_out(&me, pages, true).await });
    }

    pub(super) fn page_menu(&self, x: f64, y: f64) {
        let menu = gio::Menu::new();
        let section = |items: &[(&str, &str)]| {
            let part = gio::Menu::new();
            items.iter().for_each(|(label, action)| part.append(Some(label), Some(&format!("pages.{action}"))));
            menu.append_section(None, &part);
        };
        section(&[(t!("Turn left"), "page-left"), (t!("Turn right"), "page-right")]);
        section(&[(t!("Save as a new PDF…"), "page-take"), (t!("Add pages after…"), "page-add")]);
        section(&[(t!("Delete"), "page-delete")]);
        let popover = gtk::PopoverMenu::builder().menu_model(&menu).has_arrow(false).halign(gtk::Align::Start).pointing_to(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)).build();
        popover.set_parent(&self.side.widget);
        let point = self.side.small.compute_point(&self.side.widget, &gtk::graphene::Point::new(x as f32, y as f32));
        if let Some(p) = point {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(p.x() as i32, p.y() as i32, 1, 1)));
        }
        // The action runs after it closed.
        popover.connect_closed(|p| { let p = p.clone(); glib::idle_add_local_once(move || p.unparent()); });
        popover.popup();
    }
}

/// Opens another PDF, or makes one of a picture.
async fn read(path: PathBuf) -> Result<Origin, String> {
    let shown = path.clone();
    let made = gio::spawn_blocking(move || -> anyhow::Result<(PathBuf, Option<Desk>)> {
        if crate::tools::join::is_pdf(&path) {
            return Ok((path, None));
        }
        let desk = Desk::new().ok_or_else(|| anyhow::anyhow!(t!("There is no room to work in.")))?;
        let to = desk.at("picture.pdf");
        paper::of_picture(&path, &to, picture::load::pixels, &Cancel::default())?;
        Ok((to, Some(desk)))
    }).await;
    let (path, desk) = made.map_err(|_| t!("It may be damaged.").to_owned())?.map_err(|e| format!("{e}."))?;
    let book = Rc::new(Book::new(&path, pages::Kind::Pdf, desk));
    match book.open("").await {
        Opened::Ready(sizes) => match book.more(0).await.fixed {
            Some(why) => Err(why),
            None => Ok(Origin { path, password: String::new(), book, sizes }),
        },
        Opened::Locked { .. } => Err(t!("It needs a password.").into()),
        _ => Err(if crate::tools::join::is_pdf(&shown) { t!("It may be damaged.") } else { t!("It is no picture that can be read.") }.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::moved;

    #[test]
    fn pages_that_are_moved() {
        let all = ['a', 'b', 'c', 'd', 'e'];
        let after = |pages: &[usize], gap| { let (all, at) = moved(&all, pages, gap); (all.iter().collect::<String>(), at) };
        assert_eq!(after(&[0], 3), ("bcade".into(), 2..3));
        assert_eq!(after(&[1, 3], 0), ("bdace".into(), 0..2));
        assert_eq!(after(&[1, 3], 5), ("acebd".into(), 3..5));
        assert_eq!(after(&[2], 2), ("abcde".into(), 2..3), "dropped where it was");
        assert_eq!(after(&[1, 2], 2), ("abcde".into(), 1..3));
    }
}
