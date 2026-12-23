//! Pages one below the other: scrolled, zoomed, picked from and searched. What is on the screen is drawn first and sharp,
//! what comes next ahead of time, and all of it within a fixed amount of memory, however long the file is.

use obsidra_core::t;
use super::layout::{EDGE, Fit, Layout, Look, RANGE, Spot};
use super::words;
use super::write::Leaf;
use super::{Answer, Ask, Book, Put, Rect, Target, Text};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::time::Duration;

/// Bytes of drawn pages.
const BUDGET: usize = 160 << 20;
const SMALL_BUDGET: usize = 24 << 20;
/// A page of more pixels than this is drawn in parts, over a coarse whole.
const WHOLE: u64 = 6_000_000;
const COARSE: f64 = 900_000.0;
/// Parts begin and end on multiples of this.
const CELL: u32 = 512;
/// The most pixels of one part.
const PART: u32 = 8_000_000;
/// Zooming goes on until it has been still for so long; then the pages are drawn again.
const STILL: Duration = Duration::from_millis(110);
/// Pages whose words are kept.
const TEXTS: usize = 14;
/// Pages that are copied from at once.
const COPIED: usize = 5000;

pub enum Told {
    /// Another page is in front, or the size is different.
    Moved,
    Follow(Target),
    /// A small page was clicked.
    Picked(usize),
    /// Other small pages are chosen now.
    Chosen,
    /// The chosen pages were dropped in front of this one.
    Dropped(usize),
    /// Files were dropped in front of this page.
    Files(Vec<std::path::PathBuf>, usize),
    /// The menu for the chosen pages, at a point of the widget.
    Menu(f64, f64),
    /// The chosen pages are to go.
    Delete,
    /// Words were picked, with the tool for it.
    Words,
    /// A click at a point of a page, in points as it is turned.
    Point(usize, [f32; 2]),
    /// A line was drawn on a page.
    Stroke(usize, Vec<[f32; 2]>),
}

/// What the mouse does on the pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// Picks words, follows links, moves the pages.
    #[default]
    Read,
    /// Picks words to be marked.
    Words,
    /// Says where it was clicked.
    Point,
    Pen,
}

/// Pages that look different than in their file: where they are drawn, and a number that is another one for every other look.
pub type Drawn = HashMap<usize, (Rc<Book>, usize, u64)>;
type Painter = Box<dyn Fn(&gtk::Snapshot, usize, &dyn Fn(&Rect) -> graphene::Rect)>;
type Hint = Box<dyn Fn(usize, [f32; 2]) -> Option<&'static str>>;

/// A point of a sheet of this size after it was turned to the right by so many quarters.
fn turned([x, y]: [f32; 2], quarters: u8, [w, h]: [f32; 2]) -> [f32; 2] {
    match quarters % 4 {
        0 => [x, y],
        1 => [h - y, x],
        2 => [w - x, h - y],
        _ => [y, w - x],
    }
}

