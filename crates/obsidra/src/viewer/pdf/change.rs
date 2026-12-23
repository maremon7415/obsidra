//! Changing which pages a PDF has: turned, moved, gone, or in from other files. Nothing is written until it is saved.

use super::{Paged, faces, save};
use crate::chooser::{self, What};
use crate::pages::notes::{Field, FieldKind, Key};
use crate::pages::write::notes::{Edit, Fill};
use crate::pages::write::{Leaf, Plan};
use crate::pages::{self, Book, More, Opened};
use crate::thumbs::sandbox::Desk;
use crate::viewer::{Done, picture};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::ops::{self, Undo};
use obsidra_core::{Cancel, paper, t};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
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
    /// What was done to single pages; a leaf says which it has. They stay, for going back.
    pub(super) edits: Vec<Edit>,
    pub(super) fields: Rc<Vec<Field>>,
    pub(super) now: State,
    undo: Vec<State>,
    redo: Vec<State>,
    saved: State,
}

#[derive(Clone, Default, PartialEq)]
pub struct State {
    pub leaves: Vec<Leaf>,
    /// What is written in the fields of the file, where it is something else than before.
    pub fills: BTreeMap<Key, String>,
}

/// A plan, and the fields whose look has to be drawn first.
pub struct Work {
    plan: Plan,
    boxes: Vec<(Field, String)>,
}

impl Work {
    /// For a thread that may wait.
    pub fn save(mut self, to: Option<&Path>, cancel: &Cancel) -> anyhow::Result<Vec<ops::Step>> {
        let desk = if self.boxes.is_empty() { None } else { Desk::new() };
        if !self.boxes.is_empty() {
            let file = desk.as_ref().ok_or_else(|| anyhow::anyhow!(t!("There is no room to work in.")))?.at("fields.pdf");
            faces::write(&self.boxes, &file)?;
            self.plan.faces = Some(file);
        }
        self.plan.save(to, cancel)
    }
}

/// Pages as they look with what was done to them, until it is saved.
pub(super) struct Preview {
    book: Rc<Book>,
    /// Where each page of a file is in it, and which look that is.
    pages: HashMap<(usize, usize), (usize, u64)>,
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
    pub fn plan(&self, leaves: Option<Vec<Leaf>>) -> Work {
        let mut leaves = leaves.unwrap_or_else(|| self.now.leaves.clone());
        // Files that nothing is taken from any more stay out of it.
        let used: Vec<usize> = (0..self.files.len()).filter(|f| *f == 0 || leaves.iter().any(|l| l.file == *f)).collect();
        leaves.iter_mut().for_each(|l| l.file = used.iter().position(|f| *f == l.file).unwrap_or(0));
        let mut edits = vec![];
        for edit in leaves.iter_mut().filter_map(|l| l.edit.as_mut()) {
            edits.push(self.edits[*edit].clone());
            *edit = edits.len() - 1;
        }
        let (mut fills, mut boxes) = (vec![], vec![]);
        for (id, value) in &self.now.fills {
            let mine: Vec<&Field> = self.fields.iter().filter(|f| f.id == *id).collect();
            let button = mine.iter().any(|f| f.kind == FieldKind::Check);
            let mut faces = vec![];
            for field in mine.iter().filter(|_| !button) {
                faces.push((field.widget, boxes.len()));
                boxes.push(((*field).clone(), value.clone()));
            }
            fills.push(Fill { id: *id, value: value.clone(), button, faces });
        }
        let files = used.iter().map(|f| (self.files[*f].path.clone(), self.files[*f].password.clone())).collect();
        Work { plan: Plan { files, leaves, edits, fills, ..Plan::default() }, boxes }
    }

    /// The pages that do not look as in their file, and a number for their look.
    fn looks(&self) -> Vec<(usize, Leaf, u64)> {
        (0..self.now.leaves.len()).filter_map(|at| Some((at, self.now.leaves[at], self.look(at)?))).collect()
    }

    /// Which look a page has, when it is not the one of its file.
    pub(super) fn look(&self, page: usize) -> Option<u64> {
        let leaf = self.now.leaves.get(page)?;
        let filled: Vec<_> = self.fields.iter().filter(|f| leaf.file == 0 && f.page == leaf.page).filter_map(|f| self.now.fills.get_key_value(&f.id)).collect();
        (leaf.edit.is_some() || !filled.is_empty()).then(|| {
            let mut hash = DefaultHasher::new();
            (leaf.edit, filled).hash(&mut hash);
            hash.finish().max(1)
        })
    }

