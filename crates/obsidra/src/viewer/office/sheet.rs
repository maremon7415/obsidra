//! Sheets: a grid that draws only the cells that are seen, with everything a sheet needs to be read, and
//! tables kept as text, whose cells can be changed.

use obsidra_core::{t, tn};
use super::draw::{Area, Canvas, named, rgba};
use super::fonts::Fonts;
use super::gallery::Gallery;
use super::plane::{Plane, Scene};
use super::setter::{Flow, Page, Setter, Tone, context};
use crate::ui;
use crate::viewer::text::unsaved_dir;
use crate::viewer::{Can, Done, Frame, Reader, Zoom};
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::doc::grid::{self, Across, Body, Grid, Range, Tell, Value, letters};
use obsidra_core::doc::separated::Separated;
use obsidra_core::kinds::database::{self, Rows};
use obsidra_core::doc::{self, Border, Rise, Stand, Under};
use obsidra_core::text::{Refused, keep};
use obsidra_core::{Cancel, Entry, format, ops};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// Pixels of a point.
const PIXEL: f64 = 96.0 / 72.0;
const HEAD: f64 = 26.0;
const SPARE_ROWS: u32 = 30;
const SPARE_COLUMNS: u32 = 4;
/// Cells that go to the clipboard at once.
const MOST_COPIED: u64 = 4_000_000;
/// How small a sheet may become on paper to get its columns on one page.
const SMALLEST: f64 = 0.6;
const MOST_FOUND: usize = 50_000;

#[derive(Clone)]
enum Table {
    Grid(Arc<Grid>),
    Text(Arc<RwLock<Separated>>),
    /// A table of a database, of which only what is looked at is in memory.
    Far(Arc<Rows>),
}

/// Where rows or columns begin, in pixels at the original size.
#[derive(Default)]
struct Axis {
    /// The end of each.
    ends: Vec<f64>,
    /// What follows after the last one of `ends`, each this large.
    usual: f64,
    count: u32,
}

impl Axis {
    fn start(&self, i: u32) -> f64 {
        let known = self.ends.len() as u32;
        if i == 0 { 0.0 } else if i <= known { self.ends[i as usize - 1] } else { self.ends.last().copied().unwrap_or(0.0) + (i - known) as f64 * self.usual }
    }

    fn size(&self, i: u32) -> f64 {
        self.start(i + 1) - self.start(i)
    }

    /// The one at a place.
    fn at(&self, v: f64) -> u32 {
        self.beyond(v).min(self.count.saturating_sub(1))
    }

    /// The same, as if they went on for ever: a picture may stand beside the last one.
    fn beyond(&self, v: f64) -> u32 {
        let known = self.ends.len();
        let i = self.ends.partition_point(|e| *e <= v);
        let i = if i < known { i } else { known + ((v - self.ends.last().copied().unwrap_or(0.0)) / self.usual.max(1.0)).max(0.0) as usize };
        i as u32
    }

    fn whole(&self) -> f64 {
        self.start(self.count)
    }
}

/// Which of them go together on a page of this length: first, and one after the last.
fn split(axis: &Axis, from: u32, to: u32, long: f64) -> Vec<(u32, u32)> {
    let mut out = vec![(from, from)];
    for i in from..to {
        let last = out.last_mut().expect("never empty");
        if last.1 > last.0 && axis.start(i + 1) - axis.start(last.0) > long {
            out.push((i, i + 1));
        } else {
            last.1 = i + 1;
        }
    }
    out
}

/// A cell, ready to be drawn.
struct Painted {
    layout: Option<pango::Layout>,
    ink: gdk::RGBA,
    fill: Option<gdk::RGBA>,
    borders: [Option<Border>; 4],
    across: Across,
    stand: Stand,
    /// Width and height of the text.
    size: (f64, f64),
    turn: f64,
    indent: f64,
    /// Words go on over empty cells beside them; numbers become a row of "#".
    flows: bool,
    number: bool,
    wrap: bool,
}

struct Edit {
    entry: gtk::Entry,
    row: u32,
    column: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Cells,
    Rows,
    Columns,
    /// A column gets wider: which, and from what width at what place.
    Width(u32, f64, f64),
}

pub struct Sheets {
    me: OnceCell<Weak<Self>>,
    frame: Weak<Frame>,
    path: RefCell<PathBuf>,
    outer: gtk::Box,
    banner: adw::Banner,
    stage: gtk::Stack,
    name: gtk::Label,
    says: gtk::Entry,
    plane: Plane,
    over: gtk::Overlay,
    tabs: gtk::Box,
    tab_scroll: gtk::ScrolledWindow,
    sort: gtk::MenuButton,
    context: pango::Context,
    fonts: RefCell<Fonts>,
    table: RefCell<Option<Table>>,
    now: Cell<usize>,
    /// Rows and columns that stay in view. Kept here because drawing holds the sheet's lock, and asking for it
    /// twice waits for ever when the reader wants it in between.
    still: Cell<(u32, u32)>,
    zoom: Cell<f64>,
    rows: RefCell<Axis>,
    columns: RefCell<Axis>,
    /// Columns the user made wider or narrower.
    widths: RefCell<HashMap<(usize, u32), f64>>,
    /// The first row names the columns of a table kept as text.
    headed: Cell<bool>,
    /// The rows as they are sorted, below those that stay.
    order: RefCell<Option<(Arc<Vec<u32>>, u32, bool)>>,
    painted: RefCell<HashMap<(u32, u32), Rc<Painted>>>,
    texts: RefCell<HashMap<u32, Rc<Vec<String>>>>,
    drawn: RefCell<Option<Vec<(grid::Drawn, Page)>>>,
    gallery: RefCell<Option<Rc<Gallery>>>,
    /// Where the selection began, and its other corner. Rows as they are shown.
    anchor: Cell<(u32, u32)>,
    cursor: Cell<(u32, u32)>,
    drag: Cell<Drag>,
    pointer: Cell<(f64, f64)>,
    sums: RefCell<(String, Cancel)>,
    found: RefCell<Vec<(usize, u32, u32)>>,
    found_now: Cell<usize>,
    looking: RefCell<(String, Cancel)>,
    editing: RefCell<Option<Edit>>,
    undo: RefCell<Vec<Vec<(u32, u32, String, String)>>>,
    redo: RefCell<Vec<Vec<(u32, u32, String, String)>>>,
    stop: RefCell<Cancel>,
    places: RefCell<HashMap<usize, ((u32, u32), (f64, f64))>>,
    rest: Cell<bool>,
    /// Rows of a database that are on their way, or were seen last.
    wanted: RefCell<Vec<u32>>,
    fetching: Cell<bool>,
    /// What is drawn now is for the printer: black on white, from the first cell on.
    on_paper: Cell<bool>,
}

pub fn make(frame: &Rc<Frame>, _: &Arc<Entry>) -> Rc<dyn Reader> {
    Sheets::new(Rc::downgrade(frame), frame.path())
}

fn is_text(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| ["csv", "tsv", "tab"].iter().any(|k| e.eq_ignore_ascii_case(k)))
}

fn is_number(text: &str) -> bool {
    let text = text.trim().trim_end_matches('%');
    !text.is_empty() && text.len() < 40 && text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'-' | b'+' | b' ' | b'e' | b'E' | b'\'')) && text.bytes().any(|b| b.is_ascii_digit())
}