fn turned_box([x, y, w, h]: Rect, quarters: u8, sheet: [f32; 2]) -> Rect {
    let (a, b) = (turned([x, y], quarters, sheet), turned([x + w, y + h], quarters, sheet));
    [a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs()]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Want {
    page: usize,
    turn: u8,
    /// The bits of the scale, in real pixels to a point.
    scale: u32,
    put: Put,
    /// Which look of the page.
    look: u64,
}

impl Want {
    fn scale(&self) -> f64 {
        f32::from_bits(self.scale) as f64
    }

    fn holds(&self, put: &Put) -> bool {
        let p = &self.put;
        p.x <= put.x && p.y <= put.y && p.x + p.w >= put.x + put.w && p.y + p.h >= put.y + put.h
    }
}

struct Piece {
    what: Want,
    whole: bool,
    texture: gdk::Texture,
    /// The frame it was last on the screen.
    used: u64,
}

impl Piece {
    fn bytes(&self) -> usize {
        self.what.put.w as usize * self.what.put.h as usize * 3
    }
}

/// Who waits for the drawing, and its rank.
type Asked = (glib::JoinHandle<()>, Arc<AtomicI32>);

/// What a press of the mouse is about until it ends.
#[derive(Clone, Debug, Default)]
enum Press {
    #[default]
    Nothing,
    Words { from: (usize, usize), moved: bool },
    Pan { from: (f64, f64) },
    Link(Target),
    /// One of the chosen small pages.
    Small(usize),
    Draw(usize, Vec<[f32; 2]>),
    /// It moved, so letting go is no click.
    Over,
}

/// Pages from one, so many, and where they are in their file.
type Run = (usize, usize, (Rc<Book>, usize, u8));

/// A place in the words: the page and the gap between characters.
type Gap = (usize, usize);

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::Sheets)]
    pub struct Sheets {
        #[property(get, set = Self::set_hadjustment, nullable, override_interface = gtk::Scrollable)]
        pub hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        pub vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub vscroll_policy: Cell<gtk::ScrollablePolicy>,

        /// The file, and those that pages were taken from.
        pub(super) books: RefCell<Vec<Rc<Book>>>,
        /// Where each page comes from.
        pub(super) leaves: RefCell<Vec<Leaf>>,
        pub(super) drawn: RefCell<Drawn>,
        pub(super) tool: Cell<Tool>,
        /// Draws on top of a page.
        pub(super) painter: OnceCell<Painter>,
        /// The pointer for a place on a page.
        pub(super) hint: OnceCell<Hint>,
        /// Before the view is turned.
        pub(super) sizes: RefCell<Vec<[f32; 2]>>,
        pub(super) labels: RefCell<Vec<String>>,
        pub(super) turn: Cell<u8>,
        pub(super) look: Cell<Look>,
        pub(super) fit: Cell<Fit>,
        pub(super) layout: RefCell<Layout>,
        /// The window the layout was made for.
        pub(super) port: Cell<(i32, i32)>,
        pub(super) pieces: RefCell<Vec<Piece>>,
        pub(super) jobs: RefCell<HashMap<Want, Asked>>,
        pub(super) failed: RefCell<HashSet<usize>>,
        pub(super) texts: RefCell<HashMap<usize, Rc<Text>>>,
        pub(super) reading: RefCell<HashMap<usize, glib::JoinHandle<()>>>,
        pub(super) marks: RefCell<BTreeMap<usize, Vec<Vec<Rect>>>>,
        /// The match in front: its page and which one there.
        pub(super) mark: Cell<Option<(usize, usize)>>,
        pub(super) picked: Cell<Option<(Gap, Gap)>>,
        pub(super) dark: Cell<bool>,
        /// Small pages can be chosen and moved.
        pub(super) movable: Cell<bool>,
        pub(super) chosen: RefCell<BTreeSet<usize>>,
        /// Where choosing with Shift begins.
        pub(super) anchor: Cell<usize>,
        /// What is dragged would come in front of this page.
        pub(super) gap: Cell<Option<usize>>,
        /// The page a list of small pages points out.
        pub(super) front: Cell<usize>,
        /// Counts up with every other file, so that late answers are known.
        pub(super) round: Cell<u64>,
        pub(super) frame: Cell<u64>,
        pub(super) density: Cell<f64>,
        /// Where to go once there is a size.
        pub(super) going: Cell<Option<(usize, f64)>>,
        pub(super) settle: RefCell<Option<glib::SourceId>>,
        pub(super) told: OnceCell<Box<dyn Fn(Told)>>,
        pub(super) told_page: Cell<usize>,
        pub(super) press: RefCell<Press>,
        pub(super) pointer: Cell<(f64, f64)>,
        pub(super) turned: Cell<f64>,
        pub(super) slide: RefCell<Option<adw::TimedAnimation>>,
    }

    impl Default for Sheets {
        fn default() -> Self {
            Sheets {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                books: RefCell::default(),
                leaves: RefCell::default(),
                drawn: RefCell::default(),
                tool: Cell::default(),
                painter: OnceCell::new(),
                hint: OnceCell::new(),
                sizes: RefCell::default(),
                labels: RefCell::default(),
                turn: Cell::default(),
                look: Cell::default(),
                fit: Cell::new(Fit::Auto),
                layout: RefCell::default(),
                port: Cell::default(),
                pieces: RefCell::default(),
                jobs: RefCell::default(),
                failed: RefCell::default(),
                texts: RefCell::default(),
                reading: RefCell::default(),
                marks: RefCell::default(),
                mark: Cell::default(),
                picked: Cell::default(),
                dark: Cell::default(),
                movable: Cell::default(),
                chosen: RefCell::default(),
                anchor: Cell::default(),
                gap: Cell::default(),
                front: Cell::default(),
                round: Cell::default(),
                frame: Cell::default(),
                density: Cell::new(1.0),
                going: Cell::default(),
                settle: RefCell::default(),
                told: OnceCell::new(),
                told_page: Cell::new(usize::MAX),
                press: RefCell::default(),
                pointer: Cell::default(),
                turned: Cell::default(),
                slide: RefCell::default(),
            }
        }
    }

    impl Sheets {
        fn follow(&self, new: &Option<gtk::Adjustment>) {
            if let Some(a) = new {
                a.connect_value_changed(glib::clone!(#[weak(rename_to = view)] self.obj(), move |_| view.moved()));
            }
        }

        fn set_hadjustment(&self, new: Option<gtk::Adjustment>) {
            self.follow(&new);
            self.hadjustment.replace(new);
        }

        fn set_vadjustment(&self, new: Option<gtk::Adjustment>) {
            self.follow(&new);
            self.vadjustment.replace(new);
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sheets {
        const NAME: &'static str = "ObsidraSheets";
        type Type = super::Sheets;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("sheets");
            class.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for Sheets {
        fn dispose(&self) {
            self.obj().stop();
        }
    }

    impl ScrollableImpl for Sheets {}

    impl WidgetImpl for Sheets {
        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            if self.port.replace((width, height)) != (width, height) {
                let held = self.obj().hold(width as f64 / 2.0, 0.0);
                self.obj().arrange(held);
            }
        }

        fn map(&self) {
            self.parent_map();
            self.obj().wish();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().paint(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct Sheets(ObjectSubclass<imp::Sheets>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

/// A place on a page that stays under a place on the screen while everything around it changes.
struct Held {
    page: usize,
    /// Parts of the page's width and height.
    on: (f64, f64),
    at: (f64, f64),
}

impl Sheets {
    pub fn new(look: Look, fit: Fit) -> Self {
        let view: Self = glib::Object::builder().property("overflow", gtk::Overflow::Hidden).property("focusable", true).property("hexpand", true).property("vexpand", true).build();
        view.imp().look.set(look);
        view.imp().fit.set(fit);
        view.update_property(&[gtk::accessible::Property::Label(t!("Pages"))]);
        view.listen();
        view
    }

    fn small(&self) -> bool {
        self.imp().look.get().caption > 0.0
    }

    pub fn on_told(&self, told: impl Fn(Told) + 'static) {
        let _ = self.imp().told.set(Box::new(told));
    }

    fn tell(&self, what: Told) {
        if let Some(told) = self.imp().told.get() {
            told(what);
        }
    }

    /// Shows another file, or the same one read again.
    pub fn show(&self, book: &Rc<Book>, sizes: Vec<[f32; 2]>) {
        let imp = self.imp();
        self.stop();
        imp.round.set(imp.round.get() + 1);
        imp.books.replace(vec![book.clone()]);
        imp.leaves.replace((0..sizes.len()).map(|page| Leaf { page, ..Leaf::default() }).collect());
        imp.chosen.take();
        imp.drawn.take();
        imp.sizes.replace(sizes);
        imp.labels.take();
        self.forget();
        imp.told_page.set(usize::MAX);
        self.arrange(None);
    }

    /// Lets go of everything drawn and asked for.
    pub fn stop(&self) {
        let imp = self.imp();
        for (_, (job, _)) in imp.jobs.take() {
            job.abort();
        }
        if let Some(timer) = imp.settle.take() {
            timer.remove();
        }
        imp.books.take();
        // It may still be fading out.
        glib::timeout_add_local_once(Duration::from_millis(400), glib::clone!(#[weak(rename_to = view)] self, move || if view.imp().books.borrow().is_empty() {
            view.imp().pieces.take();
        }));
    }

    fn forget(&self) {
        let imp = self.imp();
        for (_, (job, _)) in imp.jobs.take() {
            job.abort();
        }
        imp.pieces.take();
        imp.texts.take();
        for (_, job) in imp.reading.take() {
            job.abort();
        }
        imp.failed.take();
        imp.marks.take();
        imp.mark.set(None);
        imp.picked.set(None);
    }

    /// Other pages, or the same ones in another order. What is drawn already stays.
    pub fn arrange_leaves(&self, books: Vec<Rc<Book>>, leaves: Vec<Leaf>, sizes: Vec<[f32; 2]>) {
        let imp = self.imp();
        let held = self.hold(self.width() as f64 / 2.0, 0.0);
        let mut old: HashMap<(usize, usize), Vec<Piece>> = HashMap::new();
        let before = imp.leaves.replace(leaves);
        for piece in imp.pieces.take() {
            if let Some(leaf) = before.get(piece.what.page) {
                old.entry((leaf.file, leaf.page)).or_default().push(piece);
            }
        }
        self.forget();
        imp.round.set(imp.round.get() + 1);
        imp.books.replace(books);
        imp.sizes.replace(sizes);
        let mut pieces = vec![];
        for (page, leaf) in imp.leaves.borrow().iter().enumerate() {
            let turn = (imp.turn.get() + leaf.turn) % 4;
            for mut piece in old.remove(&(leaf.file, leaf.page)).unwrap_or_default().into_iter().filter(|p| p.what.turn == turn) {
                piece.what.page = page;
                pieces.push(piece);
            }
        }
        imp.pieces.replace(pieces);
        let count = self.count();
        imp.chosen.borrow_mut().retain(|p| *p < count);
        self.arrange(held);
    }

    /// The file was written as it is on the screen, and this is it.
    pub fn adopt(&self, book: &Rc<Book>, sizes: Vec<[f32; 2]>) {
        let turn = self.turn();
        let leaves: Vec<Leaf> = (0..sizes.len()).map(|page| Leaf { page, ..Leaf::default() }).collect();
        let drawn = self.imp().drawn.take();
        // What it looks like is in the file now.
        self.imp().pieces.borrow_mut().retain_mut(|p| {
            let now = p.what.look == drawn.get(&p.what.page).map_or(0, |d| d.2);
            (p.what.turn, p.what.look) = (turn, 0);
            now
        });
        self.imp().leaves.replace(leaves.clone());
        self.arrange_leaves(vec![book.clone()], leaves, sizes);
    }

    /// The same pages as over there.
    pub fn show_same(&self, as_in: &Sheets) {
        let (books, leaves) = (as_in.imp().books.borrow().clone(), as_in.imp().leaves.borrow().clone());
        let Some(first) = books.first() else { return };
        self.show(first, as_in.sizes());
        self.imp().leaves.replace(leaves);
        self.imp().books.replace(books);
        self.imp().drawn.replace(as_in.imp().drawn.borrow().clone());
    }

    /// Pages that are drawn from another file than their words come from. What was there stays until they are.
    pub fn set_drawn(&self, drawn: Drawn) {
        let imp = self.imp();
        imp.drawn.replace(drawn);
        imp.failed.borrow_mut().clear();
        self.queue_draw();
        self.wish();
    }

    /// Where a page is drawn.
    pub fn drawn(&self, page: usize) -> Option<(Rc<Book>, usize, u8)> {
        let leaf = self.leaf(page)?;
        Some(match self.imp().drawn.borrow().get(&page) {
            Some((book, at, _)) => (book.clone(), *at, leaf.2),
            None => leaf,
        })
    }

    fn look_of(&self, page: usize) -> u64 {
        self.imp().drawn.borrow().get(&page).map_or(0, |d| d.2)
    }

    // ---- marks and fields, which others draw

    /// Whether something of the page is drawn with this look.
    pub fn has_look(&self, page: usize, look: u64) -> bool {
        self.imp().pieces.borrow().iter().any(|p| (p.what.page, p.what.look) == (page, look))
    }

    pub fn set_tool(&self, tool: Tool) {
        self.imp().tool.set(tool);
        let (x, y) = self.imp().pointer.get();
        self.point(x, y);
    }

    pub fn on_paint(&self, painter: impl Fn(&gtk::Snapshot, usize, &dyn Fn(&Rect) -> graphene::Rect) + 'static) {
        let _ = self.imp().painter.set(Box::new(painter));
    }

    pub fn on_hint(&self, hint: impl Fn(usize, [f32; 2]) -> Option<&'static str> + 'static) {
        let _ = self.imp().hint.set(Box::new(hint));
    }

    /// From the page as it is on the screen to the one in the file, and back.
    pub fn to_file(&self, page: usize, at: [f32; 2]) -> [f32; 2] {
        let (Some(paper), Some((_, _, turn))) = (self.paper(page), self.leaf(page)) else { return at };
        turned(at, 4 - turn, paper)
    }

    pub fn box_to_file(&self, page: usize, area: Rect) -> Rect {
        let (Some(paper), Some((_, _, turn))) = (self.paper(page), self.leaf(page)) else { return area };
        turned_box(area, 4 - turn, paper)
    }

    pub fn box_on_screen(&self, page: usize, area: Rect) -> Rect {
        let (Some([w, h]), Some((_, _, turn))) = (self.paper(page), self.leaf(page)) else { return area };
        turned_box(area, turn, if turn % 2 == 1 { [h, w] } else { [w, h] })
    }

    /// Where a box of a page is in the widget.
    pub fn over(&self, page: usize, area: Rect) -> Option<graphene::Rect> {
        let ((ox, oy), layout) = (self.offset(), self.imp().layout.borrow());
        let (s, k) = (layout.spots.get(page)?, layout.scale);
        let on = |at: f64, from: f64, off: f32| (from + f64::from(off) * k - at) as f32;
        Some(graphene::Rect::new(on(ox, s.x, area[0]), on(oy, s.y, area[1]), area[2] * k as f32, area[3] * k as f32))
    }

    /// The boxes of the picked words, page by page, as they are on the screen.
    pub async fn picked_boxes(&self) -> Vec<(usize, Vec<Rect>)> {
        let Some((a, b)) = self.imp().picked.get().filter(|(a, b)| a != b) else { return vec![] };
        let mut out = vec![];
        for page in (a.min(b).0..=a.max(b).0).take(COPIED) {
            let (Some((from, to)), Some((book, at, turn))) = (self.picked_on(page), self.leaf(page)) else { continue };
            let known = self.imp().texts.borrow().get(&page).cloned();
            let text = match known {
                Some(text) => text,
                None => Rc::new(book.text(6, at, turn).await),
            };
            let boxes = words::spans(&text.boxes, from, to);
            if !boxes.is_empty() {
                out.push((page, boxes));
            }
        }
        out
    }

    pub fn pick_none(&self) {
        self.imp().picked.set(None);
        self.queue_draw();
    }

    /// These pages in pieces that lie together in one file: where they begin, how many, and the first one's leaf.
    pub fn runs(&self, pages: std::ops::Range<usize>, most: usize) -> Vec<Run> {
        let leaves = self.imp().leaves.borrow();
        let mut out: Vec<Run> = vec![];
        for page in pages {
            let Some(leaf) = leaves.get(page) else { break };
            if let Some((from, count, _)) = out.last_mut().filter(|(_, count, _)| *count < most) {
                let first = leaves[*from];
                if (first.file, first.page + *count, first.turn) == (leaf.file, leaf.page, leaf.turn) {
                    *count += 1;
                    continue;
                }
            }
            if let Some(first) = self.leaf(page) {
                out.push((page, 1, first));
            }
        }
        out
    }

    /// The file a page comes from, its place there and how it is turned on the screen.
    pub fn leaf(&self, page: usize) -> Option<(Rc<Book>, usize, u8)> {
        let leaf = *self.imp().leaves.borrow().get(page)?;
        Some((self.imp().books.borrow().get(leaf.file)?.clone(), leaf.page, (leaf.turn + self.turn()) % 4))
    }

    /// Where a page of a file is now.
    pub fn find_leaf(&self, file: usize, page: usize) -> Option<usize> {
        let leaves = self.imp().leaves.borrow();
        // Most files are as they were.
        if leaves.get(page).is_some_and(|l| (l.file, l.page) == (file, page)) { Some(page) } else { leaves.iter().position(|l| (l.file, l.page) == (file, page)) }
    }

    pub fn count(&self) -> usize {
        self.imp().sizes.borrow().len()
    }

    /// Before the view is turned.
    pub fn sizes(&self) -> Vec<[f32; 2]> {
        self.imp().sizes.borrow().clone()
    }

    /// The size of a page as it is turned, in points.
    pub fn paper(&self, page: usize) -> Option<[f32; 2]> {
        let [w, h] = *self.imp().sizes.borrow().get(page)?;
        Some(if self.turn() % 2 == 1 { [h, w] } else { [w, h] })
    }

    /// The sizes are known better now.
    pub fn resize(&self, sizes: Vec<[f32; 2]>) {
        if sizes.len() == self.count() && *self.imp().sizes.borrow() != sizes {
            let held = self.hold(self.width() as f64 / 2.0, 0.0);
            self.imp().sizes.replace(sizes);
            self.imp().pieces.take();
            self.arrange(held);
        }
    }

    pub fn set_labels(&self, labels: Vec<String>) {
        self.imp().labels.replace(labels);
        self.queue_draw();
    }

    // ---- where things are

    fn offset(&self) -> (f64, f64) {
        let value = |a: &RefCell<Option<gtk::Adjustment>>| a.borrow().as_ref().map_or(0.0, |a| a.value());
        (value(&self.imp().hadjustment), value(&self.imp().vadjustment))
    }

    fn scroll_to(&self, x: f64, y: f64) {
        let set = |a: &RefCell<Option<gtk::Adjustment>>, v: f64| if let Some(a) = a.borrow().clone() { a.set_value(v) };
        set(&self.imp().hadjustment, x);
        set(&self.imp().vadjustment, y);
    }

    fn hold(&self, x: f64, y: f64) -> Option<Held> {
        let (ox, oy) = self.offset();
        if y == 0.0 && oy <= 0.0 && self.imp().fit.get() != Fit::Page {
            return None;
        }
        let layout = self.imp().layout.borrow();
        let page = layout.page_at(x + ox, y + oy)?;
        let s = layout.spots[page];
        Some(Held { page, on: ((x + ox - s.x) / s.w, (y + oy - s.y) / s.h), at: (x, y) })
    }

    /// Works out all places again.
    fn arrange(&self, held: Option<Held>) {
        let imp = self.imp();
        let (w, h) = imp.port.get();
        if w == 0 || h == 0 {
            return;
        }
        if let Some(slide) = imp.slide.take() {
            slide.pause();
        }
        let look = imp.look.get();
        let odd = imp.turn.get() % 2 == 1;
        let sizes: Vec<[f32; 2]> = imp.sizes.borrow().iter().map(|s| if odd { [s[1], s[0]] } else { *s }).collect();
        let layout = Layout::new(&sizes, look, imp.fit.get(), (w as f64, h as f64));
        let (mut x, mut y) = ((layout.width - w as f64) / 2.0, self.offset().1);
        if let Some(Held { page, on, at }) = held && let Some(s) = layout.spots.get(page) {
            (x, y) = (s.x + on.0 * s.w - at.0, s.y + on.1 * s.h - at.1);
            if look.stage {
                y = layout.top(page);
            }
        }
        if let Some((page, on)) = imp.going.take() {
            y = Self::target(&layout, look, page, on);
        }
        let (width, height) = (layout.width, layout.height);
        imp.layout.replace(layout);
        for (adjustment, value, whole, port) in [(&imp.hadjustment, x, width, w as f64), (&imp.vadjustment, y, height, h as f64)] {
            if let Some(a) = adjustment.borrow().clone() {
                a.configure(value.clamp(0.0, (whole - port).max(0.0)), 0.0, whole.max(port), 48.0, port * 0.9, port);
            }
        }
        imp.told_page.set(usize::MAX);
        self.moved();
    }

    fn target(layout: &Layout, look: Look, page: usize, y: f64) -> f64 {
        if look.stage {
            return layout.top(page);
        }
        let spot = layout.spots.get(page).copied().unwrap_or(Spot { x: 0.0, y: 0.0, w: 0.0, h: 0.0 });
        if y > 0.0 { spot.y + y * layout.scale - EDGE * 2.0 } else { layout.top(page) - EDGE / 2.0 }
    }

    /// The page being read.
    pub fn now(&self) -> usize {
        let (_, y) = self.offset();
        let h = self.height() as f64;
        let layout = self.imp().layout.borrow();
        if y > 0.0 && y + h >= layout.height - 1.0 { layout.at(layout.height) } else { layout.at(y + h * 0.35) }
    }

    /// Goes to a page, `y` points down on it.
    pub fn go(&self, page: usize, y: f64, slowly: bool) {
        let imp = self.imp();
        let page = page.min(self.count().saturating_sub(1));
        if imp.port.get().1 == 0 || imp.layout.borrow().spots.is_empty() {
            return imp.going.set(Some((page, y)));
        }
        let to = Self::target(&imp.layout.borrow(), imp.look.get(), page, y);
        self.slide(to, slowly);
    }

    fn slide(&self, to: f64, slowly: bool) {
        let Some(bar) = self.imp().vadjustment.borrow().clone() else { return };
        let to = to.clamp(0.0, (bar.upper() - bar.page_size()).max(0.0));
        if let Some(old) = self.imp().slide.take() {
            old.pause();
        }
        if !slowly || !crate::ui::animations() || (to - bar.value()).abs() > bar.page_size() * 2.5 {
            return bar.set_value(to);
        }
        let slide = adw::TimedAnimation::builder().widget(self).value_from(bar.value()).value_to(to).duration(200).easing(adw::Easing::EaseOutCubic).target(&adw::PropertyAnimationTarget::new(&bar, "value")).build();
        slide.play();
        self.imp().slide.replace(Some(slide));
    }

    /// On by so many pages, or rows of two.
    pub fn step(&self, by: isize) {
        let to = self.imp().layout.borrow().step(self.now(), by);
        self.go(to, 0.0, true);
    }

    /// How far down the page in front the screen begins, in points.
    pub fn depth(&self) -> f64 {
        let layout = self.imp().layout.borrow();
        let Some(spot) = layout.spots.get(self.now()) else { return 0.0 };
        ((self.offset().1 + EDGE * 2.0 - spot.y) / layout.scale.max(0.001)).max(0.0)
    }

    pub fn fit(&self) -> Fit {
        self.imp().fit.get()
    }

    /// Pixels to a point.
    pub fn scale(&self) -> f64 {
        self.imp().layout.borrow().scale
    }

    pub fn set_fit(&self, fit: Fit) {
        if self.imp().fit.replace(fit) != fit {
            let held = self.hold(self.width() as f64 / 2.0, 0.0);
            let whole = (fit == Fit::Page).then(|| self.now());
            self.arrange(held);
            if let Some(page) = whole {
                self.go(page, 0.0, false);
            }
        }
    }

    pub fn look(&self) -> Look {
        self.imp().look.get()
    }

    pub fn set_look(&self, look: Look) {
        let page = self.now();
        if self.imp().look.replace(look) != look {
            self.arrange(None);
            self.go(page, 0.0, false);
        }
    }

    pub fn turn(&self) -> u8 {
        self.imp().turn.get()
    }

    pub fn set_turn(&self, turn: u8) {
        let page = self.now();
        if self.imp().turn.replace(turn % 4) != turn % 4 {
            self.forget();
            self.arrange(None);
            self.go(page, 0.0, false);
        }
    }

    pub fn set_dark(&self, dark: bool) {
        self.imp().dark.set(dark);
        self.queue_draw();
    }

    /// Points out a page in a list of small ones.
    pub fn set_front(&self, page: usize) {
        let imp = self.imp();
        if imp.front.replace(page) == page {
            return;
        }
        self.queue_draw();
        let (top, high) = {
            let layout = imp.layout.borrow();
            let Some(s) = layout.spots.get(page) else { return };
            (s.y - EDGE, s.h + imp.look.get().caption + EDGE * 2.0)
        };
        let (_, y) = self.offset();
        let h = self.height() as f64;
        if h == 0.0 {
            imp.going.set(Some((page, 0.0)));
        } else if top < y {
            self.slide(top, true);
        } else if top + high > y + h {
            self.slide(top + high - h, true);
        }
    }

    pub fn zoom_by(&self, by: f64) {
        self.zoom_at(self.scale() * by, (self.width() as f64 / 2.0, self.height() as f64 / 2.0));
    }

    /// The picture on the screen is stretched at once, and drawn again when the size stays.
    pub fn zoom_at(&self, scale: f64, (x, y): (f64, f64)) {
        let imp = self.imp();
        if self.small() || imp.look.get().stage {
            return;
        }
        let held = self.hold(x, y.max(1.0));
        imp.fit.set(Fit::Is(scale.clamp(RANGE.0, RANGE.1)));
        if let Some(timer) = imp.settle.take() {
            timer.remove();
        }
        let settled = glib::timeout_add_local_once(STILL, glib::clone!(#[weak(rename_to = view)] self, move || {
            view.imp().settle.take();
            view.wish();
        }));
        imp.settle.replace(Some(settled));
        self.arrange(held);
    }

    fn moved(&self) {
        self.queue_draw();
        self.wish();
        let now = self.now();
        if self.imp().told_page.replace(now) != now {
            self.update_property(&[gtk::accessible::Property::Label(&t!("Page {page} of {count}", page = now + 1, count = self.count()))]);
            self.tell(Told::Moved);
        }
    }

    // ---- what is drawn

    /// Real pixels to one of the interface.
    fn density(&self) -> f64 {
        self.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale())
    }

    /// Asks for what is missing on the screen and near it, and takes back what is not needed any more.
    fn wish(&self) {
        let imp = self.imp();
        if imp.books.borrow().is_empty() {
            return;
        }
        if !self.is_mapped() || imp.settle.borrow().is_some() || self.height() == 0 {
            return;
        }
        let density = self.density();
        let (ox, oy) = self.offset();
        let (w, h) = (self.width() as f64, self.height() as f64);
        let layout = imp.layout.borrow();
        let seen = layout.between(oy, oy + h);
        if seen.is_empty() {
            return;
        }
        let scale = (layout.scale * density) as f32;
        let (back, on) = if self.small() { (6, 10) } else { (1, 3) };
        let near = seen.start.saturating_sub(back)..(seen.end + on).min(layout.spots.len());
        let middle = oy + h / 2.0;
        let mut order: Vec<usize> = near.clone().collect();
        let away = |n: usize| (layout.spots[n].y + layout.spots[n].h / 2.0 - middle).abs() as i64;
        order.sort_by_key(|n| (!seen.contains(n), away(*n)));

        let mut jobs = imp.jobs.borrow_mut();
        let pieces = imp.pieces.borrow();
        let failed = imp.failed.borrow();
        let mut asked: Vec<(i32, Want)> = vec![];
        let mut kept: HashSet<Want> = HashSet::new();
        let base = if self.small() { 1000 } else { 0 };
        for (place, page) in order.into_iter().enumerate() {
            if failed.contains(&page) {
                continue;
            }
            let Some((_, _, turn)) = self.leaf(page) else { continue };
            let shown = seen.contains(&page);
            let rank = base + place as i32 + if shown { 0 } else { 20 };
            let spot = layout.spots[page];
            let whole = |scale: f64| Put { x: 0, y: 0, w: (spot.w / layout.scale * scale).round().max(1.0) as u32, h: (spot.h / layout.scale * scale).round().max(1.0) as u32 };
            let full = whole(scale as f64);
            let look = self.look_of(page);
            let want = |scale: f32, put| Want { page, turn, scale: scale.to_bits(), put, look };
            let mut ask = |rank: i32, want: Want| {
                if pieces.iter().any(|p| (p.what.page, p.what.turn, p.what.scale, p.what.look) == (page, turn, want.scale, look) && p.what.holds(&want.put)) {
                    return;
                }
                match jobs.iter().find(|(j, _)| (j.page, j.turn, j.scale, j.look) == (page, turn, want.scale, look) && j.holds(&want.put)) {
                    Some((job, (_, old))) => {
                        old.store(rank, Relaxed);
                        kept.insert(*job);
                    }
                    None => asked.push((rank, want)),
                }
            };
            if full.w as u64 * full.h as u64 <= WHOLE {
                ask(rank, want(scale, full));
                continue;
            }
            let coarse = (COARSE / (spot.w * spot.h) * layout.scale * layout.scale).sqrt() as f32;
            if !pieces.iter().any(|p| p.whole && p.what.page == page && p.what.turn == turn && p.what.look == look) {
                ask(rank - 30, want(coarse, whole(coarse as f64)));
            }
            // What is on the screen first, then a little more above and below.
            for (more, rank) in [(0.0, rank), (h * 0.4, rank + 25)] {
                let left = ((ox - spot.x) * density).max(0.0) as u32;
                let right = ((ox + w - spot.x) * density).ceil().clamp(0.0, full.w as f64) as u32;
                let top = ((oy - more - spot.y) * density).max(0.0) as u32;
                let low = ((oy + h + more - spot.y) * density).ceil().clamp(0.0, full.h as f64) as u32;
                if right <= left || low <= top {
                    continue;
                }
                // The missing cells, as one part.
                let mut hole: Option<(u32, u32, u32, u32)> = None;
                for y in top / CELL..=(low - 1) / CELL {
                    for x in left / CELL..=(right - 1) / CELL {
                        let cell = Put { x: x * CELL, y: y * CELL, w: CELL.min(full.w - x * CELL), h: CELL.min(full.h - y * CELL) };
                        let same = |w: &Want| (w.page, w.turn, w.scale, w.look) == (page, turn, scale.to_bits(), look) && w.holds(&cell);
                        if pieces.iter().any(|p| same(&p.what)) {
                            continue;
                        }
                        if let Some((job, (_, old))) = jobs.iter().find(|(j, _)| same(j)) {
                            old.store(rank, Relaxed);
                            kept.insert(*job);
                        } else if !asked.iter().any(|(_, a)| same(a)) {
                            let (a, b, c, d) = hole.unwrap_or((cell.x, cell.y, 0, 0));
                            hole = Some((a.min(cell.x), b.min(cell.y), c.max(cell.x + cell.w), d.max(cell.y + cell.h)));
                        }
                    }
                }
                let Some((x0, mut y0, x1, y1)) = hole else { continue };
                let step = (PART / (x1 - x0) / CELL).max(1) * CELL;
                while y0 < y1 {
                    let high = step.min(y1 - y0);
                    asked.push((rank, want(scale, Put { x: x0, y: y0, w: x1 - x0, h: high })));
                    y0 += high;
                }
            }
        }
        jobs.retain(|want, (job, _)| {
            let keep = kept.contains(want);
            if !keep {
                job.abort();
            }
            keep
        });
        for (rank, want) in asked {
            let Some((book, page, turn)) = self.drawn(want.page) else { continue };
            let job = book.ask(rank, Ask::Draw { page, turn, scale: f32::from_bits(want.scale), put: want.put });
            let place = job.rank.clone();
            let round = imp.round.get();
            let whole = want.put.x == 0 && want.put.y == 0 && {
                let s = &layout.spots[want.page];
                want.put.h as f64 + 1.0 >= s.h / layout.scale * want.scale() && want.put.w as f64 + 1.0 >= s.w / layout.scale * want.scale()
            };
            let wait = glib::spawn_future_local(glib::clone!(#[weak(rename_to = view)] self, async move {
                let answer = job.answer().await;
                if view.imp().round.get() == round {
                    view.imp().jobs.borrow_mut().remove(&want);
                    view.arrived(want, whole, answer);
                }
            }));
            jobs.insert(want, (wait, place));
        }
        drop((jobs, pieces, failed, layout));
        if !self.small() {
            self.read(near.start.max(seen.start.saturating_sub(1))..(seen.end + 1).min(near.end));
        }
    }

    fn arrived(&self, want: Want, whole: bool, (answer, rgb): (Answer, Vec<u8>)) {
        let imp = self.imp();
        if !matches!(answer, Answer::Picture { .. }) {
            // A part that fails leaves the coarse whole.
            if whole {
                imp.failed.borrow_mut().insert(want.page);
                self.queue_draw();
            }
            return self.wish();
        }
        let texture: gdk::Texture = gdk::MemoryTexture::new(want.put.w as i32, want.put.h as i32, gdk::MemoryFormat::R8g8b8, &glib::Bytes::from_owned(rgb), want.put.w as usize * 3).upcast();
        let mut pieces = imp.pieces.borrow_mut();
        let current = ((self.scale() * self.density()) as f32).to_bits() == want.scale;
        if current {
            // Under parts the coarse whole stays, for what is scrolled to next.
            pieces.retain(|p| p.what.page != want.page || p.what.scale == want.scale || (p.whole && !whole));
        } else if whole {
            pieces.retain(|p| p.what.page != want.page || !p.whole);
        }
        // The look before stays below until there is nothing left to come.
        if !imp.jobs.borrow().keys().any(|j| j.page == want.page) {
            pieces.retain(|p| p.what.page != want.page || p.what.look == want.look);
        }
        pieces.push(Piece { what: want, whole, texture, used: imp.frame.get() });
        let budget = if self.small() { SMALL_BUDGET } else { BUDGET };
        let mut total: usize = pieces.iter().map(Piece::bytes).sum();
        while total > budget {
            let Some(oldest) = (0..pieces.len()).min_by_key(|&i| pieces[i].used).filter(|&i| pieces[i].used + 1 < imp.frame.get()) else { break };
            total -= pieces.swap_remove(oldest).bytes();
        }
        drop(pieces);
        self.queue_draw();
        self.wish();
    }

    /// Fetches the words of these pages.
    fn read(&self, pages: std::ops::Range<usize>) {
        let imp = self.imp();
        let mut texts = imp.texts.borrow_mut();
        if texts.len() > TEXTS {
            texts.retain(|n, _| n + 3 >= pages.start && *n < pages.end + 3);
        }
        let mut reading = imp.reading.borrow_mut();
        // What was scrolled past must not keep the rest waiting.
        reading.retain(|n, job| {
            let near = n + 3 >= pages.start && *n < pages.end + 3;
            if !near {
                job.abort();
            }
            near
        });
        for page in pages {
            if texts.contains_key(&page) || reading.contains_key(&page) {
                continue;
            }
            let (round, turn) = (imp.round.get(), imp.turn.get());
            let Some((book, at, turned)) = self.leaf(page) else { continue };
            let book = Rc::downgrade(&book);
            let job = glib::spawn_future_local(glib::clone!(#[weak(rename_to = view)] self, async move {
                let Some(asked) = book.upgrade().map(|b| b.ask(12, Ask::Text { page: at, turn: turned })) else { return };
                let text = if let Answer::Text(t) = asked.answer().await.0 { t } else { Text::default() };
                let imp = view.imp();
                if (imp.round.get(), imp.turn.get()) == (round, turn) {
                    imp.reading.borrow_mut().remove(&page);
                    imp.texts.borrow_mut().insert(page, Rc::new(text));
                    view.queue_draw();
                }
            }));
            reading.insert(page, job);
        }
    }

    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    fn paint(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let density = self.density();
        if imp.density.replace(density) != density {
            glib::idle_add_local_once(glib::clone!(#[weak(rename_to = view)] self, move || view.wish()));
        }
        imp.frame.set(imp.frame.get() + 1);
        let (ox, oy) = self.offset();
        let layout = imp.layout.borrow();
        let small = self.small();
        let accent = self.style_context().lookup_color("accent_bg_color").unwrap_or(gdk::RGBA::BLUE);
        // Pages begin on a real pixel, or every letter would be blurred.
        let from = self.native().and_then(|n| {
            let p = self.compute_point(&n, &graphene::Point::zero())?;
            let (x, y) = n.surface_transform();
            Some((p.x() as f64 + x, p.y() as f64 + y))
        });
        let (rx, ry) = from.unwrap_or_default();
        let snap = |v: f64, root: f64| ((v + root) * density).round() / density - root;
        let texts = imp.texts.borrow();
        for page in layout.between(oy, oy + self.height() as f64) {
            let spot = layout.spots[page];
            let (x, y) = (snap(spot.x - ox, rx), snap(spot.y - oy, ry));
            let pixel = |v: f64| (v * density).round() / density;
            let paper = graphene::Rect::new(x as f32, y as f32, pixel(spot.w) as f32, pixel(spot.h) as f32);
            let k = layout.scale;
            let on_page = |r: &Rect| graphene::Rect::new((x + r[0] as f64 * k) as f32, (y + r[1] as f64 * k) as f32, (r[2] as f64 * k) as f32, (r[3] as f64 * k) as f32);
            let edge = gsk::RoundedRect::from_rect(paper, 0.0);
            if !imp.look.get().stage {
                let ring = gsk::RoundedRect::from_rect(paper.inset_r(-4.0, -4.0), 5.0);
                if small && imp.chosen.borrow().contains(&page) {
                    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(paper.inset_r(-7.0, -7.0), 7.0));
                    snapshot.append_color(&accent.with_alpha(0.28), &paper.inset_r(-7.0, -7.0));
                    snapshot.pop();
                }
                if small && page == imp.front.get() {
                    snapshot.append_border(&ring, &[2.5; 4], &[accent; 4]);
                }
                snapshot.append_outset_shadow(&edge, &gdk::RGBA::new(0.0, 0.0, 0.0, 0.34), 0.0, 1.0, 0.0, 5.0);
            }
            let turn = self.leaf(page).map_or(0, |l| l.2);
            let mut pieces = imp.pieces.borrow_mut();
            let mut mine: Vec<&mut Piece> = pieces.iter_mut().filter(|p| p.what.page == page && p.what.turn == turn).collect();
            // The sharpest goes on top, and parts over a whole.
            let exact = ((k * density) as f32).to_bits();
            let look = self.look_of(page);
            mine.sort_by_key(|p| (p.what.look == look, p.what.scale == exact, !p.whole, p.what.scale));
            let mut nodes = vec![];
            for piece in mine {
                piece.used = imp.frame.get();
                let (s, put) = (k / piece.what.scale(), piece.what.put);
                let area = if piece.whole { paper } else { graphene::Rect::new((x + put.x as f64 * s) as f32, (y + put.y as f64 * s) as f32, (put.w as f64 * s) as f32, (put.h as f64 * s) as f32) };
                nodes.push((piece.texture.clone(), area));
            }
            drop(pieces);
            let draw = || {
                snapshot.append_color(&gdk::RGBA::WHITE, &paper);
                nodes.iter().for_each(|(texture, area)| snapshot.append_texture(texture, area));
            };
            snapshot.push_clip(&paper);
            if imp.dark.get() {
                let (matrix, plus) = night();
                snapshot.push_color_matrix(&matrix, &plus);
                draw();
                snapshot.pop();
                for picture in texts.get(&page).iter().flat_map(|t| &t.pictures) {
                    snapshot.push_clip(&on_page(picture));
                    draw();
                    snapshot.pop();
                }
            } else {
                draw();
            }
            if let Some(found) = imp.marks.borrow().get(&page) {
                for (i, boxes) in found.iter().enumerate() {
                    let front = imp.mark.get() == Some((page, i));
                    let colour = if front { gdk::RGBA::new(1.0, 0.45, 0.0, 0.55) } else { gdk::RGBA::new(1.0, 0.8, 0.0, 0.38) };
                    boxes.iter().for_each(|b| snapshot.append_color(&colour, &on_page(b)));
                }
            }
            if let Some((from, to)) = self.picked_on(page) && let Some(text) = texts.get(&page) {
                for b in words::spans(&text.boxes, from, to) {
                    snapshot.append_color(&accent.with_alpha(0.32), &on_page(&b));
                }
            }
            if let Some(painter) = imp.painter.get() {
                painter(snapshot, page, &on_page);
            }
            snapshot.pop();
            let line = |text: &str, middle: f64, colour: &gdk::RGBA| {
                let words = self.create_pango_layout(Some(text));
                words.set_width((spot.w * pango::SCALE as f64) as i32);
                words.set_alignment(pango::Alignment::Center);
                words.set_ellipsize(pango::EllipsizeMode::End);
                snapshot.save();
                snapshot.translate(&graphene::Point::new(x as f32, (middle - words.pixel_size().1 as f64 / 2.0) as f32));
                snapshot.append_layout(&words, colour);
                snapshot.restore();
            };
            if imp.failed.borrow().contains(&page) {
                line(if small { "?" } else { t!("This page can’t be drawn") }, y + spot.h / 2.0, &gdk::RGBA::new(0.35, 0.35, 0.35, 1.0));
            }
            if small {
                let number = (page + 1).to_string();
                let labels = imp.labels.borrow();
                let colour = if page == imp.front.get() { self.color() } else { self.color().with_alpha(self.color().alpha() * 0.65) };
                line(labels.get(page).unwrap_or(&number), y + spot.h + 4.0 + imp.look.get().caption / 2.0, &colour);
            }
        }
        self.paint_gap(snapshot, &accent);
    }

    // ---- small pages that are chosen and moved

    pub fn set_movable(&self) {
        self.imp().movable.set(true);
    }

    pub fn chosen(&self) -> Vec<usize> {
        self.imp().chosen.borrow().iter().copied().collect()
    }

    pub fn choose(&self, pages: impl IntoIterator<Item = usize>) {
        let count = self.count();
        self.imp().chosen.replace(pages.into_iter().filter(|p| *p < count).collect());
        if let Some(first) = self.imp().chosen.borrow().first() {
            self.imp().anchor.set(*first);
        }
        self.queue_draw();
        self.tell(Told::Chosen);
    }

    fn choose_by(&self, page: usize, mods: gdk::ModifierType) {
        let imp = self.imp();
        if mods.contains(gdk::ModifierType::SHIFT_MASK) {
            let from = imp.anchor.get();
            imp.chosen.replace((from.min(page)..=from.max(page)).collect());
        } else {
            let mut chosen = imp.chosen.borrow_mut();
            if !mods.contains(gdk::ModifierType::CONTROL_MASK) {
                chosen.clear();
            }
            if !chosen.remove(&page) {
                chosen.insert(page);
            }
            imp.anchor.set(page);
        }
        self.queue_draw();
        self.tell(Told::Chosen);
    }

    /// The page that something dropped here would come in front of.
    fn gap_near(&self, y: f64) -> usize {
        let y = y + self.offset().1;
        let layout = self.imp().layout.borrow();
        layout.spots.partition_point(|s| s.y + s.h / 2.0 < y)
    }

    fn set_gap(&self, gap: Option<usize>) {
        if self.imp().gap.replace(gap) != gap {
            self.queue_draw();
        }
    }

    /// Where something dropped would go, as a line between the pages.
    fn paint_gap(&self, snapshot: &gtk::Snapshot, accent: &gdk::RGBA) {
        let Some(gap) = self.imp().gap.get() else { return };
        let layout = self.imp().layout.borrow();
        let caption = self.look().caption;
        let y = match (gap.checked_sub(1).and_then(|p| layout.spots.get(p)), layout.spots.get(gap)) {
            (Some(a), Some(b)) => (a.y + a.h + caption + b.y) / 2.0,
            (None, Some(b)) => b.y - EDGE / 2.0,
            (Some(a), None) => a.y + a.h + caption + 5.0,
            _ => return,
        } - self.offset().1;
        let line = graphene::Rect::new(14.0, y as f32 - 1.5, self.width() as f32 - 28.0, 3.0);
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(line, 1.5));
        snapshot.append_color(accent, &line);
        snapshot.pop();
    }

    fn listen_to_moves(&self) {
        let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        drag.connect_prepare(glib::clone!(#[weak(rename_to = view)] self, #[upgrade_or] None, move |_, x, y| {
            let (page, _, _, inside) = view.on_page(x, y)?;
            if !view.imp().movable.get() || !inside {
                return None;
            }
            if !view.imp().chosen.borrow().contains(&page) {
                view.choose([page]);
            }
            // Only this very list knows what these are.
            Some(gdk::ContentProvider::for_value(&view.to_value()))
        }));
        drag.connect_drag_begin(glib::clone!(#[weak(rename_to = view)] self, move |source, _| {
            view.imp().press.take();
            let chosen = view.chosen();
            let picture = chosen.first().and_then(|p| view.imp().pieces.borrow().iter().find(|i| i.what.page == *p && i.whole).map(|i| i.texture.clone()));
            let icon = gtk::Overlay::new();
            if let Some(texture) = picture {
                let by = 96.0 / f64::from(texture.height().max(texture.width()));
                let sheet = gtk::Picture::builder().paintable(&texture).css_classes(["dragged-page"]).build();
                sheet.set_size_request((f64::from(texture.width()) * by) as i32, (f64::from(texture.height()) * by) as i32);
                icon.set_child(Some(&sheet));
            }
            if chosen.len() > 1 {
                icon.add_overlay(&gtk::Label::builder().label(chosen.len().to_string()).css_classes(["dragged-count"]).halign(gtk::Align::End).valign(gtk::Align::Start).build());
            }
            if let Some(drag) = source.drag() && let Ok(holder) = gtk::DragIcon::for_drag(&drag).downcast::<gtk::DragIcon>() {
                holder.set_child(Some(&icon));
            }
        }));
        self.add_controller(drag);

        let target = gtk::DropTarget::builder().actions(gdk::DragAction::MOVE | gdk::DragAction::COPY).build();
        target.set_types(&[Self::static_type(), gdk::FileList::static_type()]);
        target.connect_motion(glib::clone!(#[weak(rename_to = view)] self, #[upgrade_or] gdk::DragAction::empty(), move |target, _, y| {
            if !view.imp().movable.get() {
                return gdk::DragAction::empty();
            }
            view.set_gap(Some(view.gap_near(y)));
            // Near the ends the list moves on.
            let h = view.height() as f64;
            let over = if y < 36.0 { y - 36.0 } else { (y - h + 36.0).max(0.0) };
            if over != 0.0 {
                let (ox, oy) = view.offset();
                view.scroll_to(ox, oy + over * 0.5);
            }
            let files = target.formats().is_some_and(|f| f.contains_type(gdk::FileList::static_type()));
            if files { gdk::DragAction::COPY } else { gdk::DragAction::MOVE }
        }));
        target.connect_leave(glib::clone!(#[weak(rename_to = view)] self, move |_| view.set_gap(None)));
        target.connect_drop(glib::clone!(#[weak(rename_to = view)] self, #[upgrade_or] false, move |_, value, _, y| {
            let gap = view.gap_near(y);
            view.set_gap(None);
            if !view.imp().movable.get() {
                return false;
            }
            if let Ok(files) = value.get::<gdk::FileList>() {
                view.tell(Told::Files(files.files().iter().filter_map(|f| f.path()).collect(), gap));
                return true;
            }
            let mine = value.get::<Self>().is_ok_and(|v| v == view);
            if mine {
                view.tell(Told::Dropped(gap));
            }
            mine
        }));
        self.add_controller(target);

        let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        menu.connect_pressed(glib::clone!(#[weak(rename_to = view)] self, move |_, _, x, y| if view.imp().movable.get() && let Some((page, _, _, true)) = view.on_page(x, y) {
            if !view.imp().chosen.borrow().contains(&page) {
                view.choose([page]);
            }
            view.tell(Told::Menu(x, y));
        }));
        self.add_controller(menu);
    }

    fn small_key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let now = self.imp().front.get();
        let to = match key {
            gdk::Key::Delete | gdk::Key::KP_Delete if self.imp().movable.get() => {
                self.tell(Told::Delete);
                return true;
            }
            gdk::Key::Down | gdk::Key::Right | gdk::Key::KP_Down => now + 1,
            gdk::Key::Up | gdk::Key::Left | gdk::Key::KP_Up => now.saturating_sub(1),
            gdk::Key::Home => 0,
            gdk::Key::End => usize::MAX,
            _ => return false,
        };
        let to = to.min(self.count().saturating_sub(1));
        if self.imp().movable.get() {
            self.choose_by(to, mods & gdk::ModifierType::SHIFT_MASK);
        }
        self.tell(Told::Picked(to));
        true
    }

    // ---- words

    /// The characters picked on one page.
    fn picked_on(&self, page: usize) -> Option<(usize, usize)> {
        let (a, b) = self.imp().picked.get()?;
        let (a, b) = (a.min(b), a.max(b));
        (a != b && (a.0..=b.0).contains(&page)).then_some((if a.0 == page { a.1 } else { 0 }, if b.0 == page { b.1 } else { usize::MAX }))
    }

    pub fn has_picked(&self) -> bool {
        self.imp().picked.get().is_some_and(|(a, b)| a != b)
    }

    pub fn pick_all(&self) {
        self.imp().picked.set(Some(((0, 0), (self.count().saturating_sub(1), usize::MAX))));
        self.queue_draw();
    }

    /// Puts the picked words on the clipboard, also those of pages that are not here now.
    pub fn copy(&self, to: &gdk::Clipboard) {
        let imp = self.imp();
        let Some((a, b)) = imp.picked.get().filter(|(a, b)| a != b) else { return };
        let (first, last) = (a.min(b).0, a.max(b).0);
        let to = to.clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = view)] self, async move {
            let mut out = String::new();
            for page in (first..=last).take(COPIED) {
                let Some((from, end)) = view.picked_on(page) else { return };
                let known = view.imp().texts.borrow().get(&page).cloned();
                let text = match known {
                    Some(t) => t,
                    None => {
                        let Some((book, page, turn)) = view.leaf(page) else { return };
                        Rc::new(book.text(6, page, turn).await)
                    }
                };
                if !out.is_empty() {
                    out.push('\n');
                }
                out.extend(text.text.chars().skip(from).take(end.saturating_sub(from)));
            }
            if !out.is_empty() {
                to.set_text(&out);
            }
        }));
    }

    /// Marks matches, page by page.
    pub fn set_marks(&self, page: usize, found: Vec<Vec<Rect>>) {
        if !found.is_empty() {
            self.imp().marks.borrow_mut().insert(page, found);
            self.queue_draw();
        }
    }

    pub fn clear_marks(&self) {
        self.imp().marks.take();
        self.imp().mark.set(None);
        self.queue_draw();
    }

    /// Which match is in front, from 1, and how many there are.
    pub fn marked(&self) -> (usize, usize) {
        let marks = self.imp().marks.borrow();
        let all = marks.values().map(Vec::len).sum();
        let now = self.imp().mark.get().map_or(0, |(page, i)| marks.range(..page).map(|(_, m)| m.len()).sum::<usize>() + i + 1);
        (now, all)
    }

    /// Goes to the next match, or with -1 the one before; the first time to the nearest from the page in front on.
    pub fn next_mark(&self, step: i32) {
        let imp = self.imp();
        let all: Vec<(usize, usize)> = imp.marks.borrow().iter().flat_map(|(p, m)| (0..m.len()).map(move |i| (*p, i))).collect();
        if all.is_empty() {
            return;
        }
        let to = match imp.mark.get().and_then(|now| all.binary_search(&now).ok()) {
            Some(at) => (at as i64 + step as i64).rem_euclid(all.len() as i64) as usize,
            None => all.partition_point(|m| m.0 < self.now()) % all.len(),
        };
        let (page, i) = all[to];
        imp.mark.set(Some((page, i)));
        self.queue_draw();
        let Some(area) = imp.marks.borrow()[&page][i].first().copied() else { return };
        let (x, y, k) = {
            let layout = imp.layout.borrow();
            let Some(s) = layout.spots.get(page) else { return };
            (s.x + area[0] as f64 * layout.scale, s.y + area[1] as f64 * layout.scale, layout.scale)
        };
        let ((ox, oy), h) = (self.offset(), self.height() as f64);
        if y < oy + 30.0 || y + area[3] as f64 * k > oy + h - 60.0 {
            self.slide(y - h * 0.35, true);
        }
        let w = self.width() as f64;
        if (x < ox || x + area[2] as f64 * k > ox + w) && let Some(bar) = imp.hadjustment.borrow().clone() {
            bar.set_value(x - w * 0.3);
        }
    }

    // ---- mouse and keys

    /// The page under a point of the widget, and the point on it in points.
    fn on_page(&self, x: f64, y: f64) -> Option<(usize, f32, f32, bool)> {
        let (ox, oy) = self.offset();
        let layout = self.imp().layout.borrow();
        let page = layout.page_at(x + ox, y + oy)?;
        let s = layout.spots[page];
        let (px, py) = (x + ox - s.x, y + oy - s.y);
        let inside = (0.0..s.w).contains(&px) && (0.0..s.h).contains(&py);
        Some((page, (px / layout.scale) as f32, (py / layout.scale) as f32, inside))
    }

    fn link_at(&self, x: f64, y: f64) -> Option<Target> {
        let (page, px, py, _) = self.on_page(x, y).filter(|p| p.3)?;
        let texts = self.imp().texts.borrow();
        let link = texts.get(&page)?.links.iter().rev().find(|l| (l.area[0]..=l.area[0] + l.area[2]).contains(&px) && (l.area[1]..=l.area[1] + l.area[3]).contains(&py))?;
        let to = link.to.clone();
        drop(texts);
        // Pages may have changed places, or be gone.
        let file = self.imp().leaves.borrow().get(page)?.file;
        Some(match to {
            Target::Page { page, y } => Target::Page { page: self.find_leaf(file, page)?, y },
            web => web,
        })
    }

    /// The gap in the words nearest to a point, and whether there is a letter right there.
    fn gap_at(&self, x: f64, y: f64) -> Option<(Gap, bool)> {
        let (page, px, py, inside) = self.on_page(x, y)?;
        let texts = self.imp().texts.borrow();
        let (gap, on) = words::nearest(&texts.get(&page)?.boxes, px, py);
        Some(((page, gap), on && inside))
    }

    fn point(&self, x: f64, y: f64) {
        let (stage, imp_tool) = (self.imp().look.get().stage, self.imp().tool.get());
        let hint = self.imp().hint.get().and_then(|h| self.on_page(x, y).filter(|p| p.3).and_then(|(page, px, py, _)| h(page, [px, py])));
        let name = match &*self.imp().press.borrow() {
            Press::Pan { .. } => "grabbing",
            Press::Words { .. } => "text",
            _ if imp_tool == Tool::Pen => "crosshair",
            _ if self.small() => "pointer",
            _ if let Some(hint) = hint => hint,
            _ => match (self.link_at(x, y), self.gap_at(x, y)) {
                (Some(_), _) => "pointer",
                (_, Some((_, true))) if !stage => "text",
                _ => "default",
            },
        };
        self.set_cursor_from_name(Some(name));
    }

    fn listen(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = view)] self, move |_, x, y| {
            view.imp().pointer.set((x, y));
            view.point(x, y);
        }));
        self.add_controller(motion);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        wheel.connect_scroll(glib::clone!(#[weak(rename_to = view)] self, #[upgrade_or] glib::Propagation::Proceed, move |wheel, _, dy| {
            let imp = view.imp();
            if imp.look.get().stage {
                let sum = imp.turned.get() + dy;
                imp.turned.set(if sum.abs() >= 1.0 { 0.0 } else { sum });
                if sum.abs() >= 1.0 {
                    view.step(sum.signum() as isize);
                }
                return glib::Propagation::Stop;
            }
            if !wheel.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) || view.small() {
                return glib::Propagation::Proceed;
            }
            let notch = if wheel.unit() == gdk::ScrollUnit::Wheel { 0.16 } else { 0.012 };
            view.zoom_at(view.scale() * (-dy * notch).exp(), imp.pointer.get());
            glib::Propagation::Stop
        }));
        self.add_controller(wheel);

        let pinch = gtk::GestureZoom::new();
        let start = Rc::new(Cell::new(1.0));
        pinch.connect_begin(glib::clone!(#[weak(rename_to = view)] self, #[strong] start, move |_, _| start.set(view.scale())));
        pinch.connect_scale_changed(glib::clone!(#[weak(rename_to = view)] self, move |pinch, by| {
            let at = pinch.bounding_box_center().unwrap_or(view.imp().pointer.get());
            view.zoom_at(start.get() * by, at);
        }));
        self.add_controller(pinch);

        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(#[weak(rename_to = view)] self, move |click, times, x, y| view.pressed(click, times, x, y)));
        click.connect_released(glib::clone!(#[weak(rename_to = view)] self, move |_, times, x, y| {
            let press = view.imp().press.take();
            if let Press::Draw(page, dot) = press {
                return view.tell(Told::Stroke(page, dot));
            }
            if times > 1 && view.imp().tool.get() == Tool::Words && view.has_picked() {
                view.tell(Told::Words);
            }
            let still = matches!(press, Press::Nothing | Press::Words { moved: false, .. } | Press::Pan { .. });
            if still && !view.small() && !view.imp().look.get().stage && times == 1 && let Some((page, px, py, true)) = view.on_page(x, y) {
                view.tell(Told::Point(page, [px, py]));
            }
            if let Press::Link(to) = &press && view.link_at(x, y).as_ref() == Some(to) {
                view.tell(Told::Follow(to.clone()));
            }
            if let Press::Small(page) = press {
                view.choose([page]);
            }
            view.point(x, y);
        }));
        self.add_controller(click);
        if self.small() {
            self.listen_to_moves();
        }

        for button in [gdk::BUTTON_PRIMARY, gdk::BUTTON_MIDDLE] {
            let drag = gtk::GestureDrag::builder().button(button).build();
            if button == gdk::BUTTON_MIDDLE {
                drag.connect_drag_begin(glib::clone!(#[weak(rename_to = view)] self, move |_, _, _| _ = view.imp().press.replace(Press::Pan { from: view.offset() })));
            }
            drag.connect_drag_update(glib::clone!(#[weak(rename_to = view)] self, move |drag, dx, dy| view.dragged(drag, dx, dy)));
            drag.connect_drag_end(glib::clone!(#[weak(rename_to = view)] self, move |_, dx, dy| {
                let press = if dx.hypot(dy) > 3.0 || button == gdk::BUTTON_MIDDLE { view.imp().press.replace(Press::Over) } else { Press::Nothing };
                match press {
                    Press::Draw(page, line) => view.tell(Told::Stroke(page, line)),
                    Press::Words { moved: true, .. } if view.imp().tool.get() == Tool::Words && view.has_picked() => view.tell(Told::Words),
                    _ => {}
                }
                if view.has_picked() {
                    view.copy(&view.primary_clipboard());
                }
            }));
            self.add_controller(drag);
        }

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = view)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            if view.key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        }));
        self.add_controller(keys);
    }

    fn pressed(&self, click: &gtk::GestureClick, times: i32, x: f64, y: f64) {
        let imp = self.imp();
        self.grab_focus();
        if self.small() {
            let Some((page, _, _, inside)) = self.on_page(x, y) else { return };
            let mods = click.current_event_state() & (gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::CONTROL_MASK);
            if !imp.movable.get() || (mods.is_empty() && !inside) {
                self.choose([]);
            } else if !mods.is_empty() {
                return self.choose_by(page, mods);
            } else if !imp.chosen.borrow().contains(&page) {
                self.choose([page]);
            } else {
                // Several may be about to be dragged; a plain click ends with one, once the button is up.
                imp.press.replace(Press::Small(page));
            }
            return self.tell(Told::Picked(page));
        }
        if imp.look.get().stage {
            return match self.link_at(x, y) {
                Some(to) => _ = imp.press.replace(Press::Link(to)),
                None => self.step(if x < self.width() as f64 * 0.3 { -1 } else { 1 } * if imp.look.get().backwards { -1 } else { 1 }),
            };
        }
        let tool = imp.tool.get();
        if tool == Tool::Pen {
            let on = self.on_page(x, y).filter(|p| p.3);
            imp.press.replace(on.map_or(Press::Nothing, |(page, px, py, _)| Press::Draw(page, vec![[px, py]])));
            return;
        }
        let touch = click.device().is_some_and(|d| d.source() == gdk::InputSource::Touchscreen);
        let press = match (self.link_at(x, y), self.gap_at(x, y)) {
            (Some(to), _) if tool == Tool::Read => Press::Link(to),
            _ if tool == Tool::Point => Press::Nothing,
            // A finger scrolls.
            _ if touch => Press::Nothing,
            (_, Some((gap, true))) => {
                if times > 1 && let Some(text) = imp.texts.borrow().get(&gap.0) {
                    let at = self.on_page(x, y).map_or(gap.1, |(_, px, _, _)| if text.boxes.get(gap.1).is_none_or(|b| b[0] > px) { gap.1.saturating_sub(1) } else { gap.1 });
                    let (from, to) = words::around(&text.text, at, times > 2);
                    imp.picked.set(Some(((gap.0, from), (gap.0, to))));
                    self.queue_draw();
                    Press::Nothing
                } else {
                    let from = if click.current_event_state().contains(gdk::ModifierType::SHIFT_MASK) { imp.picked.get().map_or(gap, |(a, _)| a) } else { gap };
                    imp.picked.set((from != gap).then_some((from, gap)));
                    self.queue_draw();
                    Press::Words { from, moved: false }
                }
            }
            _ => {
                imp.picked.set(None);
                self.queue_draw();
                Press::Pan { from: self.offset() }
            }
        };
        imp.press.replace(press);
        self.point(x, y);
    }

    /// The line that is being drawn.
    pub fn line(&self) -> Option<(usize, Vec<[f32; 2]>)> {
        match &*self.imp().press.borrow() {
            Press::Draw(page, line) => Some((*page, line.clone())),
            _ => None,
        }
    }

    fn dragged(&self, drag: &gtk::GestureDrag, dx: f64, dy: f64) {
        let imp = self.imp();
        let Some((x, y)) = drag.start_point() else { return };
        let press = imp.press.borrow().clone();
        match press {
            Press::Pan { from } => self.scroll_to(from.0 - dx, from.1 - dy),
            Press::Draw(page, mut line) => {
                let Some(area) = self.over(page, [0.0; 4]) else { return };
                let (k, [w, h]) = (self.scale() as f32, self.paper(page).unwrap_or([0.0; 2]));
                // It ends at the edge of the paper.
                let to = [(((x + dx) as f32 - area.x()) / k).clamp(0.0, w), (((y + dy) as f32 - area.y()) / k).clamp(0.0, h)];
                if line.last().is_none_or(|l| (l[0] - to[0]).hypot(l[1] - to[1]) * k > 1.5) {
                    line.push(to);
                    imp.press.replace(Press::Draw(page, line));
                    self.queue_draw();
                }
            }
            Press::Words { from, moved } if moved || dx.hypot(dy) > 3.0 => {
                imp.press.replace(Press::Words { from, moved: true });
                let (x, y) = (x + dx, y + dy);
                // Past the edge the pages come along.
                let over = y.min(0.0) + (y - self.height() as f64).max(0.0);
                if over != 0.0 {
                    let (ox, oy) = self.offset();
                    self.scroll_to(ox, oy + over * 0.4);
                }
                if let Some((gap, _)) = self.gap_at(x, y) {
                    imp.picked.set(Some((from, gap)));
                    self.queue_draw();
                }
            }
            _ => {}
        }
    }

    pub fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let mods = mods & gtk::accelerator_get_default_mod_mask();
        let ctrl = mods == gdk::ModifierType::CONTROL_MASK;
        let look = self.imp().look.get();
        if ctrl && matches!(key, gdk::Key::c | gdk::Key::C | gdk::Key::Insert) {
            self.copy(&self.clipboard());
            return self.has_picked();
        }
        if ctrl && self.small() && matches!(key, gdk::Key::a | gdk::Key::A) {
            if self.imp().movable.get() {
                self.choose(0..self.count());
            }
            return true;
        }
        if self.small() && (mods.is_empty() || mods == gdk::ModifierType::SHIFT_MASK) {
            return self.small_key(key, mods);
        }
        if ctrl && matches!(key, gdk::Key::a | gdk::Key::A) {
            self.pick_all();
            return true;
        }
        if ctrl && matches!(key, gdk::Key::Home | gdk::Key::End) {
            self.go(if key == gdk::Key::Home { 0 } else { usize::MAX }, 0.0, false);
            return true;
        }
        if !(mods.is_empty() || mods == gdk::ModifierType::SHIFT_MASK) || self.small() {
            return false;
        }
        let h = self.height() as f64;
        let wide = self.imp().hadjustment.borrow().as_ref().is_some_and(|a| a.upper() > a.page_size() + 1.0);
        let (ox, oy) = self.offset();
        let shift = !mods.is_empty();
        match key {
            gdk::Key::space | gdk::Key::Page_Down | gdk::Key::Page_Up | gdk::Key::KP_Page_Down | gdk::Key::KP_Page_Up => {
                let back = matches!(key, gdk::Key::Page_Up | gdk::Key::KP_Page_Up) != (key == gdk::Key::space && shift);
                let by = if back { -1.0 } else { 1.0 };
                // A page that is all on the screen is turned, not pushed.
                if look.stage || self.fit() == Fit::Page { self.step(by as isize) } else { self.slide(oy + by * h * 0.9, true) }
            }
            gdk::Key::Home | gdk::Key::KP_Home => self.go(0, 0.0, false),
            gdk::Key::End | gdk::Key::KP_End => self.slide(f64::MAX, false),
            gdk::Key::Down | gdk::Key::KP_Down if !look.stage => self.scroll_to(ox, oy + 60.0),
            gdk::Key::Up | gdk::Key::KP_Up if !look.stage => self.scroll_to(ox, oy - 60.0),
            gdk::Key::Left | gdk::Key::Right if wide => self.scroll_to(ox + if key == gdk::Key::Left { -60.0 } else { 60.0 }, oy),
            gdk::Key::Left | gdk::Key::Right => self.step(if (key == gdk::Key::Right) != look.backwards { 1 } else { -1 }),
            gdk::Key::Down | gdk::Key::Return | gdk::Key::n => self.step(1),
            gdk::Key::Up | gdk::Key::BackSpace | gdk::Key::p => self.step(-1),
            _ => return false,
        }
        true
    }

    /// Bytes of drawn pages in memory. For the test script.
    #[cfg(debug_assertions)]
    pub fn held(&self) -> (usize, usize) {
        let pieces = self.imp().pieces.borrow();
        (pieces.len(), pieces.iter().map(Piece::bytes).sum())
    }

    /// Whether everything on the screen is drawn. For the test script.
    #[cfg(debug_assertions)]
    pub fn done(&self) -> bool {
        self.imp().settle.borrow().is_none() && !self.imp().pieces.borrow().is_empty() && !self.imp().jobs.borrow().values().any(|(_, rank)| rank.load(Relaxed) < 20)
    }
}

/// Light and dark change places while colours keep their hue, on paper that is not quite black.
fn night() -> (graphene::Matrix, graphene::Vec4) {
    const BLACK: f32 = 0.11;
    const RANGE: f32 = 0.8;
    let light = [0.213, 0.715, 0.072];
    let mut m = [0.0; 16];
    for (from, share) in light.iter().enumerate() {
        for to in 0..3 {
            m[from * 4 + to] = RANGE * (f32::from(from == to) - 2.0 * share);
        }
    }
    m[15] = 1.0;
    let plus = BLACK + RANGE;
    (graphene::Matrix::from_float(m), graphene::Vec4::new(plus, plus, plus, 0.0))
}