    pub(super) fn edit_of(&self, page: usize) -> Option<&Edit> {
        self.edits.get(self.now.leaves.get(page)?.edit?)
    }

    pub(super) fn value(&self, field: &Field) -> String {
        self.now.fills.get(&field.id).unwrap_or(&field.value).clone()
    }

    pub fn leaves(&self, pages: &[usize]) -> Vec<Leaf> {
        pages.iter().filter_map(|p| self.now.leaves.get(*p).copied()).collect()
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
        let now: Vec<Leaf> = (0..sizes.len()).map(|page| Leaf { page, ..Leaf::default() }).collect();
        let main = Origin { path: frame.path(), password: self.password.borrow().clone(), book: book.clone(), sizes: sizes.to_vec() };
        let now = State { leaves: now, ..State::default() };
        self.change.replace(Change { files: vec![main], saved: now.clone(), now, ..Change::default() });
        self.preview.take();
        self.marks.forget();
        frame.unnotice("changed");
        self.enable();
    }

    /// Whether pages can be changed at all.
    pub(super) fn may_change(&self) -> bool {
        self.kind == pages::Kind::Pdf && self.book.borrow().is_some() && self.more.borrow().fixed.is_none()
    }

    fn apply(&self, leaves: Vec<Leaf>) {
        let fills = self.change.borrow().now.fills.clone();
        self.put_state(State { leaves, fills });
    }

    pub(super) fn put_state(&self, state: State) {
        self.marks.picked_none();
        let before = {
            let mut change = self.change.borrow_mut();
            if state == change.now {
                return;
            }
            let before = std::mem::replace(&mut change.now, state);
            change.undo.push(before.clone());
            change.redo.clear();
            before
        };
        self.show_state(&before);
        if self.more.borrow().signed && let Some(frame) = self.frame.upgrade() {
            frame.notice("signed", t!("Somebody has signed this document. The signature is not valid any more once you save a change."), vec![]);
        }
    }

    fn show_state(&self, before: &State) {
        let same = {
            let now = &self.change.borrow().now.leaves;
            now.len() == before.leaves.len() && now.iter().zip(&before.leaves).all(|(a, b)| (a.file, a.page, a.turn) == (b.file, b.page, b.turn))
        };
        if same {
            self.enable();
            self.refresh();
        } else {
            self.show_leaves();
        }
        self.redraw();
    }

    /// Shows pages with marks and filled in fields as they are going to be: written into a small file by the same
    /// process that saves, and drawn like every page.
    fn redraw(&self) {
        let round = self.previewing.get() + 1;
        self.previewing.set(round);
        let wanted = self.change.borrow().looks();
        let ready = wanted.is_empty() || self.preview.borrow().as_ref().is_some_and(|p| wanted.iter().all(|(_, l, look)| p.pages.get(&(l.file, l.page)).is_some_and(|has| has.1 == *look)));
        if ready {
            self.lay(true);
            if wanted.is_empty() {
                self.preview.take();
            }
            return;
        }
        // Pages in new places keep what they show.
        self.lay(false);
        let (work, password) = {
            let change = self.change.borrow();
            let leaves: Vec<Leaf> = wanted.iter().map(|(_, l, _)| Leaf { turn: 0, ..*l }).collect();
            let secret = leaves.iter().map(|l| &change.files[l.file].password).find(|p| !p.is_empty()).cloned().unwrap_or_default();
            let on: Vec<usize> = leaves.iter().filter(|l| l.file == 0).map(|l| l.page).collect();
            let mut work = change.plan(Some(leaves));
            work.plan.screen = true;
            // A field can have boxes on other pages too.
            let all = std::mem::take(&mut work.boxes);
            for fill in &mut work.plan.fills {
                fill.faces.retain_mut(|(_, at)| {
                    let here = on.contains(&all[*at].0.page);
                    if here {
                        work.boxes.push(all[*at].clone());
                        *at = work.boxes.len() - 1;
                    }
                    here
                });
            }
            work.plan.fills.retain(|f| change.fields.iter().any(|field| field.id == f.id && on.contains(&field.page)));
            (work, secret)
        };
        let Some(me) = self.me.get().and_then(std::rc::Weak::upgrade) else { return };
        glib::spawn_future_local(async move {
            let made = gio::spawn_blocking(move || -> anyhow::Result<(PathBuf, Desk)> {
                let desk = Desk::new().ok_or_else(|| anyhow::anyhow!(t!("There is no room to work in.")))?;
                let to = desk.at("look.pdf");
                work.save(Some(&to), &Cancel::default())?;
                Ok((to, desk))
            }).await;
            if me.previewing.get() != round {
                return;
            }
            let why = match made {
                Ok(Ok((path, desk))) => {
                    let book = Rc::new(Book::new(&path, pages::Kind::Pdf, Some(desk)));
                    let opened = matches!(book.open(&password).await, Opened::Ready(sizes) if sizes.len() == wanted.len());
                    if me.previewing.get() != round {
                        return;
                    }
                    if opened {
                        me.preview.replace(Some(Preview { book, pages: wanted.iter().enumerate().map(|(i, (_, l, look))| ((l.file, l.page), (i, *look))).collect() }));
                        return me.lay(true);
                    }
                    t!("It may be damaged.").to_owned()
                }
                Ok(Err(why)) => format!("{why:#}"),
                Err(_) => t!("Something went wrong on the way.").to_owned(),
            };
            // What can't be shown could not be saved either.
            me.step(true);
            me.change.borrow_mut().redo.clear();
            me.enable();
            me.toast(&t!("This can’t be put into this document. {why}", why));
        });
    }

