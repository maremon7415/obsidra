//! Shows documents: as the pages they are, or as one column to read on the screen.


use obsidra_core::{t, tn};
use super::book::{Book, weigh};
use super::draw::Canvas;
use super::gallery::{self, Gallery};
use super::plane::{Plane, Scene};
use super::setter::{Item, Page, Setter, Tone};
use crate::preview::text;
use crate::settings;
use crate::ui;
use crate::viewer::picture::Canvas as Picture;
use crate::viewer::{Can, Frame, Reader, Zoom};
use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::doc::{self, Doc, LINE, Look};
use obsidra_core::{Cancel, Entry};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

/// Pixels of a point at the original size.
const PIXEL: f64 = 96.0 / 72.0;
/// Around and between pages.
const PAD: f64 = 28.0;
const GAP: f64 = 18.0;
/// The column to read in, at the original size.
const COLUMN: f64 = 720.0;

/// A place in the text: paragraph and byte.
pub type Spot = (u32, u32);
/// A match: paragraph, start and end.
pub type Spots = (u32, u32, u32);

/// Makes the document, away from the interface.
pub type Reading = Arc<dyn Fn(&std::path::Path) -> doc::Read<Doc> + Send + Sync>;

pub struct Pages {
    me: OnceCell<Weak<Self>>,
    /// None in a quick look, where the file is only shown.
    frame: Weak<Frame>,
    file: RefCell<PathBuf>,
    read: Reading,
    outer: gtk::Box,
    banner: adw::Banner,
    stage: gtk::Stack,
    split: adw::OverlaySplitView,
    plane: Plane,
    headings: gtk::ListView,
    aside: gtk::ToggleButton,
    as_pages: gtk::ToggleButton,
    as_column: gtk::ToggleButton,
    paper: gtk::MenuButton,
    doc: RefCell<Option<Arc<Doc>>>,
    outline: RefCell<Vec<(u8, String, u32)>>,
    weights: RefCell<Arc<Vec<u32>>>,
    words: Cell<usize>,
    gallery: RefCell<Option<Rc<Gallery>>>,
    /// What is on the screen, and what replaces it once it reaches as far.
    book: RefCell<Option<Rc<Book>>>,
    coming: RefCell<Option<(Rc<Book>, Option<(Spot, f64)>)>>,
    column: Cell<bool>,
    /// None shows pages in their own size, or as wide as the window when that is less.
    zoom: Cell<Option<f64>>,
    selected: Cell<Option<(Spot, Spot)>>,
    /// The word or paragraph that a drag began with.
    grip: Cell<Option<(Spot, Spot, i32)>>,
    pointer: Cell<(f64, f64)>,
    matches: RefCell<Vec<(u32, u32, u32)>>,
    now: Cell<usize>,
    looking: RefCell<(String, Cancel)>,
    reflow: RefCell<Option<glib::SourceId>>,
    ahead: Cell<bool>,
}

pub fn make(frame: &Rc<Frame>, _: &Arc<Entry>) -> Rc<dyn Reader> {
    Pages::new(Rc::downgrade(frame), frame.path())
}

fn toggle(icon: &str, name: &str) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder().focus_on_click(false).icon_name(icon).tooltip_text(name).css_classes(["flat"]).valign(gtk::Align::Center).build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

/// Colours code in documents that come without colours of their own.
fn colour_code(doc: &mut Doc) {
    let mut i = 0;
    while i < doc.paras.len() {
        let Some(kind) = doc.paras[i].code.clone() else {
            i += 1;
            continue;
        };
        let end = (i..doc.paras.len()).find(|j| doc.paras[*j].code.as_ref() != Some(&kind)).unwrap_or(doc.paras.len());
        if !kind.is_empty() {
            let whole = doc.paras[i..end].iter().map(|p| p.text.replace(LINE, " ")).collect::<Vec<_>>().join("\n") + "\n";
            let short = match &*kind { "rust" => "rs", "python" => "py", "javascript" | "typescript" => "js", "bash" | "shell" | "console" => "sh", "markdown" => "md", "ruby" => "rb", "c++" => "cpp", "csharp" | "c#" => "cs", "golang" => "go", "yml" => "yaml", "haskell" => "hs", "kotlin" => "kt", "perl" => "pl", k => k };
            let styled = text::code(&whole, &format!("a.{short}"), false, &Cancel::default());
            let mut runs = styled.runs.into_iter().peekable();
            let mut first = 0i32;
            for para in &mut doc.paras[i..end] {
                let base = para.look_at(0).clone();
                let old = std::mem::take(&mut para.text);
                let count = old.chars().count() as i32;
                para.spans.clear();
                let offsets: Vec<usize> = old.char_indices().map(|c| c.0).chain([old.len()]).collect();
                let mut at = 0i32;
                while let Some((a, b, look)) = runs.next_if(|r| r.0 < first + count) {
                    let (a, b) = ((a - first).clamp(at, count), (b - first).clamp(at, count));
                    let text::Look::Colour(r, g, blue) = look else { continue };
                    para.push(&old[offsets[at as usize]..offsets[a as usize]], &base);
                    para.push(&old[offsets[a as usize]..offsets[b as usize]], &Arc::new(Look { colour: Some([r, g, blue]), ..(*base).clone() }));
                    at = b;
                }
                para.push(&old[offsets[at as usize]..], &base);
                first += count + 1;
            }
        }
        i = end;
    }
}

impl Pages {
    pub fn new(frame: Weak<Frame>, path: PathBuf) -> Rc<Self> {
        Self::of(frame, path, Arc::new(doc::read))
    }