/// What a text is worth in sums: "1.234,5" and "1,234.5" both.
fn number_of(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Ok(n) = text.parse::<f64>() {
        return Some(n).filter(|n| n.is_finite());
    }
    if !is_number(text) || text.ends_with('%') {
        return None;
    }
    let bare: String = text.chars().filter(|c| *c != ' ' && *c != '\'').collect();
    let (dot, comma) = (bare.rfind('.'), bare.rfind(','));
    let plain = match (dot, comma) {
        (Some(d), Some(c)) if c > d => bare.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => bare.replace(',', ""),
        (None, Some(c)) if bare.matches(',').count() == 1 && bare.len() - c != 4 => bare.replace(',', "."),
        (None, Some(_)) => bare.replace(',', ""),
        _ => bare,
    };
    plain.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn say(n: f64) -> String {
    let rounded = if n.abs() < 1e12 { (n * 1e6).round() / 1e6 } else { n };
    write_number(rounded)
}

fn write_number(n: f64) -> String {
    static FORMATS: std::sync::OnceLock<[doc::number::Format; 2]> = std::sync::OnceLock::new();
    let formats = FORMATS.get_or_init(|| [doc::number::Format::new("#,##0"), doc::number::Format::new("#,##0.######")]);
    formats[usize::from(n.fract() != 0.0)].write(n, false).text
}

impl Sheets {
    pub fn new(frame: Weak<Frame>, path: PathBuf) -> Rc<Self> {
        let sheets = Self::empty(frame, path);
        sheets.load();
        sheets
    }

    /// Without cells yet.
    pub fn empty(frame: Weak<Frame>, path: PathBuf) -> Rc<Self> {
        let plane = Plane::new();
        plane.add_css_class("cells");
        plane.update_property(&[gtk::accessible::Property::Label(t!("Cells"))]);
        let scroll = gtk::ScrolledWindow::builder().child(&plane).build();
        let over = gtk::Overlay::builder().child(&scroll).vexpand(true).build();
        let name = gtk::Label::builder().width_chars(9).xalign(0.5).css_classes(["cell-name"]).build();
        let says = gtk::Entry::builder().hexpand(true).has_frame(false).editable(false).css_classes(["cell-says"]).build();
        says.update_property(&[gtk::accessible::Property::Label(t!("Contents of the cell"))]);
        let line = gtk::Box::builder().spacing(4).css_classes(["cell-line"]).build();
        line.append(&name);
        line.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        line.append(&says);
        let tabs = gtk::Box::builder().spacing(2).css_classes(["sheet-tabs"]).build();
        let tab_scroll = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&tabs).visible(false).build();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        line.set_visible(frame.upgrade().is_some());
        page.append(&line);
        page.append(&over);
        page.append(&tab_scroll);
        let stage = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vexpand(true).focusable(true).build();
        stage.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("empty"));
        stage.add_named(&gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).build(), Some("wait"));
        stage.add_named(&page, Some("cells"));
        let banner = adw::Banner::new("");
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.append(&banner);
        outer.append(&stage);
        let sort = gtk::MenuButton::builder().icon_name("view-sort-ascending-symbolic").tooltip_text(t!("Sort by the column of the selected cell")).css_classes(["flat"]).valign(gtk::Align::Center).build();
        sort.update_property(&[gtk::accessible::Property::Label(t!("Sort"))]);
        let context = context();
        let fonts = Fonts::new(&context.font_map().expect("made with one"));
        let sheets = Rc::new(Sheets {
            me: OnceCell::new(),
            frame,
            path: path.into(),
            outer,
            banner,
            stage,
            name,
            says,
            plane,
            over,
            tabs,
            tab_scroll,
            sort,
            context,
            fonts: fonts.into(),
            table: RefCell::default(),
            now: Cell::default(),
            still: Cell::default(),
            zoom: Cell::new(1.0),
            rows: RefCell::default(),
            columns: RefCell::default(),
            widths: RefCell::default(),
            headed: Cell::default(),
            order: RefCell::default(),
            painted: RefCell::default(),
            texts: RefCell::default(),
            drawn: RefCell::default(),
            gallery: RefCell::default(),
            anchor: Cell::default(),
            cursor: Cell::default(),
            drag: Cell::new(Drag::None),
            pointer: Cell::default(),
            sums: RefCell::default(),
            found: RefCell::default(),
            found_now: Cell::default(),
            looking: RefCell::default(),
            editing: RefCell::default(),
            undo: RefCell::default(),
            redo: RefCell::default(),
            stop: RefCell::default(),
            places: RefCell::default(),
            rest: Cell::default(),
            wanted: RefCell::default(),
            fetching: Cell::default(),
            on_paper: Cell::default(),
        });
        let _ = sheets.me.set(Rc::downgrade(&sheets));
        let scene: Weak<dyn Scene> = Rc::downgrade(&sheets) as _;
        sheets.plane.set_scene(scene);
        sheets.connect();
        sheets
    }

    fn me(&self) -> Weak<Self> {
        self.me.get().cloned().unwrap_or_default()
    }

    /// The next sheet, or the one before.
    pub fn turn(self: &Rc<Self>, by: i32) {
        let Some(Table::Grid(g)) = self.table.borrow().clone() else { return };
        let sheets = g.sheets();
        let mut i = self.now.get() as i64 + by as i64;
        while i >= 0 && sheets.get(i as usize).is_some_and(|s| s.hidden) {
            i += by as i64;
        }
        if (0..sheets.len() as i64).contains(&i) {
            self.show_sheet(i as usize);
        }
    }

    // ---- reading

    fn load(self: &Rc<Self>) {
        let path = self.path.borrow().clone();
        let stop = Cancel::default();
        self.stop.replace(stop.clone()).cancel();
        glib::timeout_add_local_once(Duration::from_millis(250), glib::clone!(#[weak(rename_to = s)] self, move || if s.table.borrow().is_none() {
            s.stage.set_visible_child_name("wait");
        }));
        if is_text(&path) {
            glib::spawn_future_local(glib::clone!(#[weak(rename_to = s)] self, async move {
                let read = gio::spawn_blocking(move || Separated::open(&path)).await.unwrap_or(Err(doc::Trouble::Damaged));
                match read {
                    Ok(t) => s.set_text(t),
                    Err(why) => s.fail(why),
                }
            }));
            return;
        }
        enum News {
            Ready(Arc<Grid>),
            Grown,
            Failed(doc::Trouble),
        }
        let (send, come) = async_channel::unbounded();
        let again = stop.clone();
        gio::spawn_blocking(move || {
            // Hundreds of batches a second would only keep the window busy.
            let told = Cell::new(Instant::now());
            let grown = || if told.get().elapsed() > Duration::from_millis(80) {
                told.set(Instant::now());
                _ = send.send_blocking(News::Grown);
            };
            let done = grid::read(&path, &stop, &Tell { ready: &|g| _ = send.send_blocking(News::Ready(g)), grown: &grown });
            _ = send.send_blocking(match done { Ok(()) => News::Grown, Err(why) => News::Failed(why) });
        });
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = s)] self, async move {
            while let Ok(news) = come.recv().await {
                if again.is_cancelled() {
                    return;
                }
                match news {
                    News::Ready(g) => s.set_grid(g),
                    News::Grown => s.grown(),
                    News::Failed(why) => s.fail(why),
                }
            }
        }));
    }

    /// Shows a table of a database, and more of it as it is read.
    pub fn show_rows(self: &Rc<Self>, rows: Arc<Rows>) {
        let stop = Cancel::default();
        self.stop.replace(stop.clone()).cancel();
        let (send, come) = async_channel::bounded(1);
        let (all, work) = (rows.clone(), stop.clone());
        gio::spawn_blocking(move || {
            all.look(&work, || _ = send.force_send(()));
            // The end must not be missed.
            _ = send.force_send(());
        });
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = s)] self, async move {
            let mut first = true;
            while come.recv().await.is_ok() {
                if stop.is_cancelled() {
                    return;
                }
                if first {
                    first = false;
                    // The first page tells how wide the columns have to be.
                    let all = rows.clone();
                    if gio::spawn_blocking(move || all.fetch(0)).await.is_err() || stop.is_cancelled() {
                        return;
                    }
                    s.table.replace(Some(Table::Far(rows.clone())));
                    s.widths.borrow_mut().clear();
                    s.columns.replace(Axis::default());
                    s.anchor.take();
                    s.cursor.take();
                    s.looking.take().1.cancel();
                    s.found.borrow_mut().clear();
                    s.sums.take().1.cancel();
                    s.arrive();
                    s.plane.go(0.0, 0.0);
                }
                if rows.done() {
                    // Numbers grow: the last page shows how wide they get.
                    let all = rows.clone();
                    let _ = gio::spawn_blocking(move || all.fetch(all.tall().saturating_sub(1))).await;
                    if stop.is_cancelled() {
                        return;
                    }
                    s.painted.borrow_mut().clear();
                    s.banner.set_title(rows.trouble().unwrap_or_default());
                    s.banner.set_revealed(rows.trouble().is_some());
                }
                s.measure_axes();
                s.told();
            }
        }));
    }

    /// A row of a database, if it is in memory. If not, it is drawn once it is.
    fn far(&self, rows: &Arc<Rows>, row: u32) -> Option<Vec<database::Cell>> {
        let ready = rows.ready(row);
        if ready.is_none() && row < rows.tall() {
            let mut wanted = self.wanted.borrow_mut();
            let page = row / database::PAGE * database::PAGE;
            if !wanted.contains(&page) {
                wanted.push(page);
            }
            if !self.fetching.replace(true) {
                let (me, rows) = (self.me(), rows.clone());
                glib::spawn_future_local(async move {
                    loop {
                        let Some(s) = me.upgrade() else { return };
                        // What was asked for last is what is seen now; the rest has scrolled by.
                        let next = {
                            let mut wanted = s.wanted.borrow_mut();
                            let from = wanted.len().saturating_sub(8);
                            wanted.drain(..from);
                            wanted.pop()
                        };
                        let Some(next) = next else { return s.fetching.set(false) };
                        drop(s);
                        let work = rows.clone();
                        let _ = gio::spawn_blocking(move || work.fetch(next)).await;
                        let Some(s) = me.upgrade() else { return };
                        s.texts.borrow_mut().clear();
                        s.plane.queue_draw();
                        if s.anchor.get().0 / database::PAGE * database::PAGE == next {
                            s.say_cell();
                        }
                    }
                });
            }
        }
        ready
    }

    fn fail(&self, why: doc::Trouble) {
        if self.table.borrow().is_none() {
            super::fail(self.frame.upgrade(), &self.stage, t!("This table can’t be shown"), why);
        }
    }

    fn set_text(self: &Rc<Self>, t: Separated) {
        let first = t.row(0);
        // Words over numbers, or at least nothing but different words.
        self.headed.set(t.tall() > 1 && first.len() > 1 && first.iter().all(|c| !c.trim().is_empty() && !is_number(c)));
        self.says.set_editable(t.whole && t.writable);
        self.banner.set_title(if t.whole { "" } else { t!("Only the beginning of this file is shown, or it holds signs that are no text. It can’t be changed here.") });
        self.banner.set_revealed(!t.whole);
        self.undo.borrow_mut().clear();
        self.redo.borrow_mut().clear();
        self.table.replace(Some(Table::Text(Arc::new(RwLock::new(t)))));
        self.arrive();
        if let Some(frame) = self.frame.upgrade() {
            frame.make_menu();
        }
    }

    fn set_grid(self: &Rc<Self>, g: Arc<Grid>) {
        let sheets = g.sheets();
        let first = if sheets.get(g.first).is_some_and(|s| !s.hidden) { g.first } else { sheets.iter().position(|s| !s.hidden).unwrap_or(0) };
        self.now.set(if self.table.borrow().is_some() { self.now.get().min(sheets.len().saturating_sub(1)) } else { first });
        self.table.replace(Some(Table::Grid(g)));
        self.fill_tabs();
        self.arrive();
    }

    fn arrive(self: &Rc<Self>) {
        self.reset();
        self.stage.set_visible_child_name("cells");
        self.measure_axes();
        self.select(self.cursor.get(), false);
        self.told();
        if let Some(frame) = self.frame.upgrade()
            && !gtk::prelude::GtkWindowExt::focus(&frame.window).is_some_and(|w| w.is::<gtk::Text>() && !w.is_ancestor(&self.says))
        {
            self.plane.grab_focus();
        }
    }

    /// Forgets what was prepared for drawing.
    fn reset(&self) {
        self.painted.borrow_mut().clear();
        self.texts.borrow_mut().clear();
        self.drawn.take();
        self.gallery.take();
        self.order.take();
        self.rows.replace(Axis::default());
    }

    fn grown(self: &Rc<Self>) {
        let Some(Table::Grid(g)) = self.table.borrow().clone() else { return };
        if let Some(why) = g.trouble() {
            self.banner.set_title(why);
            self.banner.set_revealed(true);
        }
        if g.sheets().len() != self.tab_count() {
            self.fill_tabs();
        }
        if self.sheet().is_some_and(|s| s.body().done) {
            // Tables and merged cells are told at the end.
            self.painted.borrow_mut().clear();
        }
        self.measure_axes();
        self.plane.queue_draw();
        self.told();
        if !self.rest.replace(true) {
            let me = self.me();
            glib::timeout_add_local_once(Duration::from_millis(200), move || if let Some(s) = me.upgrade() {
                s.rest.set(false);
                s.sum_up();
                s.say_cell();
            });
        }
    }

    fn sheet(&self) -> Option<Arc<grid::Sheet>> {
        match &*self.table.borrow() {
            Some(Table::Grid(g)) => g.sheets().get(self.now.get()).cloned(),
            _ => None,
        }
    }

    // ---- places

    fn tab_count(&self) -> usize {
        std::iter::successors(self.tabs.first_child(), |w| w.next_sibling()).count()
    }

    fn fill_tabs(self: &Rc<Self>) {
        while let Some(old) = self.tabs.first_child() {
            self.tabs.remove(&old);
        }
        let Some(Table::Grid(g)) = self.table.borrow().clone() else { return };
        let sheets = g.sheets();
        let mut group: Option<gtk::ToggleButton> = None;
        for (i, sheet) in sheets.iter().enumerate() {
            let tab = gtk::ToggleButton::builder().label(&sheet.name).css_classes(["flat", "sheet-tab"]).visible(!sheet.hidden).active(i == self.now.get()).build();
            tab.set_group(group.as_ref());
            group.get_or_insert_with(|| tab.clone());
            tab.connect_toggled(glib::clone!(#[weak(rename_to = s)] self, move |t| if t.is_active() { s.show_sheet(i) }));
            self.tabs.append(&tab);
        }
        self.tab_scroll.set_visible(sheets.iter().filter(|s| !s.hidden).count() > 1);
    }

    fn show_sheet(self: &Rc<Self>, i: usize) {
        if self.now.get() == i {
            return;
        }
        self.places.borrow_mut().insert(self.now.get(), (self.cursor.get(), self.plane.at()));
        self.now.set(i);
        self.reset();
        let (cursor, at) = self.places.borrow().get(&i).copied().unwrap_or_default();
        self.anchor.set(cursor);
        self.cursor.set(cursor);
        self.measure_axes();
        self.plane.go(at.0, at.1);
        self.select(cursor, false);
        if let Some(tab) = std::iter::successors(self.tabs.first_child(), |w| w.next_sibling()).nth(i).and_downcast::<gtk::ToggleButton>() {
            tab.set_active(true);
        }
        self.told();
    }

    /// Rows and columns that stay in place.
    fn frozen(&self) -> (u32, u32) {
        self.still.get()
    }

    /// The row of the file that is shown at a place.
    fn real(&self, row: u32) -> u32 {
        let order = self.order.borrow();
        let Some((order, ..)) = &*order else { return row };
        let head = self.head_rows();
        row.checked_sub(head).and_then(|i| order.get(i as usize)).copied().unwrap_or(row)
    }

    /// Rows that sorting leaves at the top.
    fn head_rows(&self) -> u32 {
        self.frozen().0
    }

    fn measure_axes(&self) {
        let now = self.now.get();
        self.still.set(self.sheet().map_or((u32::from(self.headed.get()), 0), |s| s.body().frozen));
        let widths = self.widths.borrow();
        match &*self.table.borrow() {
            Some(Table::Grid(g)) => {
                let Some(sheet) = g.sheets().get(now).cloned() else { return };
                let body = sheet.body();
                let sorted = self.order.borrow().is_some();
                let mut rows = self.rows.borrow_mut();
                rows.usual = body.height as f64 * PIXEL;
                let mut end = rows.ends.last().copied().unwrap_or(0.0);
                let tall = body.tall();
                let mut push = |rows: &mut Axis, row: Option<&grid::Row>| {
                    end += match row { Some(r) if r.hidden => 0.0, Some(r) if r.height > 0.0 => r.height as f64 * PIXEL, _ => body.height as f64 * PIXEL };
                    rows.ends.push(end);
                };
                if sorted {
                    for i in rows.ends.len() as u32..tall {
                        let real = self.real(i);
                        push(&mut rows, body.find_row(real).map(|r| &body.rows[r]));
                    }
                } else {
                    // Rows only ever come at the end, so what is measured stays.
                    let mut next = body.rows.partition_point(|r| (r.number as usize) < rows.ends.len());
                    for i in rows.ends.len() as u32..tall {
                        let row = body.rows.get(next).filter(|r| r.number == i);
                        next += usize::from(row.is_some());
                        push(&mut rows, row);
                    }
                }
                rows.count = (tall + SPARE_ROWS).min(grid::MOST_ROWS);
                let mut columns = self.columns.borrow_mut();
                columns.usual = body.width as f64 * PIXEL;
                columns.count = (body.wide.max(body.columns.iter().filter(|c| c.last < 200).map(|c| c.last + 1).max().unwrap_or(0)) + SPARE_COLUMNS).min(grid::MOST_COLUMNS);
                columns.ends.clear();
                let mut end = 0.0;
                for i in 0..columns.count {
                    let own = body.column(i);
                    let wide = if own.is_some_and(|c| c.hidden) { 0.0 } else { own.and_then(|c| c.width).unwrap_or(body.width) as f64 * PIXEL };
                    end += widths.get(&(now, i)).copied().unwrap_or(wide).round();
                    columns.ends.push(end);
                }
            }
            Some(Table::Far(all)) => {
                self.rows.replace(Axis { ends: vec![], usual: 26.0, count: all.tall() });
                let mut columns = self.columns.borrow_mut();
                let first: Vec<_> = (0..all.tall().min(database::PAGE)).chain(all.tall().saturating_sub(40)..all.tall()).filter_map(|r| all.ready(r)).collect();
                let mut end = 0.0;
                let ends = all.columns.iter().enumerate().map(|(i, name)| {
                    let most = first.iter().filter_map(|r| r.get(i)).map(|c| match c { database::Cell::Text(t) => t.lines().next().map_or(0, |l| l.chars().take(60).count()), database::Cell::Data(_) => 9, c => c.text().len().max(4) }).max().unwrap_or(0);
                    let wide = (most.max(name.chars().count() + 1) as f64 * 7.4 + 22.0).clamp(56.0, 340.0);
                    end += widths.get(&(now, i as u32)).copied().unwrap_or(wide).round();
                    end
                }).collect();
                *columns = Axis { ends, usual: 80.0, count: all.columns.len() as u32 };
            }
            Some(Table::Text(t)) => {
                let t = t.read().unwrap_or_else(|e| e.into_inner());
                self.rows.replace(Axis { ends: vec![], usual: 26.0, count: t.tall() as u32 + if t.whole && t.writable { SPARE_ROWS } else { 0 } });
                let count = t.wide as u32 + if t.whole && t.writable { SPARE_COLUMNS } else { 0 };
                let mut columns = self.columns.borrow_mut();
                let known = columns.ends.len() == count as usize;
                if !known || columns.usual == 0.0 {
                    // As wide as the first rows need it.
                    let mut most = vec![4usize; count as usize];
                    for row in (0..t.tall().min(200)).chain((200..t.tall()).step_by((t.tall() / 200).max(1))) {
                        for (slot, cell) in most.iter_mut().zip(t.row(row)) {
                            *slot = (*slot).max(cell.lines().map(|l| l.chars().count()).max().unwrap_or(0));
                        }
                    }
                    *columns = Axis { ends: most.iter().map(|n| (*n as f64 * 7.4 + 22.0).clamp(56.0, 340.0)).collect(), usual: 80.0, count };
                } else {
                    let mut last = 0.0;
                    for end in &mut columns.ends {
                        let end_was = *end;
                        *end -= last;
                        last = end_was;
                    }
                }
                let mut end = 0.0;
                for (i, slot) in columns.ends.iter_mut().enumerate() {
                    end += widths.get(&(now, i as u32)).copied().unwrap_or(*slot).round();
                    *slot = end;
                }
            }
            None => {}
        }
        drop(widths);
        self.plane.queue_allocate();
    }

    /// The width of the numbers beside the rows.
    fn side(&self) -> f64 {
        let digits = self.rows.borrow().count.max(100).to_string().len();
        ((digits as f64 * 7.6 + 18.0) * self.zoom.get().max(0.8)).round()
    }

    fn head(&self) -> f64 {
        (HEAD * self.zoom.get().max(0.8)).round()
    }

    /// Left, top, width and height of some cells on the screen.
    fn area(&self, r: Range) -> (f64, f64, f64, f64) {
        let (rows, columns) = (self.rows.borrow(), self.columns.borrow());
        let at = if self.on_paper.get() { (0.0, 0.0) } else { self.plane.at() };
        let (zoom, (sx, sy), (fr, fc)) = (self.zoom.get(), at, self.frozen());
        let place = |axis: &Axis, i: u32, frozen: u32, scroll: f64, head: f64| head + (axis.start(i) * zoom).round() - if i >= frozen { scroll } else { 0.0 };
        let (x, y) = (place(&columns, r.left, fc, sx, self.side()), place(&rows, r.top, fr, sy, self.head()));
        let (w, h) = ((columns.start(r.right + 1) * zoom).round() - (columns.start(r.left) * zoom).round(), (rows.start(r.bottom + 1) * zoom).round() - (rows.start(r.top) * zoom).round());
        (x, y, w, h)
    }

    /// The cell at a point; outside of the cells the nearest one.
    fn cell_at(&self, x: f64, y: f64) -> (u32, u32) {
        let (rows, columns) = (self.rows.borrow(), self.columns.borrow());
        let (zoom, (sx, sy), (fr, fc)) = (self.zoom.get(), self.plane.at(), self.frozen());
        let find = |axis: &Axis, v: f64, frozen: u32, scroll: f64| {
            let v = v.max(0.0);
            axis.at(if v < axis.start(frozen) * zoom { v / zoom } else { (v + scroll) / zoom })
        };
        (find(&rows, y - self.head(), fr, sy), find(&columns, x - self.side(), fc, sx))
    }

    /// The column whose right edge is under a point of the heads.
    fn edge_at(&self, x: f64, y: f64) -> Option<u32> {
        if y > self.head() || x < self.side() {
            return None;
        }
        let c = self.cell_at(x, y).1;
        let (left, _, w, _) = self.area(Range { top: 0, left: c, bottom: 0, right: c });
        if (x - left - w).abs() < 5.0 { Some(c) } else if (x - left).abs() < 5.0 { c.checked_sub(1) } else { None }
    }

    // ---- cells

    fn row_texts(&self, row: u32) -> Rc<Vec<String>> {
        if let Some(known) = self.texts.borrow().get(&row) {
            return known.clone();
        }
        let made = match &*self.table.borrow() {
            Some(Table::Far(rows)) => match self.far(rows, row) {
                Some(cells) => Rc::new(cells.iter().map(database::Cell::text).collect()),
                None => return Rc::default(),
            },
            Some(Table::Text(t)) => {
                let t = t.read().unwrap_or_else(|e| e.into_inner());
                Rc::new(if (row as usize) < t.tall() { t.row(row as usize) } else { vec![] })
            }
            _ => Rc::default(),
        };
        let mut texts = self.texts.borrow_mut();
        if texts.len() > 4000 {
            texts.clear();
        }
        texts.insert(row, made.clone());
        made
    }

    /// What a cell says, all of it: a formula, or a text or number with all its digits.
    fn contents(&self, row: u32, column: u32) -> String {
        match &*self.table.borrow() {
            Some(Table::Text(_) | Table::Far(_)) => self.row_texts(row).get(column as usize).cloned().unwrap_or_default(),
            Some(Table::Grid(g)) => {
                let Some(sheet) = g.sheets().get(self.now.get()).cloned() else { return String::new() };
                let body = sheet.body();
                match body.formula_at(row, column) {
                    Some(f) => format!("={}", g.text(f).trim_start_matches('=')),
                    None => body.get(row, column).map(|c| g.plain(&c)).unwrap_or_default(),
                }
            }
            None => String::new(),
        }
    }

    /// What stands in place of a cell of a database that holds nothing, or data that is no text.
    fn absent(&self, row: u32, column: u32) -> Option<String> {
        let Some(Table::Far(rows)) = &*self.table.borrow() else { return None };
        match rows.ready(row)?.get(column as usize)? {
            database::Cell::Null => Some("NULL".into()),
            database::Cell::Data(n) => Some(t!("Data, {size}", size = format::size(*n))),
            _ => None,
        }
    }

    /// What a column is called: by its name in a database, by letters elsewhere.
    fn title(&self, column: u32) -> String {
        match &*self.table.borrow() {
            Some(Table::Far(rows)) => rows.columns.get(column as usize).map(|c| c.replace(['\n', '\r'], " ")).unwrap_or_default(),
            _ => letters(column),
        }
    }

    fn tone(&self) -> Tone {
        if adw::StyleManager::default().is_dark() && !self.on_paper.get() { Tone::Dark } else { Tone::Paper }
    }

    fn layout(&self, text: &str, font: &str, size: f32, bold: bool, italic: bool) -> pango::Layout {
        let (family, k) = self.fonts.borrow_mut().find(font);
        let mut face = pango::FontDescription::new();
        face.set_family(&family);
        face.set_absolute_size((size * k * pango::SCALE as f32) as f64 * PIXEL * self.zoom.get());
        if bold {
            face.set_weight(pango::Weight::Bold);
        }
        if italic {
            face.set_style(pango::Style::Italic);
        }
        let layout = pango::Layout::new(&self.context);
        layout.set_font_description(Some(&face));
        // Nobody reads a novel in a cell.
        layout.set_text(&text[..(0..=text.len().min(8000)).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0)]);
        layout
    }

    /// Row as in the file. `body` is the sheet's, held while a frame is drawn.
    fn paint(&self, grid: Option<(&Grid, &Body)>, row: u32, column: u32) -> Rc<Painted> {
        if let Some(known) = self.painted.borrow().get(&(row, column)) {
            return known.clone();
        }
        let tone = self.tone();
        let size_of = |l: &pango::Layout| (l.size().0 as f64 / pango::SCALE as f64, l.size().1 as f64 / pango::SCALE as f64);
        let zoom = self.zoom.get();
        let mut out = Painted { layout: None, ink: tone.ink(), fill: None, borders: [None; 4], across: Across::Left, stand: Stand::Middle, size: (0.0, 0.0), turn: 0.0, indent: 0.0, flows: false, number: false, wrap: false };
        if let Some((g, body)) = grid {
            let cell = body.get(row, column);
            let style = g.style(cell.map_or_else(|| body.column(column).map_or(0, |c| c.style), |c| c.style));
            let dressed = body.dressed.iter().find(|d| d.range.has(row, column));
            let mut head = false;
            if let Some(d) = dressed {
                head = row == d.range.top && d.head.is_some() && style.fill.is_none();
                let banded = row > d.range.top && (row - d.range.top) % 2 == 1;
                out.fill = if head { d.head } else { d.band.filter(|_| banded) }.map(|c| rgba(tone.of(c), 1.0));
            }
            out.fill = style.fill.map(|c| rgba(tone.of(c), 1.0)).or(out.fill);
            out.borders = style.borders;
            out.stand = style.stand;
            out.across = style.across;
            out.indent = style.indent as f64 * 9.0 * zoom;
            if let Some(cell) = cell.filter(|c| c.value() != Value::Empty) {
                let mut said = g.write(&cell);
                let look = &style.look;
                let wide = self.columns.borrow().size(column) * zoom;
                out.number = matches!(cell.value(), Value::Number(_));
                out.wrap = style.wrap || said.text.contains('\n') && !out.number;
                if style.turn == 255 {
                    said.text = said.text.chars().flat_map(|c| [c, '\n']).collect();
                }
                let layout = self.layout(&said.text, &look.font, look.size * if look.rise == Rise::None { 1.0 } else { 0.7 }, look.bold || head, look.italic);
                // The usual format gives up digits before it gives up.
                if out.number && style.format.is_general() && size_of(&layout).0 > wide - 6.0 && let Value::Number(n) = cell.value() {
                    for digits in (0..10).rev() {
                        let short = format!("{n:.digits$}");
                        if short.trim_start_matches('-').split('.').next().is_some_and(|w| w.len() > 11) {
                            break;
                        }
                        layout.set_text(&short);
                        if size_of(&layout).0 <= wide - 6.0 {
                            break;
                        }
                    }
                }
                let attributes = pango::AttrList::new();
                if look.under != Under::None {
                    attributes.insert(pango::AttrInt::new_underline(if look.under == Under::Double { pango::Underline::Double } else { pango::Underline::Single }));
                }
                if look.strike {
                    attributes.insert(pango::AttrInt::new_strikethrough(true));
                }
                layout.set_attributes(Some(&attributes));
                out.turn = if style.turn == 255 { 0.0 } else { -style.turn as f64 };
                if out.wrap && out.turn == 0.0 {
                    let merged = body.merged.iter().find(|m| (m.top, m.left) == (row, column)).map(|m| (m.left..=m.right).map(|c| self.columns.borrow().size(c)).sum::<f64>() * zoom);
                    layout.set_width(((merged.unwrap_or(wide) - 6.0).max(4.0) * pango::SCALE as f64) as i32);
                    layout.set_wrap(pango::WrapMode::WordChar);
                }
                out.size = size_of(&layout);
                // Most files name black as the colour of any cell; the head of a table goes over that.
                let own = look.colour.filter(|c| !(head && *c == [0; 3]));
                out.ink = said.colour.or(own).map(|c| rgba(tone.of(c), 1.0)).unwrap_or(if head { gdk::RGBA::WHITE } else { tone.ink() });
                if out.across == Across::General {
                    out.across = match cell.value() { Value::Number(_) => Across::Right, Value::Truth(_) | Value::Wrong(_) => Across::Centre, _ => Across::Left };
                }
                out.flows = !out.number && !out.wrap && out.turn == 0.0;
                layout.set_alignment(match out.across { Across::Centre | Across::CentreOver => pango::Alignment::Center, Across::Right => pango::Alignment::Right, _ => pango::Alignment::Left });
                layout.set_justify(out.across == Across::Justify);
                out.layout = Some(layout);
            }
        } else if let Some(text) = self.absent(row, column) {
            let layout = self.layout(&text, "sans-serif", 9.0, false, true);
            out.size = size_of(&layout);
            out.ink = tone.ink().with_alpha(0.45);
            out.indent = 4.0;
            out.layout = Some(layout);
        } else if let Some(text) = self.row_texts(row).get(column as usize).filter(|t| !t.is_empty()) {
            let head = self.headed.get() && row == 0;
            let one = text.replace("\r\n", "\u{23ce}").replace(['\n', '\r'], "\u{23ce}");
            let layout = self.layout(&one, "sans-serif", 10.0, head, false);
            layout.set_single_paragraph_mode(true);
            let wide = self.columns.borrow().size(column) * zoom - 14.0;
            out.size = size_of(&layout);
            if out.size.0 > wide {
                layout.set_width((wide.max(4.0) * pango::SCALE as f64) as i32);
                layout.set_ellipsize(pango::EllipsizeMode::End);
                out.size = size_of(&layout);
            }
            // A database says itself what is a number.
            let far = match &*self.table.borrow() { Some(Table::Far(rows)) => Some(rows.ready(row).and_then(|r| r.get(column as usize)?.number()).is_some()), _ => None };
            if far.unwrap_or_else(|| is_number(text)) {
                out.across = Across::Right;
            }
            out.indent = 4.0;
            out.layout = Some(layout);
        }
        let mut painted = self.painted.borrow_mut();
        if painted.len() > 12_000 {
            painted.clear();
        }
        let out = Rc::new(out);
        // A row that was not read yet is only empty for now.
        let come = !matches!(&*self.table.borrow(), Some(Table::Far(rows)) if rows.ready(row).is_none());
        if come && grid.is_none_or(|(_, b)| b.done || row < b.tall()) {
            painted.insert((row, column), out.clone());
        }
        out
    }

    /// Draws the cells of one of the up to four parts that frozen rows and columns make.
    #[allow(clippy::too_many_arguments)]
    fn part(&self, canvas: &Canvas, grid: Option<(&Grid, &Body)>, rows: (u32, u32), columns: (u32, u32), clip: &Area, faint: &gdk::RGBA, ground: &gdk::RGBA, lines: bool) {
        if clip.w <= 0.0 || clip.h <= 0.0 || rows.0 > rows.1 || columns.0 > columns.1 {
            return;
        }
        canvas.clip(clip);
        canvas.colour(clip, ground);
        let seen = Range { top: rows.0, left: columns.0, bottom: rows.1, right: columns.1 };
        let sorted = self.order.borrow().is_some();
        let merged: Vec<Range> = grid.filter(|_| !sorted).map(|(_, b)| b.merged.iter().filter(|m| m.top <= seen.bottom && m.bottom >= seen.top && m.left <= seen.right && m.right >= seen.left).copied().collect()).unwrap_or_default();
        let ys: Vec<(u32, f64, f64)> = (rows.0..=rows.1).map(|r| (r, self.area(Range { top: r, bottom: r, left: 0, right: 0 }))).map(|(r, a)| (r, a.1, a.3)).filter(|r| r.2 > 0.0).collect();
        let xs: Vec<(u32, f64, f64)> = (columns.0..=columns.1).map(|c| (c, self.area(Range { top: 0, bottom: 0, left: c, right: c }))).map(|(c, a)| (c, a.0, a.2)).filter(|c| c.2 > 0.0).collect();
        // Grounds first, then the lines, then what is written, then borders: nothing cuts off its neighbour.
        for (r, y, h) in &ys {
            let real = self.real(*r);
            for (c, x, w) in &xs {
                if let Some(fill) = &self.paint(grid, real, *c).fill {
                    canvas.colour(&Area::new(*x as f32, *y as f32, *w as f32, *h as f32), fill);
                }
            }
        }
        if lines {
            for (_, y, h) in &ys {
                canvas.colour(&Area::new(clip.x, (y + h - 1.0) as f32, clip.w, 1.0), faint);
            }
            for (_, x, w) in &xs {
                canvas.colour(&Area::new((x + w - 1.0) as f32, clip.y, 1.0, clip.h), faint);
            }
            // Excel shows no lines where a cell has a colour.
            for (r, y, h) in &ys {
                for (c, x, w) in &xs {
                    if let Some(fill) = &self.paint(grid, self.real(*r), *c).fill {
                        canvas.colour(&Area::new((*x - 1.0) as f32, (*y - 1.0) as f32, (*w + 1.0) as f32, (*h + 1.0) as f32), fill);
                    }
                }
            }
        }
        for m in &merged {
            let (x, y, w, h) = self.area(*m);
            let cell = self.paint(grid, m.top, m.left);
            canvas.colour(&Area::new(x as f32, y as f32, w as f32 - 1.0, h as f32 - 1.0), cell.fill.as_ref().unwrap_or(ground));
            self.write(canvas, &cell, x, y, w, h, 0.0, 0.0);
        }
        for (r, y, h) in &ys {
            let real = self.real(*r);
            let hidden = |c: u32| merged.iter().any(|m| m.has(*r, c));
            // Words that began left of what is seen may reach into it.
            let before = (columns.0.saturating_sub(20)..columns.0).rev().find(|c| self.paint(grid, real, *c).layout.is_some()).filter(|c| self.paint(grid, real, *c).flows && grid.is_some());
            let far: Vec<(u32, f64, f64)> = before.map(|c| (c, self.area(Range { top: *r, bottom: *r, left: c, right: c }))).map(|(c, a)| (c, a.0, a.2)).into_iter().collect();
            for (c, x, w) in far.iter().chain(&xs) {
                let cell = self.paint(grid, real, *c);
                if cell.layout.is_none() || hidden(*c) {
                    continue;
                }
                let (mut left, mut right) = (0.0, 0.0);
                if cell.flows && grid.is_some() {
                    let over = cell.size.0 + 6.0 + cell.indent - w;
                    let free = |c: u32| self.paint(grid, real, c).layout.is_none() && !hidden(c);
                    let sides = match cell.across { Across::Right => (over, 0.0), Across::Centre | Across::CentreOver => (over / 2.0, over / 2.0), _ => (0.0, over) };
                    let mut n = *c;
                    while left < sides.0 && n > 0 && free(n - 1) {
                        n -= 1;
                        left += (self.columns.borrow().size(n) * self.zoom.get()).round();
                    }
                    let mut n = *c + 1;
                    while (right < sides.1 || cell.across == Across::CentreOver) && n < self.columns.borrow().count && free(n) && (cell.across != Across::CentreOver || self.paint(grid, real, n).across == Across::CentreOver) {
                        right += (self.columns.borrow().size(n) * self.zoom.get()).round();
                        n += 1;
                    }
                    if lines && over > 0.0 && cell.fill.is_none() {
                        let (a, b) = (x - left.min(sides.0), x + w + right.min(sides.1));
                        canvas.colour(&Area::new(a as f32, *y as f32, (b - a - 1.0) as f32, *h as f32 - 1.0), ground);
                    }
                }
                self.write(canvas, &cell, *x, *y, *w, *h, left, right);
            }
        }
        if grid.is_some() {
            let tone = self.tone();
            for (r, y, h) in &ys {
                let real = self.real(*r);
                for (c, x, w) in &xs {
                    let cell = self.paint(grid, real, *c);
                    if cell.borders.iter().all(Option::is_none) {
                        continue;
                    }
                    let inside = merged.iter().find(|m| m.has(*r, *c));
                    let (x0, y0, x1, y1) = ((x - 0.5) as f32, (y - 0.5) as f32, (x + w - 0.5) as f32, (y + h - 0.5) as f32);
                    let sides = [((x0, y0), (x1, y0)), ((x1, y0), (x1, y1)), ((x0, y1), (x1, y1)), ((x0, y0), (x0, y1))];
                    let shown = |i: usize| inside.is_none_or(|m| match i { 0 => *r == m.top, 1 => *c == m.right, 2 => *r == m.bottom, _ => *c == m.left });
                    for (i, (a, b)) in sides.into_iter().enumerate().filter(|(i, _)| shown(*i)) {
                        if let Some(b1) = &cell.borders[i] {
                            let line = Border { width: ((b1.width as f64 * PIXEL * self.zoom.get()).round().max(1.0)) as f32, ..*b1 };
                            canvas.edge(a, b, &line, &b1.colour.map_or(tone.ink(), |c| rgba(tone.of(c), 1.0)));
                        }
                    }
                }
            }
        }
        // Matches of the search.
        let now = self.found_now.get();
        let found = self.found.borrow();
        if !found.is_empty() {
            let me = self.now.get();
            let from = found.partition_point(|f| f.0 < me);
            for (i, (_, r, c)) in found.iter().enumerate().skip(from).take_while(|(_, f)| f.0 == me) {
                if !sorted && (*r < rows.0 || *r > rows.1) || *c < columns.0 || *c > columns.1 {
                    continue;
                }
                let shown = if sorted { ys.iter().find(|y| self.real(y.0) == *r).map(|y| y.0) } else { Some(*r) };
                let Some(row) = shown else { continue };
                let (x, y, w, h) = self.area(Range { top: row, bottom: row, left: *c, right: *c });
                canvas.colour(&Area::new(x as f32, y as f32, w as f32 - 1.0, h as f32 - 1.0), &if i == now { gdk::RGBA::new(1.0, 0.58, 0.1, 0.5) } else { gdk::RGBA::new(1.0, 0.82, 0.2, 0.32) });
            }
        }
        canvas.unclip();
    }

    /// Writes a cell; `left` and `right` are how far it may go over its neighbours.
    #[allow(clippy::too_many_arguments)]
    fn write(&self, canvas: &Canvas, cell: &Painted, x: f64, y: f64, w: f64, h: f64, left: f64, right: f64) {
        let Some(layout) = &cell.layout else { return };
        let (tw, th) = cell.size;
        if cell.turn != 0.0 {
            let clip = Area::new(x as f32, y as f32, w as f32, h as f32);
            canvas.clip(&clip);
            let (s, c) = cell.turn.to_radians().sin_cos();
            let (bw, bh) = (tw * c.abs() + th * s.abs(), tw * s.abs() + th * c.abs());
            let cx = match cell.across { Across::Centre => x + w / 2.0, Across::Right => x + w - 3.0 - bw / 2.0, _ => x + 3.0 + bw / 2.0 };
            let cy = match cell.stand { Stand::Top => y + 2.0 + bh / 2.0, Stand::Middle => y + h / 2.0, Stand::Bottom => y + h - 2.0 - bh / 2.0 };
            canvas.save();
            canvas.shift(cx as f32, cy as f32);
            canvas.turn(cell.turn as f32);
            canvas.text((-tw / 2.0) as f32, (-th / 2.0) as f32, layout, &cell.ink);
            canvas.restore();
            canvas.unclip();
            return;
        }
        if cell.number && tw > w - 2.0 {
            // Half a number is a wrong number.
            let marks = self.layout(&"#".repeat(((w - 6.0) / (8.0 * self.zoom.get())).max(1.0) as usize), "Arial", 11.0, false, false);
            return canvas.text((x + 3.0) as f32, (y + (h - marks.size().1 as f64 / pango::SCALE as f64) / 2.0) as f32, &marks, &cell.ink);
        }
        let pad = 3.0 + cell.indent;
        let tx = match cell.across {
            _ if cell.wrap => x + 3.0,
            Across::Right => x + w - pad - 1.0 - tw,
            Across::Centre => x + (w - tw) / 2.0,
            Across::CentreOver => x + (w + right - tw) / 2.0,
            _ => x + pad,
        };
        let ty = match cell.stand { Stand::Top => y + 1.0, Stand::Middle => y + (h - th) / 2.0, Stand::Bottom => y + h - th - 1.0 };
        // Tall text in a low row starts at its top.
        let ty = if th > h && cell.wrap { y + 1.0 } else { ty };
        let fits = tx >= x - left && tx + tw <= x + w + right && ty >= y - 2.0 && ty + th <= y + h + 2.0;
        if !fits {
            canvas.clip(&Area::new((x - left) as f32, y as f32, (w + left + right - 1.0) as f32, h as f32 - 1.0));
        }
        canvas.text(tx as f32, ty as f32, layout, &cell.ink);
        if !fits {
            canvas.unclip();
        }
    }

    /// Letters over the columns, numbers beside the rows.
    #[allow(clippy::too_many_arguments)]
    fn heads(&self, canvas: &Canvas, view: (f64, f64), rows: &[(u32, u32)], columns: &[(u32, u32)], split: (f64, f64), faint: &gdk::RGBA) {
        let (side, head) = (self.side(), self.head());
        let ink = self.named("view_fg_color");
        let accent = self.accent();
        let picked = self.range();
        let ground = self.ground_of_heads();
        canvas.colour(&Area::new(0.0, 0.0, view.0 as f32, head as f32), &ground);
        canvas.colour(&Area::new(0.0, 0.0, side as f32, view.1 as f32), &ground);
        let name = |text: &str, x: f64, y: f64, w: f64, h: f64, on: bool| {
            let layout = self.layout(text, "sans-serif", 9.0, on, false);
            let (tw, th) = (layout.size().0 as f64 / pango::SCALE as f64, layout.size().1 as f64 / pango::SCALE as f64);
            canvas.text((x + (w - tw) / 2.0) as f32, (y + (h - th) / 2.0) as f32, &layout, &ink.with_alpha(if on { 1.0 } else { 0.62 }));
        };
        let sorted = self.order.borrow().as_ref().map(|o| (o.1, o.2));
        for (i, (from, to)) in columns.iter().enumerate() {
            let from_x = if i == 0 { side } else { split.0 };
            canvas.clip(&Area::new(from_x as f32, 0.0, (view.0 - from_x) as f32, head as f32));
            for c in *from..=*to {
                let (x, _, w, _) = self.area(Range { top: 0, bottom: 0, left: c, right: c });
                if w <= 0.0 {
                    continue;
                }
                let on = c >= picked.left && c <= picked.right;
                if on {
                    canvas.colour(&Area::new(x as f32, 0.0, w as f32, head as f32), &accent.with_alpha(0.20));
                }
                let text = match sorted { Some((s, up)) if s == c => format!("{} {}", self.title(c), if up { "\u{2191}" } else { "\u{2193}" }), _ => self.title(c) };
                name(&text, x, 0.0, w, head, on);
                canvas.colour(&Area::new((x + w - 1.0) as f32, 0.0, 1.0, head as f32), faint);
            }
            canvas.unclip();
        }
        for (i, (from, to)) in rows.iter().enumerate() {
            let from_y = if i == 0 { head } else { split.1 };
            canvas.clip(&Area::new(0.0, from_y as f32, side as f32, (view.1 - from_y) as f32));
            for r in *from..=*to {
                let (_, y, _, h) = self.area(Range { top: r, bottom: r, left: 0, right: 0 });
                if h <= 0.0 {
                    continue;
                }
                let on = r >= picked.top && r <= picked.bottom;
                if on {
                    canvas.colour(&Area::new(0.0, y as f32, side as f32, h as f32), &accent.with_alpha(0.20));
                }
                if h > 9.0 {
                    name(&(self.real(r) + 1).to_string(), 0.0, y, side, h, on);
                }
                canvas.colour(&Area::new(0.0, (y + h - 1.0) as f32, side as f32, 1.0), faint);
            }
            canvas.unclip();
        }
        canvas.colour(&Area::new(0.0, 0.0, side as f32, head as f32), &ground);
        canvas.colour(&Area::new(0.0, (head - 1.0) as f32, view.0 as f32, 1.0), faint);
        canvas.colour(&Area::new((side - 1.0) as f32, 0.0, 1.0, view.1 as f32), faint);
    }

    fn named(&self, name: &str) -> gdk::RGBA {
        named(&self.plane, name)
    }

    fn accent(&self) -> gdk::RGBA {
        self.named("accent_bg_color")
    }

    fn ground_of_heads(&self) -> gdk::RGBA {
        self.named("cell_heads")
    }

    /// Pictures, charts and shapes over the cells.
    fn drawings(&self, canvas: &Canvas, body: &Body, view: (f64, f64)) {
        let Some(over) = &body.over else { return };
        if self.drawn.borrow().is_none() {
            let set = Setter::new(over.doc.clone(), self.tone(), None);
            let all = over.all.iter().map(|d| {
                let (w, h) = self.drawn_size(d);
                let mut shape = (*d.shape).clone();
                if shape.w > 0.1 && shape.h > 0.1 && d.to.is_some() {
                    let (kx, ky) = (w / shape.w, h / shape.h);
                    doc::shape::stretch(&mut shape, kx, ky);
                }
                (shape.w, shape.h) = (w, h);
                let mut flow = Flow::free(&set, w);
                flow.quiet = true;
                flow.shape(&Arc::new(shape), Area::new(0.0, 0.0, w, h));
                (d.clone(), Page { width: w, height: h, items: flow.items, next: None })
            });
            self.drawn.replace(Some(all.collect()));
        }
        let zoom = self.zoom.get();
        for (d, page) in self.drawn.borrow().iter().flatten() {
            let (x, y, _, _) = self.area(Range { top: d.from.1, bottom: d.from.1, left: d.from.0, right: d.from.0 });
            let (x, y) = (x + d.from.2 as f64 * PIXEL * zoom, y + d.from.3 as f64 * PIXEL * zoom);
            let k = PIXEL * zoom;
            if x > view.0 || y > view.1 || x + page.width as f64 * k < 0.0 || y + page.height as f64 * k < 0.0 {
                continue;
            }
            canvas.save();
            canvas.shift(x as f32, y as f32);
            canvas.scale(k as f32, k as f32);
            // Charts are made for paper.
            if d.shape.chart.is_some() && matches!(d.shape.fill, doc::Fill::None) {
                canvas.colour(&Area::new(0.0, 0.0, page.width, page.height), &rgba(self.tone().ground(), 1.0));
            }
            page.draw(canvas, self.tone(), &|_| vec![]);
            canvas.restore();
        }
    }

    // ---- paper

    /// The sheet on as many pages as it needs. Rows that stay in view stand on top of every page.
    fn to_printer(self: &Rc<Self>, frame: &Rc<Frame>) {
        let (mut rows, mut columns) = self.used();
        let over = self.sheet().and_then(|s| s.body().over.clone());
        for d in over.iter().flat_map(|o| &o.all) {
            let size = self.drawn_size(d);
            let end = |axis: &Axis, from: u32, off: f32, long: f32| axis.beyond(axis.start(from) + f64::from(off + long) * PIXEL);
            let last = (end(&self.columns.borrow(), d.from.0, d.from.2, size.0), end(&self.rows.borrow(), d.from.1, d.from.3, size.1));
            (columns, rows) = (columns.max(last.0 + 1), rows.max(last.1 + 1));
        }
        if rows == 0 || columns == 0 {
            return frame.toast(t!("There is nothing on this sheet to print"));
        }
        let wide = self.columns.borrow().start(columns);
        let op = gtk::PrintOperation::new();
        op.set_default_page_setup(Some(&crate::viewer::print::paper(wide > 700.0)));
        type Plan = (f64, Vec<(u32, u32)>, Vec<(u32, u32)>);
        let plan: Rc<RefCell<Plan>> = Rc::default();
        op.connect_begin_print(glib::clone!(#[strong(rename_to = sheet)] self, #[strong] plan, move |op, context| {
            // As wide as the page if that leaves it readable, else on several pages side by side.
            let fit = (context.width() / wide).clamp(SMALLEST / PIXEL, 1.0 / PIXEL);
            let (w, h) = (context.width() / fit, context.height() / fit);
            let still = sheet.head_rows().min(rows);
            let above = sheet.rows.borrow().start(still);
            let across = split(&sheet.columns.borrow(), 0, columns, w);
            let down = if still == rows { vec![(0, 0)] } else { split(&sheet.rows.borrow(), still, rows, h - above) };
            op.set_n_pages((across.len() * down.len()) as i32);
            plan.replace((fit, across, down));
        }));
        let sheet = self.clone();
        op.connect_draw_page(move |_, context, n| {
            let plan = plan.borrow();
            let (fit, across, down) = &*plan;
            // First down, then on to the columns that are left.
            let n = n as usize;
            let (Some(columns), Some(rows)) = (across.get(n / down.len().max(1)), down.get(n % down.len().max(1))) else { return };
            let cr = context.cairo_context();
            cr.scale(*fit, *fit);
            // What is kept for the screen has its colours and its size.
            let (zoom, drawn, painted) = (sheet.zoom.replace(1.0), sheet.drawn.take(), sheet.painted.take());
            sheet.on_paper.set(true);
            sheet.page(&cr, *rows, *columns);
            sheet.on_paper.set(false);
            sheet.painted.replace(painted);
            sheet.drawn.replace(drawn);
            sheet.zoom.set(zoom);
        });
        crate::viewer::print::run(&op, frame);
    }

    /// One page: the rows that stay, and below them these; ends are not part of it.
    fn page(&self, cr: &gtk::cairo::Context, rows: (u32, u32), columns: (u32, u32)) {
        let still = self.head_rows().min(self.rows.borrow().count);
        let sheet = self.sheet();
        let table = self.table.borrow().clone();
        let body = sheet.as_ref().map(|s| s.body());
        let grid = match (&table, &body) { (Some(Table::Grid(g)), Some(b)) => Some((&**g, &**b)), _ => None };
        let over = body.as_ref().and_then(|b| b.over.as_ref());
        let find = |id| over.and_then(|o| super::gallery::load(&o.doc, id));
        let canvas = Canvas::Paper(cr, &find);
        let (ground, faint) = (rgba(Tone::Paper.ground(), 1.0), Tone::Paper.ink().with_alpha(0.25));
        let mut top = 0.0;
        for (from, to) in [(0, still), rows] {
            if from >= to {
                continue;
            }
            let (x, y, w, h) = self.area(Range { top: from, bottom: to - 1, left: columns.0, right: columns.1 - 1 });
            canvas.save();
            canvas.shift(-x as f32, (top - y) as f32);
            let clip = Area::new(x as f32, y as f32, w as f32, h as f32);
            self.part(&canvas, grid, (from, to - 1), (columns.0, columns.1 - 1), &clip, &faint, &ground, grid.is_none_or(|(_, b)| b.lines));
            if let Some((_, b)) = grid {
                canvas.clip(&clip);
                self.drawings(&canvas, b, (x + w, y + h));
                canvas.unclip();
            }
            canvas.restore();
            top += h;
        }
    }

    /// In points.
    fn drawn_size(&self, d: &grid::Drawn) -> (f32, f32) {
        let Some(to) = d.to else { return (d.shape.w.max(1.0), d.shape.h.max(1.0)) };
        let (rows, columns) = (self.rows.borrow(), self.columns.borrow());
        let w = (columns.start(to.0) - columns.start(d.from.0)) / PIXEL + (to.2 - d.from.2) as f64;
        let h = (rows.start(to.1) - rows.start(d.from.1)) / PIXEL + (to.3 - d.from.3) as f64;
        (w.clamp(1.0, 20_000.0) as f32, h.clamp(1.0, 20_000.0) as f32)
    }

    // ---- selecting

    fn range(&self) -> Range {
        let (a, b) = (self.anchor.get(), self.cursor.get());
        Range { top: a.0.min(b.0), left: a.1.min(b.1), bottom: a.0.max(b.0), right: a.1.max(b.1) }
    }

    /// Goes to a cell; `more` keeps where the selection began.
    fn select(&self, cell: (u32, u32), more: bool) {
        let cell = (cell.0.min(self.rows.borrow().count.saturating_sub(1)), cell.1.min(self.columns.borrow().count.saturating_sub(1)));
        self.cursor.set(cell);
        if !more {
            self.anchor.set(cell);
        }
        self.say_cell();
        self.sum_up();
        self.plane.queue_draw();
    }

    fn say_cell(&self) {
        let r = self.range();
        let (row, column) = self.anchor.get();
        let one = r.top == r.bottom && r.left == r.right;
        let far = matches!(&*self.table.borrow(), Some(Table::Far(_)));
        self.name.set_label(&if one && far { format!("{} {}", self.title(column).chars().take(16).collect::<String>(), self.real(row) + 1) } else if one { format!("{}{}", letters(column), self.real(row) + 1) } else { format!("{} × {}", r.bottom - r.top + 1, r.right - r.left + 1) });
        if self.editing.borrow().is_none() && !self.says.has_focus() && !self.says.first_child().is_some_and(|t| t.has_focus()) {
            let text = self.contents(self.real(row), column);
            let end = (0..=text.len().min(20_000)).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
            self.says.set_text(&text[..end]);
            self.says.set_placeholder_text(self.absent(self.real(row), column).as_deref());
        }
    }

    /// Scrolls until a cell is seen.
    fn reveal(&self, cell: (u32, u32)) {
        let (x, y, w, h) = self.area(Range { top: cell.0, bottom: cell.0, left: cell.1, right: cell.1 });
        let (fr, fc) = self.frozen();
        let zoom = self.zoom.get();
        let (left, top) = (self.side() + self.columns.borrow().start(fc) * zoom, self.head() + self.rows.borrow().start(fr) * zoom);
        let view = self.plane.view();
        let need = |at: f64, size: f64, from: f64, to: f64| if at < from { at - from } else if at + size > to { (at + size - to).min(at - from) } else { 0.0 };
        let dx = if cell.1 < fc { 0.0 } else { need(x, w, left, view.0 - 14.0) };
        let dy = if cell.0 < fr { 0.0 } else { need(y, h, top, view.1 - 14.0) };
        if (dx, dy) != (0.0, 0.0) {
            let at = self.plane.at();
            self.plane.go(at.0 + dx, at.1 + dy);
        }
    }

    /// Moves by cells, past hidden ones.
    fn step(&self, rows: i64, columns: i64, more: bool) {
        let (mut row, mut column) = self.cursor.get();
        let go = |axis: &Axis, from: u32, by: i64| {
            let mut i = from as i64;
            for _ in 0..by.abs() {
                loop {
                    i += by.signum();
                    if i < 0 || i >= axis.count as i64 {
                        return if i < 0 { (0..from).find(|k| axis.size(*k) > 0.0).unwrap_or(from) } else { from.max((i - 1).max(0) as u32) };
                    }
                    if axis.size(i as u32) > 0.0 {
                        break;
                    }
                }
            }
            i as u32
        };
        row = go(&self.rows.borrow(), row, rows);
        column = go(&self.columns.borrow(), column, columns);
        self.select((row, column), more);
        self.reveal((row, column));
    }

    /// To the end of the filled cells, as Ctrl and an arrow do.
    fn leap(&self, rows: i64, columns: i64, more: bool) {
        let (mut row, mut column) = self.cursor.get();
        let (tall, wide) = self.used();
        let filled = |r: u32, c: u32| !self.contents(self.real(r), c).is_empty();
        let next = |r: u32, c: u32| Some((r.checked_add_signed(rows as i32)?, c.checked_add_signed(columns as i32)?)).filter(|(r, c)| *r < tall.max(1) && *c < wide.max(1));
        let inside = filled(row, column) && next(row, column).is_some_and(|(r, c)| filled(r, c));
        let mut left = 200_000;
        while let Some((r, c)) = next(row, column) {
            if inside && !filled(r, c) || left == 0 {
                break;
            }
            (row, column) = (r, c);
            left -= 1;
            if !inside && filled(r, c) {
                break;
            }
        }
        self.select((row, column), more);
        self.reveal((row, column));
    }

    /// Rows and columns that hold anything.
    fn used(&self) -> (u32, u32) {
        match &*self.table.borrow() {
            Some(Table::Grid(g)) => g.sheets().get(self.now.get()).map_or((0, 0), |s| {
                let body = s.body();
                (body.tall(), body.wide)
            }),
            Some(Table::Text(t)) => {
                let t = t.read().unwrap_or_else(|e| e.into_inner());
                (t.tall() as u32, t.wide as u32)
            }
            Some(Table::Far(rows)) => (rows.tall(), rows.columns.len() as u32),
            None => (0, 0),
        }
    }

    /// What is selected, for work in the background: the table, its sheet, rows and columns in the file.
    fn job(&self) -> Option<Job> {
        let table = self.table.borrow().clone()?;
        let (tall, wide) = self.used();
        let r = self.range();
        let order = self.order.borrow().as_ref().map(|o| o.0.clone());
        Some(Job { table, sheet: self.now.get(), order, head: self.head_rows(), range: Range { bottom: r.bottom.min(tall.saturating_sub(1)), right: r.right.min(wide.saturating_sub(1)), ..r }, empty: r.top >= tall || r.left >= wide })
    }

    /// Sum, average and count of the selected cells.
    fn sum_up(&self) {
        let r = self.range();
        let stop = Cancel::default();
        std::mem::replace(&mut *self.sums.borrow_mut(), (String::new(), stop.clone())).1.cancel();
        if r.top == r.bottom && r.left == r.right {
            return self.told();
        }
        let Some(job) = self.job() else { return };
        let me = self.me();
        glib::spawn_future_local(async move {
            // A drag changes the selection many times a second.
            glib::timeout_future(Duration::from_millis(30)).await;
            if stop.is_cancelled() {
                return;
            }
            let work = stop.clone();
            let Ok((count, numbers, sum)) = gio::spawn_blocking(move || {
                let (mut count, mut numbers, mut sum) = (0usize, 0usize, 0f64);
                job.each(&work, |_, _, text, number| {
                    count += usize::from(!text().is_empty());
                    if let Some(n) = number {
                        numbers += 1;
                        sum += n;
                    }
                });
                (count, numbers, sum)
            }).await else { return };
            let Some(s) = me.upgrade().filter(|_| !stop.is_cancelled()) else { return };
            let text = if numbers > 0 { t!("Sum {sum}  ·  Average {average}  ·  Count {count}", sum = say(sum), average = say(sum / numbers as f64), count = say(count as f64)) } else { t!("Count {count}", count = say(count as f64)) };
            s.sums.borrow_mut().0 = text;
            s.told();
        });
    }

    fn told(&self) {
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn copy(&self) {
        let Some(job) = self.job() else { return };
        let r = job.range;
        if (r.bottom.saturating_sub(r.top) as u64 + 1) * (r.right.saturating_sub(r.left) as u64 + 1) > MOST_COPIED {
            if let Some(frame) = self.frame.upgrade() {
                frame.toast(t!("That is too much for the clipboard. Select fewer cells."));
            }
            return;
        }
        let clipboard = self.plane.clipboard();
        glib::spawn_future_local(async move {
            let text = gio::spawn_blocking(move || {
                let mut out = String::new();
                let mut last = (r.top, r.left);
                job.each(&Cancel::default(), |row, column, text, _| {
                    while last.0 < row {
                        out.extend(std::iter::repeat_n('\t', r.right.saturating_sub(last.1) as usize));
                        out.push('\n');
                        last = (last.0 + 1, r.left);
                    }
                    out.extend(std::iter::repeat_n('\t', column.saturating_sub(last.1) as usize));
                    last.1 = column;
                    let text = text();
                    if text.contains(['\t', '\n', '"']) {
                        out.push('"');
                        out.push_str(&text.replace('"', "\"\""));
                        out.push('"');
                    } else {
                        out.push_str(&text);
                    }
                });
                out
            });
            if let Ok(text) = text.await {
                clipboard.set_text(&text);
            }
        });
    }

    // ---- sorting

    /// Shows the rows in the order of a column. The file stays as it is.
    fn sort_by(&self, up: Option<bool>) {
        let column = self.cursor.get().1;
        let Some(up) = up else {
            self.order.take();
            self.rows.replace(Axis::default());
            self.measure_axes();
            self.sum_up();
            return self.say_cell();
        };
        // Always from the order of the file.
        self.order.take();
        let Some(mut job) = self.job() else { return };
        let (tall, _) = self.used();
        // shortcut: a sorted column is held in memory, so there is an end to it; an index of the database could do more.
        if matches!(job.table, Table::Far(_)) && tall > 3_000_000 {
            if let Some(frame) = self.frame.upgrade() {
                frame.toast(t!("This table has too many rows to be sorted here."));
            }
            return;
        }
        job.range = Range { top: job.head, bottom: tall.saturating_sub(1), left: column, right: column };
        job.empty = tall <= job.head;
        let head = job.head;
        let me = self.me();
        glib::spawn_future_local(async move {
            let order = gio::spawn_blocking(move || {
                let mut numbers: Vec<(f64, u32)> = vec![];
                let mut words: Vec<(String, u32)> = vec![];
                let mut seen = vec![false; (tall - head.min(tall)) as usize];
                job.each(&Cancel::default(), |row, _, text, number| {
                    if let Some(n) = number {
                        numbers.push((n, row));
                    } else {
                        let text = text();
                        if text.is_empty() {
                            return;
                        }
                        words.push((text.to_lowercase(), row));
                    }
                    if let Some(s) = seen.get_mut((row - head) as usize) {
                        *s = true;
                    }
                });
                numbers.sort_by(|a, b| a.0.total_cmp(&b.0));
                words.sort();
                let mut order: Vec<u32> = numbers.into_iter().map(|n| n.1).chain(words.into_iter().map(|w| w.1)).collect();
                if !up {
                    order.reverse();
                }
                // Empty ones come last either way.
                order.extend(seen.iter().enumerate().filter(|(_, s)| !**s).map(|(i, _)| i as u32 + head));
                order
            });
            let (Ok(order), Some(s)) = (order.await, me.upgrade()) else { return };
            s.order.replace(Some((Arc::new(order), column, up)));
            s.rows.replace(Axis::default());
            s.measure_axes();
            s.sum_up();
            s.say_cell();
            s.plane.queue_draw();
        });
    }

    fn fit(&self, column: u32) {
        let grid = match &*self.table.borrow() { Some(Table::Grid(g)) => Some(g.clone()), _ => None };
        let sheet = self.sheet();
        let from = self.cell_at(0.0, self.head() + 1.0).0;
        let (tall, _) = self.used();
        let body = sheet.as_ref().map(|s| s.body());
        let mut most = 0f64;
        // The rows around the seen ones, and the first.
        for row in (0..tall.min(100)).chain(from..(from + 300).min(tall)) {
            let real = self.real(row);
            let text = match (&grid, &body) {
                (Some(g), Some(b)) => match b.get(real, column) {
                    Some(c) => {
                        let look = g.style(c.style).look.clone();
                        let l = self.layout(&g.write(&c).text, &look.font, look.size, look.bold, look.italic);
                        l.size().0 as f64 / pango::SCALE as f64 + 10.0
                    }
                    None => 0.0,
                },
                _ => self.row_texts(real).get(column as usize).map_or(0.0, |t| self.layout(t.lines().next().unwrap_or_default(), "sans-serif", 10.0, row == 0, false).size().0 as f64 / pango::SCALE as f64 + 18.0),
            };
            most = most.max(text / self.zoom.get());
        }
        drop(body);
        self.set_width(column, if most > 0.0 { most.clamp(24.0, 900.0) } else { 64.0 });
    }

    fn set_width(&self, column: u32, width: f64) {
        self.widths.borrow_mut().insert((self.now.get(), column), width.clamp(8.0, 2000.0));
        self.painted.borrow_mut().retain(|k, _| k.1 != column);
        self.drawn.take();
        self.measure_axes();
        self.plane.queue_draw();
    }

    // ---- changing

    fn may_change(&self) -> bool {
        match &*self.table.borrow() {
            Some(Table::Text(t)) => {
                let t = t.read().unwrap_or_else(|e| e.into_inner());
                t.whole && t.writable
            }
            _ => false,
        }
    }

    /// Opens a cell to write in it, with its contents or with the letter that was typed.
    fn edit(self: &Rc<Self>, typed: Option<&str>) {
        self.end_edit(true);
        if !self.may_change() {
            if matches!(&*self.table.borrow(), Some(Table::Grid(_))) && let Some(frame) = self.frame.upgrade() {
                frame.toast(t!("This table is shown for reading. Open it in another app to change it."));
            }
            return;
        }
        let (row, column) = self.cursor.get();
        self.anchor.set((row, column));
        self.reveal((row, column));
        let (x, y, w, h) = self.area(Range { top: row, bottom: row, left: column, right: column });
        let entry = gtk::Entry::builder().halign(gtk::Align::Start).valign(gtk::Align::Start).margin_start((x - 1.0).max(0.0) as i32).margin_top((y - 1.0).max(0.0) as i32).width_request(w.max(120.0) as i32 + 1).height_request(h as i32 + 1).css_classes(["cell-edit"]).build();
        entry.update_property(&[gtk::accessible::Property::Label(t!("Contents of the cell"))]);
        entry.set_text(typed.unwrap_or(&self.contents(self.real(row), column)));
        self.over.add_overlay(&entry);
        entry.grab_focus_without_selecting();
        entry.set_position(-1);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = s)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, state| {
            let back = state.contains(gdk::ModifierType::SHIFT_MASK);
            let by = match key {
                gdk::Key::Return | gdk::Key::KP_Enter => (if back { -1 } else { 1 }, 0),
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab => (0, if back { -1 } else { 1 }),
                gdk::Key::Escape => {
                    s.end_edit(false);
                    return glib::Propagation::Stop;
                }
                _ => return glib::Propagation::Proceed,
            };
            s.end_edit(true);
            s.step(by.0, by.1, false);
            glib::Propagation::Stop
        }));
        entry.add_controller(keys);
        entry.connect_changed(glib::clone!(#[weak(rename_to = s)] self, move |e| s.says.set_text(&e.text())));
        self.editing.replace(Some(Edit { entry, row, column }));
        self.told();
    }

    fn end_edit(&self, keep: bool) {
        let Some(edit) = self.editing.take() else { return };
        let text = edit.entry.text();
        self.over.remove_overlay(&edit.entry);
        if keep {
            self.change(vec![(self.real(edit.row), edit.column, text.to_string())]);
        }
        self.plane.grab_focus();
        self.say_cell();
        self.told();
    }

    /// Writes into cells; rows as in the file. All of it is one step to undo.
    fn change(&self, cells: Vec<(u32, u32, String)>) {
        let done = {
            let table = self.table.borrow();
            let Some(Table::Text(t)) = &*table else { return };
            let mut t = t.write().unwrap_or_else(|e| e.into_inner());
            cells.into_iter().filter_map(|(row, column, new)| {
                let old = t.set(row as usize, column as usize, &new);
                (old != new).then_some((row, column, old, new))
            }).collect::<Vec<_>>()
        };
        if done.is_empty() {
            return;
        }
        self.redo.borrow_mut().clear();
        self.changed_cells(&done);
        self.undo.borrow_mut().push(done);
    }

    fn changed_cells(&self, cells: &[(u32, u32, String, String)]) {
        for (row, column, ..) in cells {
            self.texts.borrow_mut().remove(row);
            self.painted.borrow_mut().remove(&(*row, *column));
        }
        self.measure_axes();
        self.say_cell();
        self.sum_up();
        self.plane.queue_draw();
        self.told();
    }

    fn take_back(&self, again: bool) {
        let (from, to) = if again { (&self.redo, &self.undo) } else { (&self.undo, &self.redo) };
        let Some(step) = from.borrow_mut().pop() else { return };
        if let Some(Table::Text(t)) = &*self.table.borrow() {
            let mut t = t.write().unwrap_or_else(|e| e.into_inner());
            let cells: Vec<_> = if again { step.iter().collect() } else { step.iter().rev().collect() };
            for (row, column, old, new) in cells {
                t.set(*row as usize, *column as usize, if again { new } else { old });
            }
        }
        if let Some((row, column, ..)) = step.first().filter(|_| self.order.borrow().is_none()) {
            self.select((*row, *column), false);
            self.reveal((*row, *column));
        }
        self.changed_cells(&step);
        to.borrow_mut().push(step);
    }

    /// Reads the same text with another separator.
    fn turn_head(&self) {
        self.headed.set(!self.headed.get());
        self.order.take();
        self.rows.replace(Axis::default());
        self.painted.borrow_mut().clear();
        self.measure_axes();
        self.plane.queue_draw();
    }

    fn split_at(self: &Rc<Self>, mark: u8) {
        if self.unsaved() {
            if let Some(frame) = self.frame.upgrade() {
                frame.toast(t!("Save your changes first"));
            }
            return;
        }
        if let Some(Table::Text(t)) = &*self.table.borrow() {
            t.write().unwrap_or_else(|e| e.into_inner()).set_mark(mark);
        }
        self.undo.borrow_mut().clear();
        self.redo.borrow_mut().clear();
        self.columns.replace(Axis::default());
        self.widths.borrow_mut().clear();
        self.arrive();
        if let Some(frame) = self.frame.upgrade() {
            frame.make_menu();
        }
    }

    fn clear_cells(&self) {
        let r = self.range();
        let (tall, wide) = self.used();
        if !self.may_change() || r.top >= tall || r.left >= wide {
            return;
        }
        let rows = r.top..=r.bottom.min(tall - 1);
        if rows.clone().count() as u64 * (r.right - r.left + 1) as u64 > 1_000_000 {
            return;
        }
        self.change(rows.flat_map(|row| (r.left..=r.right.min(wide - 1)).map(move |c| (row, c))).map(|(row, c)| (self.real(row), c, String::new())).collect());
    }

    fn paste(self: &Rc<Self>) {
        if !self.may_change() {
            return;
        }
        let clipboard = self.plane.clipboard();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = s)] self, async move {
            let Ok(Some(text)) = clipboard.read_text_future().await else { return };
            let r = s.range();
            let rows = obsidra_core::doc::separated::cells(&text, b'\t');
            // One value goes into every selected cell.
            let one = rows.len() == 1 && rows[0].len() == 1;
            let cells = if one {
                (r.top..=r.bottom).flat_map(|row| (r.left..=r.right).map(move |c| (row, c))).take(1_000_000).map(|(row, c)| (s.real(row), c, rows[0][0].clone())).collect()
            } else {
                rows.into_iter().zip(r.top..).flat_map(|(cells, row)| cells.into_iter().zip(r.left..).map(move |(t, c)| (row, c, t))).take(1_000_000).map(|(row, c, t)| (s.real(row), c, t)).collect()
            };
            s.change(cells);
        }));
    }

    async fn write_file(self: Rc<Self>, anyway: bool) -> bool {
        self.end_edit(true);
        let Some(Table::Text(t)) = self.table.borrow().clone() else { return false };
        let Some(frame) = self.frame.upgrade() else { return false };
        let path = self.path.borrow().clone();
        let to = path.clone();
        let done = gio::spawn_blocking(move || {
            let mut t = t.write().unwrap_or_else(|e| e.into_inner());
            let dir = unsaved_dir(&to);
            let note = keep::Note::new(&to, None, glib::real_time() / 1_000_000);
            let spare = |bytes: &[u8]| keep::write(&dir, &note, &String::from_utf8_lossy(bytes));
            let done = t.save(anyway, &spare);
            if done.is_ok() {
                keep::drop(&dir, &to);
            }
            done
        }).await;
        let name = ops::name_of(&path).to_string_lossy().into_owned();
        match done {
            Ok(Ok(())) => {
                self.texts.borrow_mut().clear();
                self.told();
                true
            }
            Ok(Err(Refused::Changed)) => {
                let yes = ui::confirm(&frame.window, &t!("“{name}” has changed on the disk", name), t!("Another program wrote to it since you opened it. Saving replaces what it wrote."), t!("Replace")).await;
                if yes { Box::pin(self.write_file(true)).await } else { false }
            }
            Ok(Err(Refused::Failed(e))) => {
                let dialog = adw::AlertDialog::new(Some(&t!("“{name}” was not saved", name)), Some(&t!("{why} Your changes are still here.", why = ops::explain(&e))));
                dialog.add_response("close", t!("Close"));
                dialog.choose_future(Some(&frame.window)).await;
                false
            }
            Err(_) => false,
        }
    }

    // ---- what the user does

    fn connect(self: &Rc<Self>) {
        let plane = &self.plane;
        plane.on_zoom(glib::clone!(#[weak(rename_to = s)] self, move |by, at| s.zoom_to(s.zoom.get() * by, at)));

        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(#[weak(rename_to = s)] self, move |g, times, x, y| {
            s.end_edit(true);
            s.plane.grab_focus();
            let more = g.current_event_state().contains(gdk::ModifierType::SHIFT_MASK);
            s.press(x, y, times, more);
        }));
        plane.add_controller(click);
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = s)] self, move |g, dx, dy| {
            let Some((x, y)) = g.start_point().map(|p| (p.0 + dx, p.1 + dy)) else { return };
            s.pointer.set((x, y));
            if let Drag::Width(column, width, from) = s.drag.get() {
                return s.set_width(column, width + (x - from) / s.zoom.get());
            }
            if dx.hypot(dy) < 3.0 {
                return;
            }
            s.stretch(x, y);
            let (sx, sy) = s.plane.past(x, y);
            let weak = Rc::downgrade(&s);
            s.plane.drift(sx, sy, move || if let Some(s) = weak.upgrade() {
                let (x, y) = s.pointer.get();
                s.stretch(x, y);
            });
        }));
        drag.connect_drag_end(glib::clone!(#[weak(rename_to = s)] self, move |_, _, _| {
            s.plane.drift(0.0, 0.0, || {});
            s.drag.set(Drag::None);
        }));
        plane.add_controller(drag);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = s)] self, move |_, x, y| {
            s.plane.set_cursor_from_name(Some(if s.edge_at(x, y).is_some() { "col-resize" } else if y < s.head() || x < s.side() { "default" } else { "cell" }));
        }));
        plane.add_controller(motion);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = s)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, state| s.key(key, state)));
        plane.add_controller(keys);
        ui::on_context(plane, glib::clone!(#[weak(rename_to = s)] self, move |at| s.menu(at)));

        self.says.connect_activate(glib::clone!(#[weak(rename_to = s)] self, move |e| if s.may_change() {
            let (row, column) = s.anchor.get();
            let text = e.text().to_string();
            s.plane.grab_focus();
            s.change(vec![(s.real(row), column, text)]);
            s.step(1, 0, false);
        }));
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed(glib::clone!(#[weak(rename_to = s)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            s.plane.grab_focus();
            s.say_cell();
            glib::Propagation::Stop
        }));
        self.says.add_controller(escape);
        let focus = gtk::EventControllerFocus::new();
        // The line above the cells comes first, but the keys belong to the cells.
        self.stage.connect_has_focus_notify(glib::clone!(#[weak(rename_to = s)] self, move |stage| if stage.has_focus() {
            s.plane.grab_focus();
        }));
        focus.connect_enter(glib::clone!(#[weak(rename_to = s)] self, move |_| s.told()));
        focus.connect_leave(glib::clone!(#[weak(rename_to = s)] self, move |_| s.told()));
        self.says.add_controller(focus);

        let menu = gio::Menu::new();
        for (label, name) in [(t!("Smallest first"), "up"), (t!("Largest first"), "down"), (t!("Order of the file"), "none")] {
            menu.append(Some(label), Some(&format!("sort.{name}")));
        }
        self.sort.set_menu_model(Some(&menu));
        if let Some(popover) = self.sort.popover() {
            popover.connect_closed(glib::clone!(#[weak(rename_to = s)] self, move |_| _ = s.plane.grab_focus()));
        }
        let actions = gio::SimpleActionGroup::new();
        for (name, up) in [("up", Some(true)), ("down", Some(false)), ("none", None)] {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[weak(rename_to = s)] self, move |_, _| s.sort_by(up)));
            actions.add_action(&action);
        }
        self.sort.insert_action_group("sort", Some(&actions));
        adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak(rename_to = s)] self, move |_| {
            s.painted.borrow_mut().clear();
            s.drawn.take();
            s.plane.queue_draw();
        }));
        // What is written in moves with its cell only by ending it.
        if let Some(scroll) = self.plane.parent().and_downcast::<gtk::ScrolledWindow>() {
            for a in [scroll.vadjustment(), scroll.hadjustment()] {
                a.connect_value_changed(glib::clone!(#[weak(rename_to = s)] self, move |_| if let Some(e) = &*s.editing.borrow() {
                    let (x, y, ..) = s.area(Range { top: e.row, bottom: e.row, left: e.column, right: e.column });
                    e.entry.set_margin_start((x - 1.0).max(0.0) as i32);
                    e.entry.set_margin_top((y - 1.0).max(0.0) as i32);
                }));
            }
        }
    }

    fn press(self: &Rc<Self>, x: f64, y: f64, times: i32, more: bool) {
        if let Some(c) = self.edge_at(x, y) {
            if times == 2 {
                self.drag.set(Drag::None);
                return self.fit(c);
            }
            return self.drag.set(Drag::Width(c, self.columns.borrow().size(c), x));
        }
        let (row, column) = self.cell_at(x, y);
        let (last_row, last_column) = (self.rows.borrow().count.saturating_sub(1), self.columns.borrow().count.saturating_sub(1));
        match (x < self.side(), y < self.head()) {
            (true, true) => self.select_all(),
            (true, _) => {
                self.drag.set(Drag::Rows);
                self.anchor.set((if more { self.anchor.get().0 } else { row }, 0));
                self.select((row, last_column), true);
            }
            (_, true) => {
                self.drag.set(Drag::Columns);
                self.anchor.set((0, if more { self.anchor.get().1 } else { column }));
                self.select((last_row, column), true);
            }
            _ => {
                self.drag.set(Drag::Cells);
                // A merged cell is chosen as a whole.
                let merged = self.sheet().filter(|_| self.order.borrow().is_none()).and_then(|s| s.body().merged.iter().find(|m| m.has(row, column)).copied());
                match merged {
                    Some(m) if !more => {
                        self.anchor.set((m.top, m.left));
                        self.select((m.bottom, m.right), true);
                    }
                    _ => self.select((row, column), more),
                }
                if times == 2 && merged.is_none() {
                    self.edit(None);
                }
            }
        }
    }

    fn stretch(&self, x: f64, y: f64) {
        let (row, column) = self.cell_at(x, y);
        let now = self.cursor.get();
        let to = match self.drag.get() { Drag::Rows => (row, now.1), Drag::Columns => (now.0, column), Drag::Cells => (row, column), _ => return };
        if to != now {
            self.select(to, true);
        }
    }

    fn select_all(&self) {
        let (tall, wide) = self.used();
        self.anchor.set((0, 0));
        self.select((tall.saturating_sub(1), wide.saturating_sub(1)), true);
    }

    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let (ctrl, more) = (state.contains(gdk::ModifierType::CONTROL_MASK), state.contains(gdk::ModifierType::SHIFT_MASK));
        if state.contains(gdk::ModifierType::ALT_MASK) {
            return glib::Propagation::Proceed;
        }
        let page = ((self.plane.view().1 - self.head()) / (self.rows.borrow().usual * self.zoom.get()).max(8.0)).max(2.0) as i64 - 1;
        let go = |rows, columns| if ctrl { self.leap(rows, columns, more) } else { self.step(rows, columns, more) };
        match key {
            gdk::Key::Down | gdk::Key::KP_Down => go(1, 0),
            gdk::Key::Up | gdk::Key::KP_Up => go(-1, 0),
            gdk::Key::Left | gdk::Key::KP_Left => go(0, -1),
            gdk::Key::Right | gdk::Key::KP_Right => go(0, 1),
            gdk::Key::Return | gdk::Key::KP_Enter => self.step(if more { -1 } else { 1 }, 0, false),
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab => self.step(0, if more { -1 } else { 1 }, false),
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down if !ctrl => self.step(page, 0, more),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up if !ctrl => self.step(-page, 0, more),
            gdk::Key::Page_Down | gdk::Key::Page_Up => {
                self.turn(if key == gdk::Key::Page_Down { 1 } else { -1 });
            }
            gdk::Key::Home | gdk::Key::KP_Home => {
                let to = (if ctrl { 0 } else { self.cursor.get().0 }, 0);
                self.select(to, more);
                self.reveal(to);
            }
            gdk::Key::End | gdk::Key::KP_End => {
                let (tall, wide) = self.used();
                let to = (if ctrl { tall.saturating_sub(1) } else { self.cursor.get().0 }, wide.saturating_sub(1));
                self.select(to, more);
                self.reveal(to);
            }
            gdk::Key::F2 => self.edit(None),
            gdk::Key::Delete | gdk::Key::KP_Delete | gdk::Key::BackSpace => self.clear_cells(),
            _ if ctrl => match key.to_lower() {
                gdk::Key::c | gdk::Key::Insert => self.copy(),
                gdk::Key::v => self.paste(),
                gdk::Key::x => {
                    self.copy();
                    self.clear_cells();
                }
                gdk::Key::a => self.select_all(),
                gdk::Key::z => self.take_back(more),
                gdk::Key::y => self.take_back(true),
                _ => return glib::Propagation::Proceed,
            },
            _ => match key.to_unicode().filter(|c| !c.is_control()) {
                Some(c) if self.may_change() => self.edit(Some(c.encode_utf8(&mut [0; 4]))),
                _ => return glib::Propagation::Proceed,
            },
        }
        glib::Propagation::Stop
    }

    fn menu(self: &Rc<Self>, at: Option<(f64, f64)>) {
        if let Some((x, y)) = at {
            let (row, column) = self.cell_at(x, y);
            let inside = self.range().has(row, column) && x > self.side() && y > self.head();
            if !inside {
                self.press(x, y, 1, false);
                self.drag.set(Drag::None);
            }
        }
        let me = self.me();
        let act = move |run: fn(&Rc<Self>)| -> Box<dyn Fn()> {
            let me = me.clone();
            Box::new(move || if let Some(s) = me.upgrade() { run(&s) })
        };
        let mut items = vec![(t!("Copy"), act(|s| s.copy()))];
        if self.may_change() {
            items.push((t!("Cut"), act(|s| {
                s.copy();
                s.clear_cells();
            })));
            items.push((t!("Paste"), act(|s| s.paste())));
            items.push((t!("Clear"), act(|s| s.clear_cells())));
        }
        items.push(ui::gap());
        items.push((t!("Smallest first"), act(|s| s.sort_by(Some(true)))));
        items.push((t!("Largest first"), act(|s| s.sort_by(Some(false)))));
        if self.order.borrow().is_some() {
            items.push((t!("Order of the file"), act(|s| s.sort_by(None))));
        }
        items.push(ui::gap());
        items.push((t!("Fit the width"), act(|s| {
            let r = s.range();
            (r.left..=r.right.min(r.left + 200)).for_each(|c| s.fit(c));
        })));
        ui::popup(&self.plane, at, items);
    }

    fn zoom_to(&self, zoom: f64, at: (f64, f64)) {
        let zoom = zoom.clamp(0.3, 4.0);
        let k = zoom / self.zoom.replace(zoom);
        let (x, y) = self.plane.at();
        let (px, py) = ((at.0 - self.side()).max(0.0), (at.1 - self.head()).max(0.0));
        self.painted.borrow_mut().clear();
        self.plane.go((x + px) * k - px, (y + py) * k - py);
        self.told();
    }

    fn show_match(self: &Rc<Self>) {
        let Some((sheet, row, column)) = self.found.borrow().get(self.found_now.get()).copied() else { return };
        self.show_sheet(sheet);
        let shown = match &*self.order.borrow() {
            Some((order, ..)) => order.iter().position(|r| *r == row).map_or(row, |i| i as u32 + self.head_rows()),
            None => row,
        };
        self.select((shown, column), false);
        self.reveal((shown, column));
    }
}