    fn lay(&self, done: bool) {
        let drawn = {
            let (change, preview) = (self.change.borrow(), self.preview.borrow());
            match &*preview {
                Some(p) => change.looks().into_iter().filter_map(|(at, l, _)| p.pages.get(&(l.file, l.page)).map(|(page, look)| (at, (p.book.clone(), *page, *look)))).collect(),
                None => HashMap::new(),
            }
        };
        for view in [&self.view, &self.side.small] {
            view.set_drawn(drawn.clone());
        }
        if done {
            self.marks_shown();
            self.view.queue_draw();
        }
    }

    pub(super) fn step(&self, back: bool) {
        let before = {
            let change = &mut *self.change.borrow_mut();
            let (from, to) = if back { (&mut change.undo, &mut change.redo) } else { (&mut change.redo, &mut change.undo) };
            let Some(state) = from.pop() else { return };
            let before = std::mem::replace(&mut change.now, state);
            to.push(before.clone());
            before
        };
        self.pick(None);
        self.show_state(&before);
    }

    fn show_leaves(&self) {
        let (books, leaves, sizes) = {
            let change = self.change.borrow();
            let size = |l: &Leaf| change.files[l.file].sizes.get(l.page).map_or([600.0; 2], |s| if l.turn % 2 == 1 { [s[1], s[0]] } else { *s });
            (change.files.iter().map(|f| f.book.clone()).collect::<Vec<_>>(), change.now.leaves.clone(), change.now.leaves.iter().map(size).collect::<Vec<_>>())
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
            let place = |page: usize| change.now.leaves.iter().position(|l| (l.file, l.page) == (0, page));
            let labels = if more.labels.is_empty() { vec![] } else { change.now.leaves.iter().map(|l| if l.file == 0 { more.labels.get(l.page).cloned().unwrap_or_default() } else { t!("New").into() }).collect() };
            let mut outline = more.outline.clone();
            if change.now.leaves != change.saved.leaves {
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
        let mut leaves = self.change.borrow().now.leaves.clone();
        for page in self.chosen() {
            if let Some(leaf) = leaves.get_mut(page) {
                leaf.turn = (leaf.turn + by) % 4;
            }
        }
        self.apply(leaves);
    }

    pub(super) fn delete_pages(&self) {
        let chosen = self.chosen();
        let mut leaves = self.change.borrow().now.leaves.clone();
        if chosen.len() >= leaves.len() {
            return self.toast(t!("A document needs at least one page"));
        }
        let mut at = 0;
        leaves.retain(|_| { at += 1; !chosen.contains(&(at - 1)) });
        self.side.small.choose([]);
        self.apply(leaves);
    }

    pub(super) fn move_pages(&self, gap: usize) {
        let (leaves, place) = moved(&self.change.borrow().now.leaves, &self.side.small.chosen(), gap);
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
            let (mut leaves, mut new) = (self.change.borrow().now.leaves.clone(), vec![]);
            for origin in origins {
                let mut change = self.change.borrow_mut();
                let file = change.files.len();
                new.extend((0..origin.sizes.len()).map(|page| Leaf { file, page, ..Leaf::default() }));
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
        self.finish_writing();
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