    /// Shows what is made of a file in another way.
    pub fn of(frame: Weak<Frame>, path: PathBuf, read: Reading) -> Rc<Self> {
        let shown = settings::get().documents;
        let plane = Plane::new();
        plane.add_css_class("paper-ground");
        plane.update_property(&[gtk::accessible::Property::Label(t!("Document"))]);
        let scroll = gtk::ScrolledWindow::builder().child(&plane).build();
        let headings = gtk::ListView::builder().single_click_activate(true).css_classes(["navigation-sidebar", "headings"]).build();
        headings.update_property(&[gtk::accessible::Property::Label(t!("Headings"))]);
        let list = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&headings).build();
        let split = adw::OverlaySplitView::builder().content(&scroll).sidebar(&list).min_sidebar_width(190.0).max_sidebar_width(300.0).sidebar_width_fraction(0.26).show_sidebar(false).css_classes(["document"]).build();
        // On a narrow window the headings lie over the text and go away once one is chosen.
        let hold = adw::BreakpointBin::builder().width_request(240).height_request(160).child(&split).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 720sp").expect("is well written"));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        hold.add_breakpoint(narrow);
        let stage = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vexpand(true).build();
        // A small file is there before anyone needs to be told to wait.
        let wait = gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        stage.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("empty"));
        stage.add_named(&wait, Some("wait"));
        stage.add_named(&hold, Some("text"));
        let banner = adw::Banner::new("");
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.append(&banner);
        outer.append(&stage);
        let (as_pages, as_column) = (toggle("view-paged-symbolic", t!("Show pages")), toggle("view-continuous-symbolic", t!("Show one column to read")));
        as_column.set_group(Some(&as_pages));
        let paper = gtk::MenuButton::builder().icon_name("weather-clear-symbolic").tooltip_text(t!("Paper colour")).css_classes(["flat"]).valign(gtk::Align::Center).build();
        paper.update_property(&[gtk::accessible::Property::Label(t!("Paper colour"))]);
        let pages = Rc::new(Pages {
            me: OnceCell::new(),
            frame,
            file: path.into(),
            read,
            outer,
            banner,
            stage,
            split,
            plane,
            headings,
            aside: toggle("sidebar-show-symbolic", t!("Headings (F9)")),
            as_pages,
            as_column,
            paper,
            doc: RefCell::default(),
            outline: RefCell::default(),
            weights: RefCell::default(),
            words: Cell::default(),
            gallery: RefCell::default(),
            book: RefCell::default(),
            coming: RefCell::default(),
            column: Cell::new(shown.column),
            zoom: Cell::default(),
            selected: Cell::default(),
            grip: Cell::default(),
            pointer: Cell::default(),
            matches: RefCell::default(),
            now: Cell::default(),
            looking: RefCell::default(),
            reflow: RefCell::default(),
            ahead: Cell::default(),
        });
        let _ = pages.me.set(Rc::downgrade(&pages));
        let scene: Weak<dyn Scene> = pages.me.get().expect("just set").clone();
        pages.plane.set_scene(scene);
        pages.aside.set_visible(false);
        pages.paper_menu();
        pages.connect();
        pages.load();
        pages
    }

    /// Markdown and web pages, which are written as text.
    fn source(&self) -> bool {
        self.file.borrow().extension().is_some_and(|e| ["md", "markdown", "mkd", "html", "htm", "xhtml"].iter().any(|k| e.eq_ignore_ascii_case(k)))
    }

    fn me(&self) -> Weak<Self> {
        self.me.get().cloned().unwrap_or_default()
    }

    fn load(self: &Rc<Self>) {
        if let Some(frame) = self.frame.upgrade() {
            self.file.replace(frame.path());
        }
        let (path, read) = (self.file.borrow().clone(), self.read.clone());
        glib::timeout_add_local_once(Duration::from_millis(250), glib::clone!(#[weak(rename_to = p)] self, move || if p.doc.borrow().is_none() {
            p.stage.set_visible_child_name("wait");
        }));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = p)] self, async move {
            let read = gio::spawn_blocking(move || {
                read(&path).map(|mut doc| {
                    colour_code(&mut doc);
                    (doc.outline(), weigh(&doc), doc.count().0, Arc::new(doc))
                })
            });
            let read = read.await.unwrap_or(Err(doc::Trouble::Damaged));
            let frame = p.frame.upgrade();
            match read {
                Ok((outline, weights, words, doc)) => {
                    let first = p.doc.borrow().is_none();
                    if first && doc.flowing {
                        p.column.set(true);
                    }
                    p.banner.set_title(doc.trouble.unwrap_or_default());
                    p.banner.set_revealed(doc.trouble.is_some());
                    p.words.set(words);
                    p.weights.replace(Arc::new(weights));
                    let me = Rc::downgrade(&p);
                    p.gallery.replace(Some(Gallery::new(doc.clone(), move || if let Some(p) = me.upgrade() { p.plane.queue_draw() })));
                    p.selected.set(None);
                    p.matches.borrow_mut().clear();
                    p.doc.replace(Some(doc));
                    p.fill_outline(outline, first);
                    p.sync();
                    p.stage.set_visible_child_name("text");
                    p.lay_out();
                    if let Some(frame) = frame {
                        frame.refresh();
                        if first {
                            p.plane.grab_focus();
                        }
                    }
                }
                // A file that is being written right now is no reason to take the old text away.
                Err(_) if p.doc.borrow().is_some() => {}
                Err(why) => super::fail(frame, &p.stage, t!("This document can’t be shown"), why),
            }
        }));
    }

    fn fill_outline(&self, outline: Vec<(u8, String, u32)>, first: bool) {
        let names = gtk::StringList::new(&outline.iter().map(|o| o.1.as_str()).collect::<Vec<_>>());
        self.aside.set_visible(outline.len() > 1);
        if first || outline.len() < 2 {
            self.split.set_show_sidebar(outline.len() > 1 && settings::get().documents.contents && self.frame.upgrade().is_some());
        }
        self.outline.replace(outline);
        self.headings.set_model(Some(&gtk::NoSelection::new(Some(names))));
    }

    fn sync(&self) {
        let column = self.column.get();
        self.as_pages.set_active(!column);
        self.as_column.set_active(column);
        self.paper.set_visible(column);
        self.plane.set_cursor_from_name(Some("text"));
    }

    /// The colour of the paper, for readers that show a text among other things.
    pub fn paper_button(&self) -> gtk::Widget {
        self.paper.clone().upcast()
    }

    /// The next page, or the one before; in a column, as much as there is to see.
    pub fn turn(&self, by: i32) {
        let Some((book, i)) = self.current() else { return };
        let to = if book.set.reading.is_some() { None } else { self.top(&book, (i as i64 + by as i64).max(0) as usize) };
        match to {
            Some(y) => self.plane.go(self.plane.at().0, y - PAD),
            None => self.plane.by(0.0, by as f64 * self.plane.view().1 * 0.9),
        }
    }

    // ---- laying out

    fn tone(&self) -> Tone {
        if !self.column.get() {
            return Tone::Paper;
        }
        settings::get().documents.tone.unwrap_or(if adw::StyleManager::default().is_dark() { Tone::Dark } else { Tone::Paper })
    }

    /// Pixels for a point.
    fn scale(&self) -> f64 {
        self.scale_in(self.plane.view().0)
    }

    fn scale_in(&self, view: f64) -> f64 {
        if let Some(zoom) = self.zoom.get() {
            return zoom * PIXEL;
        }
        if self.column.get() {
            return PIXEL;
        }
        // Pages on their side may be wider than the view; the others are what is read.
        let widest = self.doc.borrow().as_ref().map_or(600.0, |d| d.sections[0].width) as f64;
        ((view - PAD * 2.0) / widest).clamp(0.2, PIXEL)
    }

    /// The width of the column in points, for a view this wide.
    fn column_in(&self, view: f64) -> f32 {
        let scale = self.scale_in(view);
        ((COLUMN * scale / PIXEL).min(view - PAD * 2.0).max(120.0) / scale) as f32
    }

    /// Starts to set the document anew, for another width, mode or paper. What is read stays where it is.
    fn lay_out(&self) {
        let Some(doc) = self.doc.borrow().clone() else { return };
        let view = self.plane.view().0;
        if view < 8.0 {
            return; // The first size is still to come.
        }
        let reading = self.column.get().then(|| self.column_in(view));
        let same = self.book.borrow().as_ref().is_some_and(|b| Arc::ptr_eq(&b.set.doc, &doc) || b.set.doc.file == doc.file);
        let anchor = if same { self.anchor() } else { None };
        let me = self.me();
        let book = Book::new(doc, self.weights.borrow().clone(), self.tone(), reading, move || if let Some(p) = me.upgrade() { p.grown() });
        self.coming.replace(Some((book, anchor)));
    }

    /// The text at the top of the view, and how far below the top it is.
    fn anchor(&self) -> Option<(Spot, f64)> {
        let book = self.book.borrow().clone()?;
        let y = self.plane.at().1;
        if y < 4.0 {
            return None;
        }
        let first = self.sheet_at(&book, y)?;
        for i in first..first + 3 {
            let top = self.top(&book, i)?;
            let page = book.page(i)?;
            let scale = self.scale();
            let found = page.items.iter().filter_map(|item| match item {
                Item::Text { y: at, layout, para, from, .. } if top + (*at + layout.size().1 as f32 / pango::SCALE as f32) as f64 * scale > y => Some((*at, *para, *from, layout)),
                _ => None,
            });
            if let Some((at, para, from, layout)) = found.min_by(|a, b| a.0.total_cmp(&b.0)) {
                let into = ((y - top) / scale - at as f64).max(0.0);
                let byte = layout.xy_to_index(0, (into * pango::SCALE as f64) as i32).1.max(0) as u32;
                let line = layout.index_to_pos(byte as i32).y() as f64 / pango::SCALE as f64;
                return Some(((para, from + byte), top + (at as f64 + line) * scale - y));
            }
        }
        None
    }

    /// More pages are known.
    fn grown(&self) {
        let ready = self.coming.borrow().as_ref().is_some_and(|(book, anchor)| {
            let Some(((para, _), _)) = anchor else { return book.count() > 0 };
            let home = book.set.doc.homes.get(*para as usize).copied().unwrap_or(u32::MAX);
            book.done.get() || book.sheets.borrow().last().is_some_and(|s| s.start.at.block > home)
        });
        if ready && let Some((book, anchor)) = self.coming.take() {
            self.book.replace(Some(book.clone()));
            let place = anchor.and_then(|(spot, below)| {
                let (page, area) = book.place(spot.0, spot.1)?;
                Some(self.top(&book, page)? + area.y as f64 * self.scale() - below)
            });
            // Pages of different widths share their middle.
            let x = if self.zoom.get().is_none() { (self.content_width() - self.plane.view().0).max(0.0) / 2.0 } else { self.plane.at().0 };
            self.plane.go(x, place.unwrap_or(0.0));
            if !self.matches.borrow().is_empty() {
                self.plane.queue_draw();
            }
        }
        self.plane.queue_allocate();
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn gap(&self) -> f64 {
        if self.column.get() { 0.0 } else { GAP }
    }

    fn top(&self, book: &Book, i: usize) -> Option<f64> {
        book.sheets.borrow().get(i).map(|s| PAD + s.above as f64 * self.scale() + self.gap() * i as f64)
    }

    /// The page at a height, or the one before the gap there.
    fn sheet_at(&self, book: &Book, y: f64) -> Option<usize> {
        let sheets = book.sheets.borrow();
        let (scale, gap) = (self.scale(), self.gap());
        // Counted with their places: the search needs both.
        let (mut low, mut high) = (0, sheets.len());
        while low < high {
            let middle = (low + high) / 2;
            if PAD + sheets[middle].above as f64 * scale + gap * middle as f64 <= y { low = middle + 1 } else { high = middle }
        }
        (!sheets.is_empty()).then(|| low.max(1) - 1)
    }

    fn left(&self, width: f32) -> f64 {
        let (wide, content) = (self.plane.view().0, self.content_width());
        (((wide.max(content) - width as f64 * self.scale()) / 2.0) - self.plane.at().0).round()
    }

    fn content_width(&self) -> f64 {
        let scale = self.scale();
        let book = self.book.borrow();
        let Some(book) = &*book else { return 0.0 };
        match book.set.reading {
            Some(w) => w as f64 * scale,
            None => book.set.doc.sections.iter().map(|s| s.width).fold(0.0, f32::max) as f64 * scale + PAD * 2.0,
        }
    }

    /// The page under a point of the view, and the point on it.
    fn on_page(&self, x: f64, y: f64) -> Option<(Rc<Book>, usize, f32, f32)> {
        let book = self.book.borrow().clone()?;
        let i = self.sheet_at(&book, y + self.plane.at().1)?;
        let w = book.sheets.borrow()[i].w;
        let (scale, top) = (self.scale(), self.top(&book, i)?);
        Some((book, i, ((x - self.left(w)) / scale) as f32, ((y + self.plane.at().1 - top) / scale) as f32))
    }

    fn spot_at(&self, x: f64, y: f64) -> Option<(u32, u32, Option<u32>)> {
        let (book, i, px, py) = self.on_page(x, y)?;
        book.page(i)?.text_at(px, py)
    }

    fn link_at(&self, x: f64, y: f64) -> Option<Arc<str>> {
        let (book, i, px, py) = self.on_page(x, y)?;
        let page = book.page(i)?;
        let area = page.items.iter().rev().find_map(|item| match item { Item::Link(a, link) if a.has(px, py) => Some(link.clone()), _ => None });
        area.or_else(|| {
            let (para, _, on) = page.text_at(px, py)?;
            book.set.doc.paras[para as usize].look_at(on? as usize).link.clone()
        })
    }

    fn picture_at(&self, x: f64, y: f64) -> Option<u32> {
        let (book, i, px, py) = self.on_page(x, y)?;
        book.page(i)?.items.iter().rev().find_map(|item| match item { Item::Shape(a, s) if a.has(px, py) => s.picture, _ => None })
    }

    /// Scrolls until a place is seen.
    fn reveal(&self, spot: Spot, top: bool) {
        let Some(book) = self.book.borrow().clone() else { return };
        let Some((page, area)) = book.place(spot.0, spot.1) else { return };
        let Some(above) = self.top(&book, page) else { return };
        let (scale, (x, y), (w, h)) = (self.scale(), self.plane.at(), self.plane.view());
        let at = above + area.y as f64 * scale;
        let across = self.left(book.sheets.borrow()[page].w) + area.x as f64 * scale;
        let x = if across < 0.0 || across > w - 40.0 { x + across - w / 3.0 } else { x };
        if top {
            self.plane.go(x, at - 24.0);
        } else if at < y + 20.0 || at + area.h as f64 * scale > y + h - 20.0 {
            self.plane.go(x, at - h / 3.0);
        } else if x != self.plane.at().0 {
            self.plane.go(x, y);
        }
    }

    fn zoom_to(&self, zoom: Option<f64>, at: (f64, f64)) {
        let old = self.scale();
        let (x, y) = self.plane.at();
        self.zoom.set(zoom.map(|z| z.clamp(0.25, 5.0)));
        let k = self.scale() / old;
        if (k - 1.0).abs() > 1e-6 {
            // Gaps do not grow with the pages.
            let gaps = PAD + self.gap() * self.book.borrow().as_ref().and_then(|b| self.sheet_at(b, y + at.1)).unwrap_or(0) as f64;
            self.plane.go((x + at.0) * k - at.0, (y + at.1 - gaps) * k + gaps - at.1);
        }
        self.plane.queue_draw();
        self.told();
    }

    fn told(&self) {
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    // ---- what the user does

    fn connect(self: &Rc<Self>) {
        let plane = &self.plane;
        plane.on_zoom(glib::clone!(#[weak(rename_to = p)] self, move |by, at| p.zoom_to(Some(p.scale() / PIXEL * by), at)));
        if let Some(scroll) = plane.parent().and_downcast::<gtk::ScrolledWindow>() {
            scroll.vadjustment().connect_value_changed(glib::clone!(#[weak(rename_to = p)] self, move |_| p.told()));
        }

        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(#[weak(rename_to = p)] self, move |g, times, x, y| {
            p.plane.grab_focus();
            p.press(times, x, y, g.current_event_state().contains(gdk::ModifierType::SHIFT_MASK));
        }));
        click.connect_released(glib::clone!(#[weak(rename_to = p)] self, move |_, times, x, y| {
            let empty = p.selected.get().is_none_or(|(a, b)| a == b);
            if times == 1 && empty && let Some(link) = p.link_at(x, y) {
                p.follow(&link, x, y);
            } else if times == 2 && let Some(id) = p.picture_at(x, y) {
                p.enlarge(id);
            }
        }));
        plane.add_controller(click);

        let drag = gtk::GestureDrag::new();
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = p)] self, move |g, dx, dy| {
            let Some((x, y)) = g.start_point().map(|s| (s.0 + dx, s.1 + dy)) else { return };
            if dx.hypot(dy) < 3.0 && p.selected.get().is_none_or(|(a, b)| a == b) {
                return;
            }
            p.pointer.set((x, y));
            p.stretch(x, y);
            let (sx, sy) = p.plane.past(x, y);
            let weak = Rc::downgrade(&p);
            p.plane.drift(sx, sy, move || if let Some(p) = weak.upgrade() {
                let (x, y) = p.pointer.get();
                p.stretch(x, y);
            });
        }));
        drag.connect_drag_end(glib::clone!(#[weak(rename_to = p)] self, move |_, _, _| {
            p.plane.drift(0.0, 0.0, || {});
            p.grip.set(None);
            if let Some(text) = p.copied() {
                p.plane.primary_clipboard().set_text(&text);
            }
        }));
        plane.add_controller(drag);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = p)] self, move |_, x, y| {
            let cursor = if p.link_at(x, y).is_some() { "pointer" } else if p.picture_at(x, y).is_some() { "default" } else { "text" };
            p.plane.set_cursor_from_name(Some(cursor));
            p.plane.set_tooltip_text(p.link_at(x, y).filter(|l| !l.starts_with('#')).as_deref());
        }));
        plane.add_controller(motion);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = p)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, state| {
            let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
            let page = p.plane.view().1 * 0.9;
            match key.to_lower() {
                gdk::Key::c | gdk::Key::Insert if ctrl => p.copy(),
                gdk::Key::a if ctrl => p.select_all(),
                gdk::Key::F9 if p.aside.is_visible() => p.aside.set_active(!p.aside.is_active()),
                gdk::Key::Home | gdk::Key::KP_Home => p.plane.go(p.plane.at().0, 0.0),
                gdk::Key::End | gdk::Key::KP_End => p.plane.go(p.plane.at().0, f64::MAX),
                gdk::Key::space if state.contains(gdk::ModifierType::SHIFT_MASK) => p.plane.by(0.0, -page),
                gdk::Key::Page_Down | gdk::Key::KP_Page_Down | gdk::Key::space => p.plane.by(0.0, page),
                gdk::Key::Page_Up | gdk::Key::KP_Page_Up => p.plane.by(0.0, -page),
                gdk::Key::Down | gdk::Key::KP_Down => p.plane.by(0.0, 56.0),
                gdk::Key::Up | gdk::Key::KP_Up => p.plane.by(0.0, -56.0),
                gdk::Key::Left | gdk::Key::KP_Left if !state.contains(gdk::ModifierType::ALT_MASK) => p.plane.by(-56.0, 0.0),
                gdk::Key::Right | gdk::Key::KP_Right if !state.contains(gdk::ModifierType::ALT_MASK) => p.plane.by(56.0, 0.0),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        plane.add_controller(keys);

        ui::on_context(plane, glib::clone!(#[weak(rename_to = p)] self, move |at| p.menu(at)));

        for (button, column) in [(&self.as_pages, false), (&self.as_column, true)] {
            button.connect_clicked(glib::clone!(#[weak(rename_to = p)] self, move |_| p.set_column(column)));
        }
        self.split.bind_property("show-sidebar", &self.aside, "active").bidirectional().sync_create().build();
        self.aside.connect_clicked(|b| {
            let on = b.is_active();
            settings::update(|s| s.documents.contents = on);
        });
        self.headings.set_factory(Some(&self.heading_rows()));
        self.headings.connect_activate(glib::clone!(#[weak(rename_to = p)] self, move |_, at| {
            let Some(para) = p.outline.borrow().get(at as usize).map(|o| o.2) else { return };
            p.reveal((para, 0), true);
            p.plane.grab_focus();
            if p.split.is_collapsed() {
                p.split.set_show_sidebar(false);
            }
        }));
        adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak(rename_to = p)] self, move |_| if p.column.get() && settings::get().documents.tone.is_none() {
            p.lay_out();
        }));
    }

    fn heading_rows(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let label = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
            item.downcast_ref::<gtk::ListItem>().expect("list items").set_child(Some(&label));
        });
        factory.connect_bind(glib::clone!(#[weak(rename_to = p)] self, move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("list items");
            let Some(label) = item.child().and_downcast::<gtk::Label>() else { return };
            let outline = p.outline.borrow();
            let Some((level, words, _)) = outline.get(item.position() as usize) else { return };
            let least = outline.iter().map(|o| o.0).min().unwrap_or(1);
            let deep = level.saturating_sub(least).min(5);
            label.set_text(words);
            label.set_tooltip_text(Some(words));
            label.set_margin_start(deep as i32 * 14);
            if deep == 0 { label.remove_css_class("soft") } else { label.add_css_class("soft") }
        }));
        factory
    }

    fn set_column(&self, column: bool) {
        if self.column.replace(column) == column {
            return;
        }
        if self.doc.borrow().as_ref().is_some_and(|d| !d.flowing) {
            settings::update(|s| s.documents.column = column);
        }
        self.sync();
        self.lay_out();
        self.told();
    }

    fn paper_menu(self: &Rc<Self>) {
        let popover = gtk::Popover::builder().css_classes(["menu"]).build();
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let mut first: Option<gtk::CheckButton> = None;
        for (name, tone) in [(t!("Like the app"), None), (t!("White"), Some(Tone::Paper)), (t!("Sepia"), Some(Tone::Sepia)), (t!("Dark"), Some(Tone::Dark))] {
            let choice = gtk::CheckButton::builder().label(name).css_classes(["paper-choice"]).build();
            choice.set_group(first.as_ref());
            first.get_or_insert_with(|| choice.clone());
            choice.set_active(settings::get().documents.tone == tone);
            choice.connect_toggled(glib::clone!(#[weak(rename_to = p)] self, #[weak] popover, move |c| if c.is_active() && settings::get().documents.tone != tone {
                settings::update(|s| s.documents.tone = tone);
                popover.popdown();
                p.lay_out();
            }));
            column.append(&choice);
        }
        popover.set_child(Some(&column));
        let me = self.me();
        popover.connect_closed(move |_| if let Some(p) = me.upgrade() { p.plane.grab_focus(); });
        self.paper.set_popover(Some(&popover));
    }

    /// Words and paragraphs around a place, for a double and a triple click.
    fn around(&self, spot: Spot, times: i32) -> (Spot, Spot) {
        let doc = self.doc.borrow();
        let Some(para) = doc.as_ref().and_then(|d| d.paras.get(spot.0 as usize)) else { return (spot, spot) };
        let text = &para.text;
        match times {
            2 => {
                let at = (spot.1 as usize).min(text.len());
                let word = |c: char| c.is_alphanumeric() || c == '_' || c == '’' || c == '\'';
                let a = text[..at].rfind(|c| !word(c)).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
                let b = text[at..].find(|c| !word(c)).map_or(text.len(), |i| at + i);
                // Between two words the click takes the sign itself.
                let b = if a == b { b + text[b..].chars().next().map_or(0, char::len_utf8) } else { b };
                ((spot.0, a as u32), (spot.0, b as u32))
            }
            3 => ((spot.0, 0), (spot.0, text.len() as u32)),
            _ => (spot, spot),
        }
    }

    fn press(&self, times: i32, x: f64, y: f64, more: bool) {
        let Some((para, byte, on)) = self.spot_at(x, y) else { return };
        let spot = if times == 2 { (para, on.unwrap_or(byte)) } else { (para, byte) };
        let (a, b) = self.around(spot, times);
        if more && let Some((from, _)) = self.selected.get() {
            self.grip.set(Some((from, from, 1)));
            self.selected.set(Some((from, spot)));
        } else {
            self.grip.set(Some((a, b, times)));
            self.selected.set(Some((a, b)));
        }
        self.plane.queue_draw();
    }

    /// Selects from where the drag began up to a point.
    fn stretch(&self, x: f64, y: f64) {
        let Some((from, until, times)) = self.grip.get() else { return };
        let Some((para, byte, _)) = self.spot_at(x, y) else { return };
        let (a, b) = self.around((para, byte), times);
        self.selected.set(Some(if a < from { (until, a) } else { (from, b.max(until)) }));
        self.plane.queue_draw();
    }

    fn range(&self) -> Option<(Spot, Spot)> {
        self.selected.get().map(|(a, b)| (a.min(b), a.max(b))).filter(|(a, b)| a < b)
    }

    fn copied(&self) -> Option<String> {
        let (a, b) = self.range()?;
        Some(self.doc.borrow().as_ref()?.copy(a, b)).filter(|t| !t.is_empty())
    }

    fn copy(&self) {
        if let Some(text) = self.copied() {
            self.plane.clipboard().set_text(&text);
        }
    }

    fn select_all(&self) {
        let last = self.doc.borrow().as_ref().and_then(|d| Some((d.homes.iter().rposition(|h| *h != u32::MAX)? as u32, d)).map(|(i, d)| (i, d.paras[i as usize].text.len() as u32)));
        let first = self.doc.borrow().as_ref().and_then(|d| d.homes.iter().position(|h| *h != u32::MAX)).unwrap_or(0) as u32;
        if let Some(last) = last {
            self.selected.set(Some(((first, 0), last)));
            self.plane.queue_draw();
        }
    }

    fn menu(self: &Rc<Self>, at: Option<(f64, f64)>) {
        let mut items: Vec<(&'static str, Box<dyn Fn()>)> = vec![];
        let me = self.me();
        let act = move |run: fn(&Rc<Self>)| -> Box<dyn Fn()> {
            let me = me.clone();
            Box::new(move || if let Some(p) = me.upgrade() { run(&p) })
        };
        if self.range().is_some() {
            items.push((t!("Copy"), act(|p| p.copy())));
        }
        items.push((t!("Select all"), act(|p| p.select_all())));
        if let Some((x, y)) = at {
            if let Some(link) = self.link_at(x, y).filter(|l| !l.starts_with('#')) {
                items.push(ui::gap());
                items.push((t!("Copy link"), Box::new(glib::clone!(#[weak(rename_to = p)] self, move || p.plane.clipboard().set_text(&link)))));
            }
            if let Some(id) = self.picture_at(x, y) {
                items.push(ui::gap());
                items.push((t!("Show picture larger"), Box::new(glib::clone!(#[weak(rename_to = p)] self, move || p.enlarge(id)))));
            }
        }
        ui::popup(&self.plane, at, items);
    }

    /// Goes where a link leads. What leaves the document is asked about first.
    fn follow(self: &Rc<Self>, link: &str, x: f64, y: f64) {
        if let Some(n) = link.strip_prefix("#note-").and_then(|n| n.parse::<usize>().ok()) {
            return self.show_note(n, x, y);
        }
        let Some(doc) = self.doc.borrow().clone() else { return };
        let Some(frame) = self.frame.upgrade() else { return };
        if let Some(name) = link.strip_prefix('#') {
            match doc.names.get(name).or_else(|| doc.names.get(link)) {
                Some(para) => self.reveal((*para, 0), true),
                None if name.is_empty() => self.plane.go(0.0, 0.0),
                None => frame.toast(t!("The place this link leads to is not in the document")),
            }
            return;
        }
        open_link(&frame, link);
    }

    fn show_note(&self, n: usize, x: f64, y: f64) {
        let doc = self.doc.borrow();
        let Some(doc) = doc.as_ref() else { return };
        let Some(blocks) = doc.notes.get(n) else { return };
        let mut words = vec![];
        doc::each_para(blocks, &doc.paras, &mut |p| if let Some(p) = doc.paras.get(p as usize) { words.push(p.plain(0, p.text.len()).trim().to_owned()) }, 0);
        let label = gtk::Label::builder().label(words.join("\n")).wrap(true).wrap_mode(pango::WrapMode::WordChar).max_width_chars(52).xalign(0.0).selectable(true).build();
        let popover = gtk::Popover::builder().child(&label).css_classes(["note"]).build();
        popover.set_parent(&self.plane);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32 - 4, y as i32 - 6, 8, 12)));
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        popover.popup();
        label.select_region(0, 0);
    }

    fn enlarge(&self, id: u32) {
        let Some(texture) = self.gallery.borrow().as_ref().and_then(|g| g.find(id)) else { return };
        let Some(frame) = self.frame.upgrade() else { return };
        let (w, h) = (frame.window.width() - 60, frame.window.height() - 60);
        let (picture, size) = (Picture::new(), (texture.width(), texture.height()));
        picture.show(texture, size, true, true);
        let page = adw::ToolbarView::builder().content(&picture).build();
        page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Picture"), "")).build());
        adw::Dialog::builder().title(t!("Picture")).child(&page).content_width(w).content_height(h).build().present(Some(&frame.window));
    }

    /// Marks to paint under the letters of a paragraph.
    fn marks(&self, para: u32, accent: gdk::RGBA) -> Vec<(u32, u32, gdk::RGBA)> {
        marks(para, &self.matches.borrow(), self.now.get(), self.range(), accent)
    }

    /// Lays out the pages around the seen ones while nothing else is to do.
    fn look_ahead(&self, first: usize, last: usize) {
        if self.ahead.replace(true) {
            return;
        }
        let me = self.me();
        glib::idle_add_local_full(glib::Priority::LOW, move || {
            let Some(p) = me.upgrade() else { return glib::ControlFlow::Break };
            let book = p.book.borrow().clone();
            let next = book.as_ref().and_then(|b| [last + 1, first.wrapping_sub(1), last + 2].into_iter().find(|i| *i < b.count() && !b.is_laid(*i)));
            if let (Some(book), Some(i)) = (book, next) {
                book.page(i);
                return glib::ControlFlow::Continue;
            }
            p.ahead.set(false);
            glib::ControlFlow::Break
        });
    }

    fn current(&self) -> Option<(Rc<Book>, usize)> {
        let book = self.book.borrow().clone()?;
        let i = self.sheet_at(&book, self.plane.at().1 + self.plane.view().1 * 0.4)?;
        Some((book, i))
    }
}

impl Scene for Pages {
    fn size(&self, view: (f64, f64)) -> (f64, f64) {
        if self.doc.borrow().is_some() {
            let column = self.column.get().then(|| self.column_in(view.0));
            let fits = |b: &Book| match (b.set.reading, column) { (Some(a), Some(b)) => (a - b).abs() < 0.5, (None, None) => true, _ => false };
            let coming = self.coming.borrow().as_ref().map(|c| fits(&c.0));
            if !coming.unwrap_or_else(|| self.book.borrow().as_ref().is_some_and(|b| fits(b))) {
                // Not at every pixel of a window that is being made wider.
                let wait = if self.book.borrow().is_some() { 90 } else { 0 };
                let me = self.me();
                let source = glib::timeout_add_local_once(Duration::from_millis(wait), move || if let Some(p) = me.upgrade() {
                    p.reflow.take();
                    p.lay_out();
                });
                if let Some(old) = self.reflow.replace(Some(source)) {
                    old.remove();
                }
            }
        }
        let Some(book) = self.book.borrow().clone() else { return (0.0, 0.0) };
        let (tall, count) = book.whole();
        (self.content_width(), PAD * 2.0 + tall as f64 * self.scale_in(view.0) + self.gap() * (count as f64 - 1.0).max(0.0))
    }

    /// Pages that fit the width grow and shrink with the window: the same lines stay at the top.
    fn resized(&self, old: (f64, f64), new: (f64, f64), (_, y): (f64, f64)) -> Option<(f64, f64)> {
        if self.zoom.get().is_some() || self.column.get() {
            return None;
        }
        let k = self.scale_in(new.0) / self.scale_in(old.0);
        let gaps = PAD + self.gap() * self.book.borrow().as_ref().and_then(|b| self.sheet_at(b, y * k)).unwrap_or(0) as f64;
        Some(((self.content_width() - new.0).max(0.0) / 2.0, if y > gaps { (y - gaps) * k + gaps } else { y }))
    }

    fn draw(&self, snapshot: &gtk::Snapshot, at: (f64, f64), view: (f64, f64)) {
        let Some(book) = self.book.borrow().clone() else { return };
        let Some(gallery) = self.gallery.borrow().clone() else { return };
        let column = book.set.reading.is_some();
        let tone = book.set.tone;
        let ground = match (tone, book.set.doc.paper) { (Tone::Paper, Some(paper)) => paper, _ => tone.ground() };
        let ground = super::draw::rgba(ground, 1.0);
        if column {
            snapshot.append_color(&ground, &graphene::Rect::new(0.0, 0.0, view.0 as f32, view.1 as f32));
        }
        let Some(first) = self.sheet_at(&book, at.1) else { return };
        let scale = self.scale();
        let marked = self.range().is_some() || !self.matches.borrow().is_empty();
        let accent = self.plane.color();
        let paint = |para| self.marks(para, accent);
        let mut last = first;
        for i in first..book.count() {
            let Some(top) = self.top(&book, i).map(|t| (t - at.1).round()) else { break };
            if top > view.1 {
                break;
            }
            last = i;
            let sheet = book.sheets.borrow()[i];
            let area = graphene::Rect::new(self.left(sheet.w) as f32, top as f32, (sheet.w as f64 * scale) as f32, (sheet.h as f64 * scale) as f32);
            if !column {
                let edge = gsk::RoundedRect::from_rect(area, 2.0);
                snapshot.append_outset_shadow(&edge, &gdk::RGBA::new(0.0, 0.0, 0.0, 0.10), 0.0, 0.0, 1.0, 0.0);
                snapshot.append_outset_shadow(&edge, &gdk::RGBA::new(0.0, 0.0, 0.0, 0.16), 0.0, 3.0, 0.0, 12.0);
                snapshot.push_rounded_clip(&edge);
                snapshot.append_color(&ground, &area);
            }
            snapshot.save();
            snapshot.translate(&graphene::Point::new(area.x(), area.y()));
            snapshot.scale(scale as f32, scale as f32);
            book.draw(i, snapshot, &gallery, marked.then_some(&paint));
            snapshot.restore();
            if !column {
                snapshot.pop();
            }
        }
        self.look_ahead(first, last);
    }
}

impl Reader for Pages {
    fn widget(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }

    fn can(&self) -> Can {
        let here = self.doc.borrow().is_some();
        Can { find: here, zoom: here, print: here, ..Can::default() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        let modes = gtk::Box::builder().spacing(2).build();
        modes.append(&self.as_pages);
        modes.append(&self.as_column);
        let mut out: Vec<gtk::Widget> = vec![self.aside.clone().upcast(), self.paper.clone().upcast(), modes.upcast()];
        if let Some(frame) = self.frame.upgrade().filter(|_| self.source()) {
            let edit = ui::icon_button("document-edit-symbolic", t!("Edit the source"));
            // The switch to the editor, which has a button of its own to come back.
            edit.connect_clicked(glib::clone!(#[weak] frame, move |_| frame.show_as(crate::viewer::text::make)));
            out.insert(0, edit.upcast());
        }
        out
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        // Text with a source is changed right here.
        if self.source() { vec![] } else { super::elsewhere() }
    }

    fn facts(&self) -> String {
        let Some((book, i)) = self.current() else { return String::new() };
        let words = tn!("{n} word", "{n} words", n = self.words.get());
        let place = if book.set.reading.is_some() {
            let (y, h) = (self.plane.at().1, self.plane.view().1);
            let all = Scene::size(self, self.plane.view()).1;
            t!("{percent}% read", percent = if all > h + 1.0 { (y / (all - h) * 100.0).round() as i64 } else { 100 })
        } else if book.done.get() {
            t!("Page {number} of {count}", number = i + 1, count = book.count())
        } else {
            t!("Page {number}", number = i + 1)
        };
        if self.source() { format!("{place} · {words}") } else { t!("{place} · {words} · for viewing only", place, words) }
    }

    fn zoom(&self, how: Zoom) {
        let (w, h) = self.plane.view();
        let now = self.scale() / PIXEL;
        self.zoom_to(match how { Zoom::In => Some(now * 1.15), Zoom::Out => Some(now / 1.15), Zoom::Reset => None }, (w / 2.0, h / 3.0));
    }

    fn find(&self, words: &str, step: i32) {
        let Some(frame) = self.frame.upgrade() else { return };
        let same = self.looking.borrow().0 == words;
        if same && !words.is_empty() {
            let count = self.matches.borrow().len();
            if count > 0 {
                self.now.set((self.now.get() as i64 + step as i64).rem_euclid(count as i64) as usize);
                self.show_match();
            }
            return frame.found(if count == 0 { 0 } else { self.now.get() + 1 }, count);
        }
        let stop = Cancel::default();
        std::mem::replace(&mut *self.looking.borrow_mut(), (words.to_owned(), stop.clone())).1.cancel();
        if words.is_empty() {
            self.matches.borrow_mut().clear();
            self.plane.queue_draw();
            return frame.found(0, 0);
        }
        let Some(doc) = self.doc.borrow().clone() else { return };
        let words = words.to_owned();
        let from = self.anchor().map_or((0, 0), |a| a.0);
        let me = self.me();
        glib::spawn_future_local(async move {
            let wanted = stop.clone();
            let found = gio::spawn_blocking(move || {
                let mut all = doc.find(&words, 50_000, &stop);
                // Headers have no place of their own in the text.
                let mut noted = std::collections::HashSet::new();
                doc.notes.iter().for_each(|n| doc::each_para(n, &doc.paras, &mut |p| _ = noted.insert(p), 0));
                all.retain(|m| doc.homes[m.0 as usize] != u32::MAX || noted.contains(&m.0));
                all
            });
            let found = found.await.unwrap_or_default();
            let Some(p) = me.upgrade().filter(|_| !wanted.is_cancelled()) else { return };
            let count = found.len();
            let first = found.partition_point(|m| (m.0, m.1) < from);
            p.now.set(if first < count { first } else { 0 });
            p.matches.replace(found);
            if count > 0 {
                p.show_match();
            }
            p.plane.queue_draw();
            if let Some(frame) = p.frame.upgrade() {
                frame.found(if count == 0 { 0 } else { p.now.get() + 1 }, count);
            }
        });
    }

    fn print(&self) {
        if let (Some(doc), Some(frame)) = (self.doc.borrow().clone(), self.frame.upgrade()) {
            print_doc(&frame, doc);
        }
    }

    fn changed(&self) {
        if let Some(p) = self.me().upgrade() {
            p.load();
        }
    }

    fn leave(&self) {
        self.looking.borrow().1.cancel();
        if let Some(timer) = self.reflow.take() {
            timer.remove();
        }
        self.book.take();
        self.coming.take();
        self.gallery.take();
        self.doc.take();
    }
}

impl Pages {
    fn show_match(&self) {
        let at = self.matches.borrow().get(self.now.get()).copied();
        if let Some((para, from, _)) = at {
            self.reveal((para, from), false);
            self.plane.queue_draw();
        }
    }
}

/// Asks before anything outside is opened.
pub fn open_link(frame: &Rc<Frame>, link: &str) {
    let known = ["http://", "https://", "mailto:"].iter().any(|s| link.to_lowercase().starts_with(s));
    if !known {
        return frame.toast(&t!("This link leads out of the document: {link}", link));
    }
    let (frame, link) = (frame.clone(), link.to_owned());
    glib::spawn_future_local(async move {
        let dialog = adw::AlertDialog::new(Some(t!("Open this link?")), Some(&link));
        dialog.add_responses(&[("no", t!("Cancel")), ("yes", t!("Open"))]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("yes"));
        dialog.set_close_response("no");
        if dialog.choose_future(Some(&frame.window)).await == "yes" && !crate::lang::browse(&frame.window, &link).await {
            frame.toast(t!("No app is installed that opens this link"));
        }
    });
}

/// The marks to paint in a paragraph: matches of the search, and what is selected.
pub fn marks(para: u32, matches: &[Spots], now: usize, range: Option<(Spot, Spot)>, accent: gdk::RGBA) -> Vec<(u32, u32, gdk::RGBA)> {
    let mut out = vec![];
    let from = matches.partition_point(|m| m.0 < para);
    for (i, (_, a, b)) in matches[from..].iter().take_while(|m| m.0 == para).enumerate() {
        out.push((*a, *b, if from + i == now { gdk::RGBA::new(1.0, 0.58, 0.1, 0.75) } else { gdk::RGBA::new(1.0, 0.82, 0.2, 0.42) }));
    }
    if let Some((a, b)) = range
        && para >= a.0
        && para <= b.0
    {
        out.push((if para == a.0 { a.1 } else { 0 }, if para == b.0 { b.1 } else { u32::MAX }, accent.with_alpha(0.32)));
    }
    out
}

/// The pictures a page needs, decoded.
pub fn pictures(page: &Page) -> Vec<u32> {
    let mut out: Vec<u32> = page.items.iter().flat_map(|item| match item {
        Item::Shape(_, s) => [s.picture, if let doc::Fill::Picture(id) = s.fill { Some(id) } else { None }],
        _ => [None; 2],
    }).flatten().collect();
    out.sort_unstable();
    out.dedup();
    out
}

pub fn print_doc(frame: &Rc<Frame>, doc: Arc<Doc>) {
    let frame = frame.clone();
    glib::spawn_future_local(async move {
        let again = doc.clone();
        let starts = gio::spawn_blocking(move || {
            let mut all = vec![];
            super::book::paginate(&Setter::new(again, Tone::Paper, None), &Cancel::default(), |batch| {
                all.extend(batch);
                true
            });
            all
        });
        let Ok(starts) = starts.await else { return };
        let set = Setter::new(doc.clone(), Tone::Paper, None);
        set.set_count(starts.len());
        print(&frame, doc, starts.iter().map(|s| (s.1, s.2)).collect(), move |i| set.page(&starts[i].0, true));
    });
}

/// Prints pages of these sizes; `lay` makes each when its turn comes.
pub fn print(frame: &Rc<Frame>, doc: Arc<Doc>, sizes: Vec<(f32, f32)>, lay: impl Fn(usize) -> Page + 'static) {
    let op = gtk::PrintOperation::new();
    op.set_n_pages(sizes.len() as i32);
    op.set_use_full_page(true);
    op.set_unit(gtk::Unit::Points);
    op.set_embed_page_setup(true);
    op.set_job_name(&doc.file.file_name().unwrap_or_default().to_string_lossy());
    let sizes = Rc::new(sizes);
    op.connect_request_page_setup(glib::clone!(#[strong] sizes, move |_, _, i, setup| {
        let wide = sizes.get(i as usize).is_some_and(|s| s.0 > s.1);
        setup.set_orientation(if wide { gtk::PageOrientation::Landscape } else { gtk::PageOrientation::Portrait });
    }));
    op.connect_draw_page(move |op, context, i| {
        let Some((w, h)) = sizes.get(i as usize).copied() else { return };
        let page = lay(i as usize);
        op.set_defer_drawing();
        let ids = pictures(&page);
        let (doc, op, context) = (doc.clone(), op.clone(), context.clone());
        glib::spawn_future_local(async move {
            let mut ready = HashMap::new();
            for id in ids {
                let doc = doc.clone();
                let made = gio::spawn_blocking(move || gallery::load(&doc, id).and_then(|p| p.save_to_bufferv("png", &[]).ok()));
                // Pixbufs stay on their thread; the file of one may travel.
                if let Ok(Some(bytes)) = made.await
                    && let Ok(p) = gtk::gdk_pixbuf::Pixbuf::from_read(std::io::Cursor::new(bytes))
                {
                    ready.insert(id, p);
                }
            }
            let cr = context.cairo_context();
            // Another paper than the document was written for: as large as fits, in the middle.
            let (pw, ph) = (context.width(), context.height());
            let fit = (pw / w as f64).min(ph / h as f64);
            let fit = if (fit - 1.0).abs() < 0.02 { 1.0 } else { fit };
            cr.translate((pw - w as f64 * fit) / 2.0, (ph - h as f64 * fit) / 2.0);
            cr.scale(fit, fit);
            page.draw(&Canvas::Paper(&cr, &|id| ready.get(&id).cloned()), Tone::Paper, &|_| vec![]);
            op.draw_page_finish();
        });
    });
    op.set_allow_async(true);
    op.set_show_progress(true);
    let toast = Rc::downgrade(frame);
    op.connect_done(move |op, result| if result == gtk::PrintOperationResult::Error && let Some(frame) = toast.upgrade() {
        let why = op.error().map(|e| e.to_string()).unwrap_or_default();
        frame.toast(&t!("The file was not printed. {why}", why));
    });
    // Test runs can't use the dialog.
    let file = if cfg!(debug_assertions) { std::env::var_os("OBSIDRA_PRINT_TO") } else { None };
    let how = if let Some(file) = &file {
        op.set_export_filename(file);
        gtk::PrintOperationAction::Export
    } else {
        gtk::PrintOperationAction::PrintDialog
    };
    // It runs a main loop of its own, which a future must not start.
    let frame = frame.clone();
    glib::idle_add_local_once(move || if let Err(e) = op.run(how, Some(&frame.window)) {
        frame.toast(&t!("The file was not printed. {e}", e));
    });
}

/// The first page as a picture, for thumbnails.
pub fn first_page(path: &std::path::Path, px: i32) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    let doc = Arc::new(doc::read(path).ok()?);
    let set = Setter::new(doc.clone(), Tone::Paper, None);
    let page = set.page(&set.start(), true);
    paint(&doc, &page, px)
}

pub fn paint(doc: &Doc, page: &Page, px: i32) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    let scale = px as f64 / page.width.max(page.height) as f64;
    let ready: HashMap<u32, _> = pictures(page).into_iter().filter_map(|id| Some((id, gallery::load(doc, id)?))).collect();
    crate::thumbs::draw::paint((page.width as f64 * scale) as i32, (page.height as f64 * scale) as i32, |cr| {
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.paint();
        cr.scale(scale, scale);
        page.draw(&Canvas::Paper(cr, &|id| ready.get(&id).cloned()), Tone::Paper, &|_| vec![]);
    })
}