/// Cells to work through away from the interface.
struct Job {
    table: Table,
    sheet: usize,
    order: Option<Arc<Vec<u32>>>,
    head: u32,
    /// As it is shown.
    range: Range,
    empty: bool,
}

impl Job {
    /// Every filled cell, row by row: its place as it is shown, its text, and its number.
    fn each(&self, stop: &Cancel, mut visit: impl FnMut(u32, u32, &dyn Fn() -> String, Option<f64>)) {
        if self.empty {
            return;
        }
        let real = |row: u32| match &self.order { Some(o) => row.checked_sub(self.head).and_then(|i| o.get(i as usize)).copied().unwrap_or(row), None => row };
        let r = self.range;
        match &self.table {
            Table::Grid(g) => {
                let Some(sheet) = g.sheets().get(self.sheet).cloned() else { return };
                let mut row = r.top;
                while row <= r.bottom && !stop.is_cancelled() {
                    // The reader and the window take turns with the lock.
                    let body = sheet.body();
                    for row in row..=r.bottom.min(row + 5000) {
                        let Some(at) = body.find_row(real(row)) else { continue };
                        let cells = body.cells(at);
                        let from = cells.partition_point(|c| c.column() < r.left);
                        for cell in cells[from..].iter().take_while(|c| c.column() <= r.right) {
                            let number = match cell.value() { Value::Empty => continue, Value::Number(n) => Some(n), _ => None };
                            visit(row, cell.column(), &|| g.write(cell).text, number);
                        }
                    }
                    row += 5001;
                }
            }
            Table::Far(rows) => rows.each((r.top..=r.bottom).map(real), r.left as usize..r.right as usize + 1, stop, |row, c, cell| {
                if !matches!(cell, database::Cell::Null | database::Cell::Data(_)) {
                    visit(row + r.top, c as u32, &|| cell.text(), cell.number());
                }
            }),
            Table::Text(t) => {
                let t = t.read().unwrap_or_else(|e| e.into_inner());
                for row in r.top..=r.bottom {
                    if stop.is_cancelled() {
                        return;
                    }
                    for (c, text) in t.row(real(row) as usize).into_iter().enumerate().skip(r.left as usize).take((r.right - r.left + 1) as usize) {
                        if !text.is_empty() {
                            let number = number_of(&text);
                            visit(row, c as u32, &|| text.clone(), number);
                        }
                    }
                }
            }
        }
    }
}

impl Scene for Sheets {
    fn size(&self, view: (f64, f64)) -> (f64, f64) {
        let zoom = self.zoom.get();
        if matches!(&*self.table.borrow(), Some(Table::Grid(_))) || self.may_change() {
            // Empty cells fill the window, as people know it from sheets.
            let mut columns = self.columns.borrow_mut();
            let missing = (view.0 - self.side()) / zoom - columns.whole();
            if missing > 1.0 {
                columns.count = (columns.count + (missing / columns.usual.max(8.0)) as u32).min(grid::MOST_COLUMNS);
            }
        }
        (self.side() + self.columns.borrow().whole() * zoom, self.head() + self.rows.borrow().whole() * zoom)
    }

    fn draw(&self, snapshot: &gtk::Snapshot, _: (f64, f64), view: (f64, f64)) {
        let table = self.table.borrow().clone();
        let Some(table) = table else { return };
        if self.rows.borrow().count == 0 || self.columns.borrow().count == 0 {
            return;
        }
        let sheet = self.sheet();
        let body = sheet.as_ref().map(|s| s.body());
        let grid = match (&table, &body) { (Table::Grid(g), Some(b)) => Some((&**g, &**b)), _ => None };
        if let Some(over) = body.as_ref().and_then(|b| b.over.as_ref())
            && self.gallery.borrow().is_none()
        {
            let me = self.me();
            self.gallery.replace(Some(Gallery::new(over.doc.clone(), move || if let Some(s) = me.upgrade() { s.plane.queue_draw() })));
        }
        let gallery = self.gallery.borrow().clone();
        let find = |id| gallery.as_ref().and_then(|g| g.find(id));
        let canvas = Canvas::Screen(snapshot, &find);
        let tone = self.tone();
        let ground = match grid { Some(_) => rgba(tone.ground(), 1.0), None => self.named("view_bg_color") };
        let faint = tone.ink().with_alpha(0.13);
        let lines = grid.is_none_or(|(_, b)| b.lines);
        let (side, head, (fr, fc)) = (self.side(), self.head(), self.frozen());
        let zoom = self.zoom.get();
        let split = (side + (self.columns.borrow().start(fc) * zoom).round(), head + (self.rows.borrow().start(fr) * zoom).round());
        let first = self.cell_at(split.0 + 0.5, split.1 + 0.5);
        let last = self.cell_at(view.0, view.1);
        let (rows, columns) = ((first.0.max(fr), last.0), (first.1.max(fc), last.1));
        let (still_rows, still_columns) = ((0, fr.saturating_sub(1)), (0, fc.saturating_sub(1)));
        let area = |x0: f64, y0: f64, x1: f64, y1: f64| Area::new(x0 as f32, y0 as f32, (x1.min(view.0) - x0).max(0.0) as f32, (y1.min(view.1) - y0).max(0.0) as f32);
        canvas.colour(&area(0.0, 0.0, view.0, view.1), &ground);
        self.part(&canvas, grid, rows, columns, &area(split.0, split.1, view.0, view.1), &faint, &ground, lines);
        if fr > 0 {
            self.part(&canvas, grid, still_rows, columns, &area(split.0, head, view.0, split.1), &faint, &ground, lines);
        }
        if fc > 0 {
            self.part(&canvas, grid, rows, still_columns, &area(side, split.1, split.0, view.1), &faint, &ground, lines);
        }
        if fr > 0 && fc > 0 {
            self.part(&canvas, grid, still_rows, still_columns, &area(side, head, split.0, split.1), &faint, &ground, lines);
        }
        canvas.clip(&area(side, head, view.0, view.1));
        if let Some((_, b)) = grid {
            self.drawings(&canvas, b, view);
        }
        // The selection, and in it the cell where it began.
        let accent = self.accent();
        let r = self.range();
        let (x, y, w, h) = self.area(r);
        let one = r.top == r.bottom && r.left == r.right;
        // Parts under the frozen ones are not seen.
        let (x0, y0) = (if r.left >= fc && fc > 0 { x.max(split.0) } else { x }, if r.top >= fr && fr > 0 { y.max(split.1) } else { y });
        let (w, h) = (w - (x0 - x), h - (y0 - y));
        if w > 0.0 && h > 0.0 {
            let (x, y, w, h) = (x0 as f32, y0 as f32, w as f32, h as f32);
            if !one {
                canvas.colour(&Area::new(x, y, w, h), &accent.with_alpha(0.13));
            }
            for a in [Area::new(x - 1.0, y - 1.0, w + 1.0, 2.0), Area::new(x - 1.0, y + h - 2.0, w + 1.0, 2.0), Area::new(x - 1.0, y - 1.0, 2.0, h + 1.0), Area::new(x + w - 2.0, y - 1.0, 2.0, h + 1.0)] {
                canvas.colour(&a, &accent);
            }
        }
        canvas.unclip();
        let mut heads_rows = vec![still_rows, rows];
        let mut heads_columns = vec![still_columns, columns];
        if fr == 0 {
            heads_rows = vec![rows];
        }
        if fc == 0 {
            heads_columns = vec![columns];
        }
        self.heads(&canvas, view, &heads_rows, &heads_columns, split, &faint);
        let strong = tone.ink().with_alpha(0.32);
        if fr > 0 {
            canvas.colour(&area(0.0, split.1 - 1.0, view.0, split.1), &strong);
        }
        if fc > 0 {
            canvas.colour(&area(split.0 - 1.0, 0.0, split.0, view.1), &strong);
        }
    }
}

impl Reader for Sheets {
    fn widget(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }

    fn can(&self) -> Can {
        let here = self.table.borrow().is_some();
        let typing = self.editing.borrow().is_some() || self.says.first_child().is_some_and(|t| t.has_focus()) && self.may_change();
        Can { find: here, zoom: here, save: self.may_change(), print: here && self.sheet().is_none_or(|s| s.body().done), type_in: typing }
    }

    fn print(&self) {
        if let (Some(me), Some(frame)) = (self.me().upgrade(), self.frame.upgrade()) {
            me.to_printer(&frame);
        }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.sort.clone().upcast()]
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        let Some(Table::Text(t)) = &*self.table.borrow() else { return None };
        let (menu, actions) = (gio::Menu::new(), gio::SimpleActionGroup::new());
        let add = |menu: &gio::Menu, label: &str, name: &str, run: Box<dyn Fn(&Rc<Self>)>| {
            menu.append(Some(label), Some(&format!("read.{name}")));
            let action = gio::SimpleAction::new(name, None);
            let me = self.me();
            action.connect_activate(move |_, _| if let Some(s) = me.upgrade() { run(&s) });
            actions.add_action(&action);
        };
        menu.append(Some(t!("First row has the names")), Some("read.headed"));
        // The menu is made anew each time it opens, so that the mark is true.
        let headed = gio::SimpleAction::new_stateful("headed", None, &self.headed.get().to_variant());
        let me = self.me();
        headed.connect_activate(move |_, _| if let Some(s) = me.upgrade() { s.turn_head() });
        actions.add_action(&headed);
        add(&menu, t!("Show as text"), "source", Box::new(|s| if let Some(frame) = s.frame.upgrade() {
            // With changes that are not saved the window asks first.
            if s.unsaved() { frame.ask_to_leave(|f| f.show_as(crate::viewer::text::make)) } else { frame.show_as(crate::viewer::text::make) }
        }));
        let marks = gio::Menu::new();
        let now = t.try_read().map_or(b',', |t| t.mark);
        for (label, name, mark) in [(t!("Commas"), "commas", b','), (t!("Semicolons"), "semicolons", b';'), (t!("Tabs"), "tabs", b'\t'), (t!("Bars"), "bars", b'|')] {
            if mark != now {
                add(&marks, label, name, Box::new(move |s| s.split_at(mark)));
            }
        }
        menu.append_submenu(Some(t!("Split at")), &marks);
        Some((menu, actions))
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        if is_text(&self.path.borrow()) { vec![] } else { super::elsewhere() }
    }

    fn facts(&self) -> String {
        let sums = self.sums.borrow().0.clone();
        if !sums.is_empty() {
            return sums;
        }
        let (tall, wide) = self.used();
        let size = format!("{}, {}", tn!("{n} row", "{n} rows", n = tall), tn!("{n} column", "{n} columns", n = wide));
        match &*self.table.borrow() {
            Some(table @ (Table::Grid(_) | Table::Far(_))) => {
                let done = match table { Table::Far(rows) => rows.done(), _ => self.sheet().is_none_or(|s| s.body().done) };
                if done { t!("{size} · for viewing only", size) } else { t!("{size} so far…", size) }
            }
            Some(Table::Text(t)) => {
                let t = t.read().unwrap_or_else(|e| e.into_inner());
                let mark = match t.mark { b'\t' => t!("Tabs"), b';' => t!("Semicolons"), b'|' => t!("Bars"), _ => t!("Commas") };
                format!("{size} · {mark} · {}", t.coding.name())
            }
            None => String::new(),
        }
    }

    fn zoom(&self, how: Zoom) {
        let now = self.zoom.get();
        self.zoom_to(match how { Zoom::In => now * 1.15, Zoom::Out => now / 1.15, Zoom::Reset => 1.0 }, (0.0, 0.0));
    }

    fn find(&self, words: &str, step: i32) {
        let (Some(frame), Some(me)) = (self.frame.upgrade(), self.me().upgrade()) else { return };
        if self.looking.borrow().0 == words && !words.is_empty() {
            let count = self.found.borrow().len();
            if count > 0 {
                self.found_now.set((self.found_now.get() as i64 + step as i64).rem_euclid(count as i64) as usize);
                me.show_match();
            }
            return frame.found(if count == 0 { 0 } else { self.found_now.get() + 1 }, count);
        }
        let stop = Cancel::default();
        std::mem::replace(&mut *self.looking.borrow_mut(), (words.to_owned(), stop.clone())).1.cancel();
        if words.is_empty() {
            self.found.borrow_mut().clear();
            self.plane.queue_draw();
            return frame.found(0, 0);
        }
        let Some(table) = self.table.borrow().clone() else { return };
        let words = words.to_lowercase();
        let from = (self.now.get(), self.real(self.cursor.get().0), self.cursor.get().1);
        glib::spawn_future_local(async move {
            let work = stop.clone();
            // The first one is shown while the rest of a long table is still being looked through.
            let (send, first) = async_channel::bounded(1);
            glib::spawn_future_local(glib::clone!(#[weak] me, #[strong] stop, async move {
                if let Ok(first) = first.recv().await && !stop.is_cancelled() {
                    me.found.replace(vec![first]);
                    me.found_now.set(0);
                    me.show_match();
                }
            }));
            let found = gio::spawn_blocking(move || {
                let count = match &table { Table::Grid(g) => g.sheets().len(), _ => 1 };
                let mut out = vec![];
                for sheet in 0..count {
                    if matches!(&table, Table::Grid(g) if g.sheets()[sheet].hidden) {
                        continue;
                    }
                    let all = Range { top: 0, left: 0, bottom: match &table { Table::Grid(g) => g.sheets()[sheet].body().tall(), Table::Text(t) => t.read().unwrap_or_else(|e| e.into_inner()).tall() as u32, Table::Far(rows) => rows.tall() }.saturating_sub(1), right: grid::MOST_COLUMNS };
                    let job = Job { table: table.clone(), sheet, order: None, head: 0, range: all, empty: false };
                    job.each(&work, |row, column, text, _| if out.len() < MOST_FOUND && text().to_lowercase().contains(&words) {
                        if (sheet, row, column) >= from {
                            _ = send.try_send((sheet, row, column));
                        }
                        out.push((sheet, row, column));
                    });
                }
                out
            });
            let Ok(found) = found.await else { return };
            if stop.is_cancelled() {
                return;
            }
            let count = found.len();
            let first = found.partition_point(|f| *f < from);
            me.found_now.set(if first < count { first } else { 0 });
            me.found.replace(found);
            me.show_match();
            me.plane.queue_draw();
            if let Some(frame) = me.frame.upgrade() {
                frame.found(if count == 0 { 0 } else { me.found_now.get() + 1 }, count);
            }
        });
    }

    fn unsaved(&self) -> bool {
        match &*self.table.borrow() {
            Some(Table::Text(t)) => t.try_read().is_ok_and(|t| t.is_changed()),
            _ => false,
        }
    }

    fn save(&self, done: Done) {
        let Some(me) = self.me().upgrade() else { return done(false) };
        glib::spawn_future_local(async move { done(me.write_file(false).await) });
    }

    fn save_to(&self, to: PathBuf, done: Done) -> Option<Done> {
        let Some(Table::Text(t)) = self.table.borrow().clone() else { return Some(done) };
        let Some(me) = self.me().upgrade() else { return Some(done) };
        me.end_edit(true);
        glib::spawn_future_local(async move {
            let saved = gio::spawn_blocking(move || {
                let bytes = t.read().unwrap_or_else(|e| e.into_inner()).bytes()?;
                obsidra_core::text::save(&to, &bytes, None, &|| Ok(())).map_err(|e| match e { Refused::Failed(e) => e, Refused::Changed => std::io::Error::other(t!("The file changed meanwhile.")) })
            }).await;
            let why = match saved { Ok(Ok(_)) => return done(true), Ok(Err(e)) => ops::explain(&e), Err(_) => t!("Something went wrong.").into() };
            if let Some(frame) = me.frame.upgrade() {
                frame.toast(&t!("The copy was not saved. {why}", why));
            }
            done(false);
        });
        None
    }

    fn changed(&self) {
        let Some(me) = self.me().upgrade() else { return };
        // Our own saving, or changes here that must not get lost: saving asks what to do then.
        let keep = match &*self.table.borrow() { Some(Table::Text(t)) => t.try_read().map_or(true, |t| t.is_changed() || t.is_current()), _ => false };
        if !keep {
            me.load();
        }
    }

    fn renamed(&self, _: &std::path::Path) {
        if let Some(frame) = self.frame.upgrade() {
            self.path.replace(frame.path());
            if let Some(Table::Text(t)) = &*self.table.borrow() {
                t.write().unwrap_or_else(|e| e.into_inner()).set_path(&frame.path());
            }
        }
    }

    fn leave(&self) {
        self.stop.borrow().cancel();
        self.sums.borrow().1.cancel();
        self.looking.borrow().1.cancel();
        self.reset();
        self.table.take();
    }
}

/// The first cells of a table as a small sheet, for its thumbnail.
pub fn first_cells(path: &std::path::Path, px: i32) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    // The beginning is enough, however long the table is.
    let (stop, made) = (Cancel::default(), RefCell::new(None));
    let _ = grid::read(path, &stop, &Tell { ready: &|g| _ = made.replace(Some(g)), grown: &|| stop.cancel() });
    let grid: Arc<Grid> = made.into_inner()?;
    let sheets = grid.sheets();
    let sheet = sheets.iter().find(|s| !s.hidden && s.body().tall() > 0)?;
    let body = sheet.body();
    let (w, h) = (px as f64, (px as f64 * 0.75).round());
    let scale = px as f64 / 420.0;
    crate::thumbs::draw::paint(w as i32, h as i32, |cr| {
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.paint();
        cr.scale(scale, scale);
        let (wide, high) = (w / scale, h / scale);
        let layout = pangocairo::functions::create_layout(cr);
        let set = |c: doc::Rgb| cr.set_source_rgb(c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0);
        let mut y = 0.0;
        for row in (0..200).filter(|r| body.find_row(*r).is_none_or(|i| !body.rows[i].hidden)) {
            if y > high {
                break;
            }
            let tall = body.find_row(row).map(|i| body.rows[i].height as f64).filter(|h| *h > 0.0).unwrap_or(body.height as f64).clamp(6.0, 120.0);
            let mut x = 0.0;
            for column in 0..60 {
                let about = body.column(column);
                if about.is_some_and(|c| c.hidden) {
                    continue;
                }
                let width = about.and_then(|c| c.width).unwrap_or(body.width) as f64;
                let cell = body.get(row, column);
                let style = cell.map(|c| grid.style(c.style));
                cr.rectangle(x, y, width, tall);
                if let Some(fill) = style.and_then(|s| s.fill) {
                    set(fill);
                    let _ = cr.fill_preserve();
                }
                set([222, 226, 228]);
                cr.set_line_width(0.6);
                let _ = cr.stroke();
                if let Some(cell) = cell {
                    let (written, style) = (grid.write(&cell), grid.style(cell.style));
                    let mut look = pango::FontDescription::from_string(&style.look.font);
                    look.set_absolute_size(style.look.size.min(tall as f32) as f64 * pango::SCALE as f64);
                    if style.look.bold {
                        look.set_weight(pango::Weight::Bold);
                    }
                    layout.set_font_description(Some(&look));
                    layout.set_text(&written.text.chars().take(80).collect::<String>());
                    let (tw, th) = (layout.size().0 as f64 / pango::SCALE as f64, layout.size().1 as f64 / pango::SCALE as f64);
                    let right = matches!(cell.value(), Value::Number(_)) && tw < width;
                    let _ = cr.save();
                    // Words run on over empty cells, as in the table itself.
                    let free = if body.get(row, column + 1).is_some_and(|c| !matches!(c.value(), Value::Empty)) { width } else { wide - x };
                    cr.rectangle(x, y, free, tall);
                    cr.clip();
                    set(style.look.colour.unwrap_or([24, 28, 30]));
                    cr.move_to(if right { x + width - tw - 2.0 } else { x + 2.0 }, y + (tall - th) / 2.0);
                    pangocairo::functions::show_layout(cr, &layout);
                    let _ = cr.restore();
                }
                x += width;
                if x > wide {
                    break;
                }
            }
            y += tall;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_of_a_sheet() {
        let axis = Axis { ends: vec![10.0, 20.0, 50.0], usual: 10.0, count: 6 };
        assert_eq!(split(&axis, 0, 6, 25.0), [(0, 2), (2, 3), (3, 5), (5, 6)]);
        assert_eq!(split(&axis, 1, 2, 1.0), [(1, 2)]);
    }
}
