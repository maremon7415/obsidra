//! Slides: small ones down the side, one large, its notes below, and the whole screen for showing them.

use obsidra_core::t;
use super::draw::{Area, Canvas, named};
use super::gallery::Gallery;
use super::pages::{Spot, Spots, marks, open_link, paint, print};
use super::plane::{Plane, Scene};
use super::setter::{Flow, Item, Page, Paint, Setter, Tone};
use crate::ui;
use crate::viewer::{Can, Frame, Reader, Zoom};
use adw::prelude::*;
use gtk::{gdk, gio, glib, gsk};
use obsidra_core::doc::{self, Deck, Doc, Fill, LINE, Slide};
use obsidra_core::{Cancel, Entry};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

/// Around a small slide, and the room for its number.
const PAD: f64 = 12.0;
const NUMBER: f64 = 26.0;

/// The deck with its text shared out, as the setter wants it.
struct Stack {
    doc: Arc<Doc>,
    slides: Vec<Slide>,
    width: f32,
    height: f32,
    homes: Vec<u32>,
}

impl Stack {
    fn new(mut deck: Deck) -> Self {
        Stack { doc: Arc::new(std::mem::take(&mut deck.doc)), slides: deck.slides, width: deck.width, height: deck.height, homes: deck.homes }
    }

    fn lay(&self, set: &Setter, i: usize) -> Page {
        let mut flow = Flow::free(set, self.width);
        flow.fills = true;
        let area = Area::new(0.0, 0.0, self.width, self.height);
        if let Some(slide) = self.slides.get(i) {
            match &slide.back {
                Fill::None => {}
                fill => {
                    let shape = doc::Shape { w: self.width, h: self.height, fill: fill.clone(), ..Default::default() };
                    flow.items.push(Item::Shape(area, Arc::new(shape)));
                }
            }
            for shape in &slide.shapes {
                flow.shape(shape, Area::new(shape.x, shape.y, shape.w, shape.h));
            }
        }
        Page { width: self.width, height: self.height, items: flow.items, next: None }
    }
}

/// Which slide each of the two views is on, shared with the show.
pub struct Slides {
    me: OnceCell<Weak<Self>>,
    /// None in a quick look, where the file is only shown.
    frame: Weak<Frame>,
    file: RefCell<PathBuf>,
    outer: gtk::Box,
    banner: adw::Banner,
    stage: gtk::Stack,
    split: adw::OverlaySplitView,
    small: Plane,
    large: Plane,
    aside: gtk::ToggleButton,
    play: gtk::Button,
    notes: gtk::TextView,
    noted: gtk::Revealer,
    talk: gtk::ToggleButton,
    deck: RefCell<Option<Rc<Stack>>>,
    set: RefCell<Option<Rc<Setter>>>,
    gallery: RefCell<Option<Rc<Gallery>>>,
    laid: RefCell<HashMap<usize, (Rc<Page>, Option<gsk::RenderNode>)>>,
    now: Cell<usize>,
    /// None fits the slide into its room.
    zoom: Cell<Option<f64>>,
    selected: Cell<Option<(Spot, Spot)>>,
    grip: Cell<bool>,
    matches: RefCell<Vec<Spots>>,
    match_now: Cell<usize>,
    looking: RefCell<(String, Cancel)>,
    show: RefCell<Option<Rc<Show>>>,
}

pub fn make(frame: &Rc<Frame>, _: &Arc<Entry>) -> Rc<dyn Reader> {
    Slides::new(Rc::downgrade(frame), frame.path())
}

/// The side column, as a scene of its own.
struct Strip(Weak<Slides>);

impl Slides {
    pub fn new(frame: Weak<Frame>, path: PathBuf) -> Rc<Self> {
        let (small, large) = (Plane::new(), Plane::new());
        small.add_css_class("slide-strip");
        small.update_property(&[gtk::accessible::Property::Label(t!("All slides"))]);
        large.add_css_class("paper-ground");
        large.update_property(&[gtk::accessible::Property::Label(t!("Slide"))]);
        let side = gtk::ScrolledWindow::builder().child(&small).hscrollbar_policy(gtk::PolicyType::Never).css_classes(["headings"]).build();
        let notes = gtk::TextView::builder().editable(false).cursor_visible(false).wrap_mode(gtk::WrapMode::WordChar).left_margin(18).right_margin(18).top_margin(12).bottom_margin(12).css_classes(["slide-notes"]).build();
        notes.update_property(&[gtk::accessible::Property::Label(t!("Notes"))]);
        let noted = gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideUp).child(&gtk::ScrolledWindow::builder().child(&notes).min_content_height(110).max_content_height(180).propagate_natural_height(true).build()).build();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&gtk::ScrolledWindow::builder().child(&large).vexpand(true).build());
        page.append(&noted);
        let split = adw::OverlaySplitView::builder().sidebar(&side).content(&page).min_sidebar_width(170.0).max_sidebar_width(240.0).sidebar_width_fraction(0.2).build();
        let stage = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vexpand(true).build();
        stage.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("empty"));
        stage.add_named(&gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).build(), Some("wait"));
        stage.add_named(&split, Some("slides"));
        let banner = adw::Banner::new("");
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.append(&banner);
        outer.append(&stage);
        let toggle = |icon: &str, name: &str| {
            let b = gtk::ToggleButton::builder().focus_on_click(false).icon_name(icon).tooltip_text(name).css_classes(["flat"]).valign(gtk::Align::Center).build();
            b.update_property(&[gtk::accessible::Property::Label(name)]);
            b
        };
        let play = gtk::Button::builder().icon_name("view-fullscreen-symbolic").tooltip_text(t!("Show from this slide on (Shift+F5)")).css_classes(["flat"]).valign(gtk::Align::Center).build();
        play.update_property(&[gtk::accessible::Property::Label(t!("Show the slides"))]);
        let slides = Rc::new(Slides {
            me: OnceCell::new(),
            frame,
            file: path.into(),
            outer,
            banner,
            stage,
            split,
            small,
            large,
            aside: toggle("sidebar-show-symbolic", t!("All slides (F9)")),
            play,
            notes,
            noted,
            talk: toggle("text-x-generic-symbolic", t!("Notes")),
            deck: RefCell::default(),
            set: RefCell::default(),
            gallery: RefCell::default(),
            laid: RefCell::default(),
            now: Cell::default(),
            zoom: Cell::default(),
            selected: Cell::default(),
            grip: Cell::default(),
            matches: RefCell::default(),
            match_now: Cell::default(),
            looking: RefCell::default(),
            show: RefCell::default(),
        });
        let _ = slides.me.set(Rc::downgrade(&slides));
        let scene: Weak<dyn Scene> = Rc::downgrade(&slides) as _;
        slides.large.set_scene(scene);
        slides.connect();
        slides.load();
        slides
    }

    fn me(&self) -> Weak<Self> {
        self.me.get().cloned().unwrap_or_default()
    }

    fn load(self: &Rc<Self>) {
        match self.frame.upgrade() {
            Some(frame) => _ = self.file.replace(frame.path()),
            None => self.split.set_show_sidebar(false),
        }
        let path = self.file.borrow().clone();
        glib::timeout_add_local_once(Duration::from_millis(250), glib::clone!(#[weak(rename_to = s)] self, move || if s.deck.borrow().is_none() {
            s.stage.set_visible_child_name("wait");
        }));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = s)] self, async move {
            let read = gio::spawn_blocking(move || doc::read_deck(&path).map(Stack::new)).await.unwrap_or(Err(doc::Trouble::Damaged));
            let frame = s.frame.upgrade();
            match read {
                Ok(deck) => {
                    let first = s.deck.borrow().is_none();
                    s.banner.set_title(deck.doc.trouble.unwrap_or_default());
                    s.banner.set_revealed(deck.doc.trouble.is_some());
                    let me = s.me();
                    s.gallery.replace(Some(Gallery::new(deck.doc.clone(), move || if let Some(s) = me.upgrade() { s.redraw() })));
                    s.set.replace(Some(Rc::new(Setter::new(deck.doc.clone(), Tone::Paper, None))));
                    s.laid.borrow_mut().clear();
                    s.matches.borrow_mut().clear();
                    s.selected.set(None);
                    s.talk.set_visible(deck.slides.iter().any(|s| !s.notes.is_empty()));
                    let now = s.now.get().min(deck.slides.len() - 1);
                    s.deck.replace(Some(Rc::new(deck)));
                    s.stage.set_visible_child_name("slides");
                    s.go(now);
                    if first && frame.is_some() {
                        s.large.grab_focus();
                    }
                }
                Err(_) if s.deck.borrow().is_some() => {}
                Err(why) => super::fail(frame, &s.stage, t!("These slides can’t be shown"), why),
            }
        }));
    }

    fn redraw(&self) {
        self.small.queue_draw();
        self.large.queue_draw();
        if let Some(show) = &*self.show.borrow() {
            show.plane.queue_draw();
        }
    }

    fn count(&self) -> usize {
        self.deck.borrow().as_ref().map_or(0, |d| d.slides.len())
    }

    fn page(&self, i: usize) -> Option<Rc<Page>> {
        if let Some((page, _)) = self.laid.borrow().get(&i) {
            return Some(page.clone());
        }
        let (deck, set) = (self.deck.borrow().clone()?, self.set.borrow().clone()?);
        let page = Rc::new(deck.lay(&set, i));
        let mut laid = self.laid.borrow_mut();
        // Those that are far away go; laying one out takes a moment only.
        if laid.len() >= 60 {
            let mut far: Vec<usize> = laid.keys().copied().collect();
            far.sort_unstable_by_key(|k| std::cmp::Reverse(k.abs_diff(i)));
            far.iter().take(20).for_each(|k| _ = laid.remove(k));
        }
        laid.insert(i, (page.clone(), None));
        Some(page)
    }

    /// Draws a slide at the origin in its own size.
    fn paint(&self, i: usize, snapshot: &gtk::Snapshot, marked: Option<Paint>) {
        let (Some(page), Some(gallery)) = (self.page(i), self.gallery.borrow().clone()) else { return };
        let find = |id| gallery.find(id);
        let area = Area::new(0.0, 0.0, page.width, page.height);
        if let Some(marked) = marked {
            let canvas = Canvas::Screen(snapshot, &find);
            canvas.clip(&area);
            canvas.colour(&area, &gdk::RGBA::WHITE);
            page.draw(&canvas, Tone::Paper, marked);
            return canvas.unclip();
        }
        if let Some(node) = self.laid.borrow().get(&i).and_then(|l| l.1.as_ref()) {
            return snapshot.append_node(node);
        }
        let own = gtk::Snapshot::new();
        let canvas = Canvas::Screen(&own, &find);
        canvas.clip(&area);
        canvas.colour(&area, &gdk::RGBA::WHITE);
        page.draw(&canvas, Tone::Paper, &|_| vec![]);
        canvas.unclip();
        let Some(node) = own.to_node() else { return };
        snapshot.append_node(&node);
        if let Some(laid) = self.laid.borrow_mut().get_mut(&i).filter(|_| !gallery.waiting()) {
            laid.1 = Some(node);
        }
    }

    fn go(&self, i: usize) {
        let Some(deck) = self.deck.borrow().clone() else { return };
        let i = i.min(deck.slides.len().saturating_sub(1));
        if self.now.replace(i) != i {
            self.selected.set(None);
            self.large.go(0.0, 0.0);
        }
        let mut words = vec![];
        doc::each_para(&deck.slides[i].notes, &deck.doc.paras, &mut |p| if let Some(p) = deck.doc.paras.get(p as usize) { words.push(p.plain(0, p.text.len()).replace(LINE, "\n")) }, 0);
        let words = words.join("\n");
        self.notes.buffer().set_text(words.trim());
        self.noted.set_reveal_child(self.talk.is_active() && !words.trim().is_empty());
        let (top, tall) = (self.strip_step() * i as f64, self.strip_step());
        let (at, view) = (self.small.at().1, self.small.view().1);
        if top < at {
            self.small.go(0.0, top);
        } else if top + tall + PAD > at + view {
            self.small.go(0.0, top + tall + PAD - view);
        }
        self.redraw();
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    pub fn by(&self, by: i64) {
        self.go((self.now.get() as i64 + by).max(0) as usize);
    }

    /// Height of a small slide with the gap below it.
    fn strip_step(&self) -> f64 {
        let deck = self.deck.borrow();
        let Some(deck) = &*deck else { return 1.0 };
        ((self.small.view().0 - PAD * 2.0 - NUMBER).max(40.0) * (deck.height / deck.width) as f64 + PAD).round()
    }

    /// Pixels for a point, and where the slide's corner is.
    fn stand(&self, view: (f64, f64)) -> (f64, f64, f64) {
        let deck = self.deck.borrow();
        let Some(deck) = &*deck else { return (1.0, 0.0, 0.0) };
        let (w, h) = (deck.width as f64, deck.height as f64);
        let scale = self.zoom.get().map_or(((view.0 - 48.0) / w).min((view.1 - 48.0) / h).max(0.05), |z| z * 96.0 / 72.0);
        let at = self.large.at();
        (scale, ((view.0 - w * scale) / 2.0).max(24.0) - at.0, ((view.1 - h * scale) / 2.0).max(24.0) - at.1)
    }

    fn on_slide(&self, x: f64, y: f64) -> (f32, f32) {
        let (scale, left, top) = self.stand(self.large.view());
        (((x - left) / scale) as f32, ((y - top) / scale) as f32)
    }

    fn zoom_to(&self, zoom: Option<f64>, at: (f64, f64)) {
        let (px, py) = self.on_slide(at.0, at.1);
        self.zoom.set(zoom.map(|z| z.clamp(0.1, 8.0)));
        let (scale, left, top) = self.stand(self.large.view());
        let now = self.large.at();
        self.large.go(now.0 + left + px as f64 * scale - at.0, now.1 + top + py as f64 * scale - at.1);
        self.large.queue_draw();
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn link_at(&self, x: f64, y: f64) -> Option<Arc<str>> {
        let (page, (px, py)) = (self.page(self.now.get())?, self.on_slide(x, y));
        link_on(&page, self.deck.borrow().as_ref()?, px, py)
    }

    fn range(&self) -> Option<(Spot, Spot)> {
        self.selected.get().map(|(a, b)| if a <= b { (a, b) } else { (b, a) }).filter(|(a, b)| a != b)
    }

    fn copy(&self) {
        let deck = self.deck.borrow();
        if let (Some(deck), Some((a, b))) = (&*deck, self.range()) {
            self.large.clipboard().set_text(&deck.doc.copy(a, b));
        }
    }

    /// All text of the slide, which stands together in the document.
    fn select_all(&self) {
        let deck = self.deck.borrow();
        let Some(deck) = &*deck else { return };
        let mine = |h: &u32| *h == self.now.get() as u32;
        if let (Some(a), Some(b)) = (deck.homes.iter().position(mine), deck.homes.iter().rposition(mine)) {
            self.selected.set(Some(((a as u32, 0), (b as u32, deck.doc.paras[b].text.len() as u32))));
            self.large.queue_draw();
        }
    }

    /// A link to a slide, or out of the file.
    fn follow(&self, link: &str) {
        if let Some(to) = jump(link, self.now.get(), self.count()) {
            return self.go(to);
        }
        if let Some(frame) = self.frame.upgrade() {
            open_link(&frame, link);
        }
    }

    fn connect(self: &Rc<Self>) {
        let strip: Rc<Strip> = Rc::new(Strip(Rc::downgrade(self)));
        let scene: Weak<dyn Scene> = Rc::downgrade(&strip) as _;
        self.small.set_scene(scene);
        // It lives as long as its plane.
        self.small.connect_destroy(move |_| _ = &strip);
        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(#[weak(rename_to = s)] self, move |_, times, _, y| {
            let i = ((y + s.small.at().1 - PAD / 2.0) / s.strip_step()).max(0.0) as usize;
            if i < s.count() {
                s.go(i);
                s.small.grab_focus();
                if times == 2 {
                    s.start(i);
                }
            }
        }));
        self.small.add_controller(click);
        for plane in [&self.small, &self.large] {
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(#[weak(rename_to = s)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, state| {
                let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
                match key.to_lower() {
                    gdk::Key::c if ctrl => s.copy(),
                    gdk::Key::a if ctrl => s.select_all(),
                    gdk::Key::F5 => s.start(if state.contains(gdk::ModifierType::SHIFT_MASK) { s.now.get() } else { 0 }),
                    _ if ctrl || state.contains(gdk::ModifierType::ALT_MASK) => return glib::Propagation::Proceed,
                    gdk::Key::Down | gdk::Key::Right | gdk::Key::Page_Down | gdk::Key::space => s.by(1),
                    gdk::Key::Up | gdk::Key::Left | gdk::Key::Page_Up | gdk::Key::BackSpace => s.by(-1),
                    gdk::Key::F9 => s.aside.set_active(!s.aside.is_active()),
                    gdk::Key::Home => s.go(0),
                    gdk::Key::End => s.go(usize::MAX),
                    gdk::Key::Return => s.start(s.now.get()),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }));
            plane.add_controller(keys);
        }
        let large = &self.large;
        large.on_zoom(glib::clone!(#[weak(rename_to = s)] self, move |by, at| s.zoom_to(Some(s.stand(s.large.view()).0 * 0.75 * by), at)));
        // The wheel turns to the next slide where there is nothing left to scroll.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let gone = Cell::new(0.0);
        wheel.connect_scroll(glib::clone!(#[weak(rename_to = s)] self, #[upgrade_or] glib::Propagation::Proceed, move |w, _, dy| {
            let room = s.large.vadjustment().is_some_and(|a| if dy > 0.0 { a.value() + a.page_size() < a.upper() - 1.0 } else { a.value() > 1.0 });
            if room || w.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            let sum = gone.get() + dy;
            gone.set(if sum.abs() >= 1.0 { 0.0 } else { sum });
            if sum.abs() >= 1.0 {
                s.by(sum.signum() as i64);
            }
            glib::Propagation::Stop
        }));
        large.add_controller(wheel);
        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(#[weak(rename_to = s)] self, move |g, times, x, y| {
            s.large.grab_focus();
            let (px, py) = s.on_slide(x, y);
            let Some((para, byte, _)) = s.page(s.now.get()).and_then(|p| p.text_at(px, py)) else { return };
            let more = g.current_event_state().contains(gdk::ModifierType::SHIFT_MASK);
            let spot = (para, byte);
            s.selected.set(Some(match (times, s.selected.get()) {
                (1, Some((a, _))) if more => (a, spot),
                (1, _) => (spot, spot),
                _ => {
                    let deck = s.deck.borrow();
                    let Some(text) = deck.as_ref().map(|d| &d.doc.paras[para as usize].text) else { return };
                    let word = |c: char| c.is_alphanumeric() || c == '_';
                    let byte = byte as usize;
                    if times == 2 { ((para, text[..byte].rfind(|c| !word(c)).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8)) as u32), (para, text[byte..].find(|c| !word(c)).map_or(text.len(), |i| i + byte) as u32)) } else { ((para, 0), (para, text.len() as u32)) }
                }
            }));
            s.grip.set(times == 1);
            s.large.queue_draw();
        }));
        click.connect_released(glib::clone!(#[weak(rename_to = s)] self, move |_, times, x, y| {
            s.grip.set(false);
            if times == 1 && s.range().is_none() && let Some(link) = s.link_at(x, y) {
                s.follow(&link);
            }
        }));
        large.add_controller(click);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = s)] self, move |_, x, y| {
            let (px, py) = s.on_slide(x, y);
            let on = s.page(s.now.get()).and_then(|p| p.text_at(px, py));
            if s.grip.get() && let (Some((para, byte, _)), Some((a, _))) = (on, s.selected.get()) {
                s.selected.set(Some((a, (para, byte))));
                s.large.queue_draw();
            }
            s.large.set_cursor_from_name(Some(if s.link_at(x, y).is_some() { "pointer" } else if on.is_some_and(|o| o.2.is_some()) { "text" } else { "default" }));
        }));
        large.add_controller(motion);
        ui::on_context(large, glib::clone!(#[weak(rename_to = s)] self, move |at| {
            let me = s.me();
            let act = move |run: fn(&Rc<Self>)| -> Box<dyn Fn()> {
                let me = me.clone();
                Box::new(move || if let Some(s) = me.upgrade() { run(&s) })
            };
            let mut items = vec![];
            if s.range().is_some() {
                items.push((t!("Copy"), act(|s| s.copy())));
            }
            items.push((t!("Select the text of this slide"), act(|s| s.select_all())));
            items.push(ui::gap());
            items.push((t!("Show from this slide on"), act(|s| s.start(s.now.get()))));
            ui::popup(&s.large, at, items);
        }));
        self.split.bind_property("show-sidebar", &self.aside, "active").sync_create().bidirectional().build();
        self.play.connect_clicked(glib::clone!(#[weak(rename_to = s)] self, move |_| s.start(s.now.get())));
        adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak(rename_to = s)] self, move |_| s.redraw()));
        self.talk.set_active(true);
        self.talk.connect_toggled(glib::clone!(#[weak(rename_to = s)] self, move |_| s.go(s.now.get())));
    }

    /// Shows the slides on the whole screen.
    fn start(self: &Rc<Self>, i: usize) {
        let Some(frame) = self.frame.upgrade() else { return };
        self.go(i);
        self.selected.set(None);
        let plane = Plane::new();
        plane.add_css_class("slide-show");
        plane.update_property(&[gtk::accessible::Property::Label(t!("Slide show"))]);
        let Some(app) = frame.window.application() else { return };
        let window = gtk::Window::builder().title(t!("Slide show")).application(&app).transient_for(&frame.window).child(&plane).css_classes(["slide-show"]).decorated(false).build();
        let show = Rc::new(Show { of: Rc::downgrade(self), window: window.clone(), plane: plane.clone(), at: Cell::new(i), black: Cell::default(), end: Cell::default(), typed: Cell::default(), hide: RefCell::default(), pointer: Cell::default() });
        let scene: Weak<dyn Scene> = Rc::downgrade(&show) as _;
        plane.set_scene(scene);
        show.connect();
        self.show.replace(Some(show));
        // Not when it is destroyed: the show holds the window, and only this lets go of the show.
        window.connect_close_request(glib::clone!(#[weak(rename_to = s)] self, #[upgrade_or] glib::Propagation::Proceed, move |_| {
            if let Some(show) = s.show.take() {
                s.go(show.at.get());
                if let Some(timer) = show.hide.take() {
                    timer.remove();
                }
            }
            if let Some(frame) = s.frame.upgrade() {
                frame.stay_awake(false);
            }
            glib::Propagation::Proceed
        }));
        window.fullscreen();
        window.present();
        plane.grab_focus();
        frame.stay_awake(true);
    }

    fn show_match(&self) {
        let at = self.matches.borrow().get(self.match_now.get()).copied();
        let home = at.and_then(|m| self.deck.borrow().as_ref()?.homes.get(m.0 as usize).copied());
        if let Some(home) = home {
            self.go(home as usize);
        }
    }
}

/// The slide that a link leads to; None when it leads elsewhere.
fn jump(link: &str, now: usize, count: usize) -> Option<usize> {
    let name = link.strip_prefix('#')?;
    Some(match name {
        "next" => now + 1,
        "previous" => now.saturating_sub(1),
        "first" => 0,
        "last" => count.saturating_sub(1),
        _ => name.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<usize>().ok()?.checked_sub(1)?,
    }.min(count.saturating_sub(1)))
}

fn link_on(page: &Page, deck: &Stack, x: f32, y: f32) -> Option<Arc<str>> {
    let letters = page.text_at(x, y).and_then(|(para, _, on)| deck.doc.paras.get(para as usize)?.look_at(on? as usize).link.clone());
    letters.or_else(|| page.items.iter().rev().find_map(|i| match i { Item::Link(a, link) if a.has(x, y) => Some(link.clone()), _ => None }))
}

impl Scene for Slides {
    fn size(&self, view: (f64, f64)) -> (f64, f64) {
        let deck = self.deck.borrow();
        match (&*deck, self.zoom.get()) {
            (Some(d), Some(_)) => {
                let scale = self.stand(view).0;
                (d.width as f64 * scale + 48.0, d.height as f64 * scale + 48.0)
            }
            _ => (0.0, 0.0),
        }
    }

    fn draw(&self, snapshot: &gtk::Snapshot, _: (f64, f64), view: (f64, f64)) {
        let Some(deck) = self.deck.borrow().clone() else { return };
        let (scale, left, top) = self.stand(view);
        let i = self.now.get();
        snapshot.save();
        snapshot.translate(&gtk::graphene::Point::new(left.round() as f32, top.round() as f32));
        shadow(snapshot, (deck.width as f64 * scale) as f32, (deck.height as f64 * scale) as f32, 12.0, 0.28);
        snapshot.scale(scale as f32, scale as f32);
        let marked = self.range().is_some() || !self.matches.borrow().is_empty();
        let accent = self.large.color();
        let paint = |para: u32| marks(para, &self.matches.borrow(), self.match_now.get(), self.range(), accent);
        self.paint(i, snapshot, marked.then_some(&paint));
        snapshot.restore();
    }
}

/// A soft shadow around a sheet at the origin.
fn shadow(snapshot: &gtk::Snapshot, w: f32, h: f32, blur: f32, strength: f32) {
    let area = gsk::RoundedRect::from_rect(gtk::graphene::Rect::new(0.0, 0.0, w, h), 0.0);
    snapshot.append_outset_shadow(&area, &gdk::RGBA::new(0.0, 0.0, 0.0, strength), 0.0, 2.0, 0.0, blur);
}

impl Scene for Strip {
    fn size(&self, view: (f64, f64)) -> (f64, f64) {
        let Some(s) = self.0.upgrade() else { return (0.0, 0.0) };
        (view.0, s.strip_step() * s.count() as f64 + PAD)
    }

    fn draw(&self, snapshot: &gtk::Snapshot, at: (f64, f64), view: (f64, f64)) {
        let Some(s) = self.0.upgrade() else { return };
        let Some(deck) = s.deck.borrow().clone() else { return };
        let step = s.strip_step();
        let scale = ((step - PAD) / deck.height as f64) as f32;
        let (w, h) = (deck.width * scale, deck.height * scale);
        let ink = named(&s.small, "view_fg_color");
        let accent = s.small.color();
        let first = (at.1 / step) as usize;
        for i in first..((at.1 + view.1) / step) as usize + 1 {
            let Some(slide) = deck.slides.get(i) else { break };
            let top = (PAD + step * i as f64 - at.1) as f32;
            let now = i == s.now.get();
            snapshot.save();
            snapshot.translate(&gtk::graphene::Point::new((PAD / 2.0 + NUMBER) as f32, top));
            if now {
                let ring = gsk::RoundedRect::from_rect(gtk::graphene::Rect::new(-3.0, -3.0, w + 6.0, h + 6.0), 5.0);
                snapshot.append_border(&ring, &[3.0; 4], &[accent; 4]);
            } else {
                shadow(snapshot, w, h, 4.0, 0.3);
            }
            let faint = slide.hidden;
            if faint {
                snapshot.push_opacity(0.4);
            }
            snapshot.scale(scale, scale);
            s.paint(i, snapshot, None);
            if faint {
                snapshot.pop();
            }
            snapshot.restore();
            let label = s.small.create_pango_layout(Some(&(i + 1).to_string()));
            let (lw, _) = label.pixel_size();
            snapshot.save();
            snapshot.translate(&gtk::graphene::Point::new((PAD / 2.0 + NUMBER) as f32 - 9.0 - lw as f32, top + 1.0));
            snapshot.append_layout(&label, &ink.with_alpha(if now { 1.0 } else { 0.6 }));
            snapshot.restore();
        }
    }
}

impl Reader for Slides {
    fn widget(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }

    fn can(&self) -> Can {
        let here = self.deck.borrow().is_some();
        Can { find: here, zoom: here, print: here, ..Can::default() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.aside.clone().upcast(), self.talk.clone().upcast(), self.play.clone().upcast()]
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        super::elsewhere()
    }

    fn facts(&self) -> String {
        let deck = self.deck.borrow();
        let Some(deck) = &*deck else { return String::new() };
        let slide = &deck.slides[self.now.get().min(deck.slides.len() - 1)];
        let (page, slides) = (self.now.get() + 1, deck.slides.len());
        if slide.hidden { t!("Slide {page} of {slides} · hidden in the show · for viewing only", page, slides) } else { t!("Slide {page} of {slides} · for viewing only", page, slides) }
    }

    fn picked(&self) -> Option<String> {
        let (a, b) = self.range()?;
        Some(self.deck.borrow().as_ref()?.doc.copy(a, b)).filter(|t| !t.contains('\n'))
    }

    fn zoom(&self, how: Zoom) {
        let (w, h) = self.large.view();
        let now = self.stand((w, h)).0 * 0.75;
        self.zoom_to(match how { Zoom::In => Some(now * 1.15), Zoom::Out => Some(now / 1.15), Zoom::Reset => None }, (w / 2.0, h / 2.0));
    }

    fn find(&self, words: &str, step: i32) {
        let Some(frame) = self.frame.upgrade() else { return };
        if self.looking.borrow().0 == words && !words.is_empty() {
            let count = self.matches.borrow().len();
            if count > 0 {
                self.match_now.set((self.match_now.get() as i64 + step as i64).rem_euclid(count as i64) as usize);
                self.show_match();
            }
            return frame.found(if count == 0 { 0 } else { self.match_now.get() + 1 }, count);
        }
        let stop = Cancel::default();
        std::mem::replace(&mut *self.looking.borrow_mut(), (words.to_owned(), stop.clone())).1.cancel();
        let Some(deck) = self.deck.borrow().clone() else { return };
        // The text of slides is short enough to look through at once.
        let mut found = if words.is_empty() { vec![] } else { deck.doc.find(words, 50_000, &stop) };
        found.retain(|m| deck.homes.get(m.0 as usize).is_some_and(|h| *h != u32::MAX));
        let count = found.len();
        let first = found.partition_point(|m| deck.homes[m.0 as usize] < self.now.get() as u32);
        self.match_now.set(if first < count { first } else { 0 });
        self.matches.replace(found);
        self.show_match();
        self.large.queue_draw();
        frame.found(if count == 0 { 0 } else { self.match_now.get() + 1 }, count);
    }

    fn print(&self) {
        let (Some(deck), Some(frame)) = (self.deck.borrow().clone(), self.frame.upgrade()) else { return };
        let set = Setter::new(deck.doc.clone(), Tone::Paper, None);
        print(&frame, deck.doc.clone(), vec![(deck.width, deck.height); deck.slides.len()], move |i| deck.lay(&set, i));
    }

    fn changed(&self) {
        if let Some(s) = self.me().upgrade() {
            s.load();
        }
    }

    fn leave(&self) {
        let show = self.show.borrow().as_ref().map(|s| s.window.clone());
        if let Some(window) = show {
            window.destroy();
        }
        self.looking.borrow().1.cancel();
        self.laid.borrow_mut().clear();
        self.gallery.take();
        self.set.take();
        self.deck.take();
    }
}

/// The slides on the whole screen.
struct Show {
    of: Weak<Slides>,
    window: gtk::Window,
    plane: Plane,
    at: Cell<usize>,
    /// The screen is dark for a moment, so that people look at the speaker.
    black: Cell<bool>,
    /// Past the last slide.
    end: Cell<bool>,
    /// The number of a slide that is being typed.
    typed: Cell<usize>,
    hide: RefCell<Option<glib::SourceId>>,
    pointer: Cell<(f64, f64)>,
}

impl Show {
    fn step(&self, by: i64) {
        let Some(s) = self.of.upgrade() else { return };
        if self.black.replace(false) {
            return self.plane.queue_draw();
        }
        if self.end.replace(false) {
            if by > 0 {
                return self.window.close();
            }
            return self.plane.queue_draw();
        }
        let deck = s.deck.borrow().clone();
        let Some(deck) = deck else { return };
        let mut i = self.at.get() as i64 + by;
        while deck.slides.get(i.max(0) as usize).is_some_and(|s| s.hidden) && i >= 0 {
            i += by;
        }
        if i >= deck.slides.len() as i64 {
            self.end.set(true);
        } else if i >= 0 {
            self.at.set(i as usize);
        }
        self.plane.queue_draw();
    }

    fn go(&self, i: usize) {
        self.black.set(false);
        self.end.set(false);
        self.at.set(i.min(self.of.upgrade().map_or(1, |s| s.count()).saturating_sub(1)));
        self.plane.queue_draw();
    }

    fn stand(&self, view: (f64, f64), size: (f32, f32)) -> (f64, f64, f64) {
        let scale = (view.0 / size.0 as f64).min(view.1 / size.1 as f64);
        (scale, (view.0 - size.0 as f64 * scale) / 2.0, (view.1 - size.1 as f64 * scale) / 2.0)
    }

    fn link_at(&self, x: f64, y: f64) -> Option<Arc<str>> {
        let s = self.of.upgrade()?;
        let deck = s.deck.borrow().clone()?;
        let (scale, left, top) = self.stand(self.plane.view(), (deck.width, deck.height));
        link_on(&*s.page(self.at.get())?, &deck, ((x - left) / scale) as f32, ((y - top) / scale) as f32)
    }

    fn connect(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = show)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            match key.to_lower() {
                gdk::Key::Escape | gdk::Key::q | gdk::Key::F5 | gdk::Key::F11 => show.window.close(),
                gdk::Key::Return if show.typed.get() > 0 => show.go(show.typed.take() - 1),
                gdk::Key::Right | gdk::Key::Down | gdk::Key::Page_Down | gdk::Key::space | gdk::Key::Return | gdk::Key::n => show.step(1),
                gdk::Key::Left | gdk::Key::Up | gdk::Key::Page_Up | gdk::Key::BackSpace | gdk::Key::p => show.step(-1),
                gdk::Key::Home => show.go(0),
                gdk::Key::End => show.go(usize::MAX),
                gdk::Key::b | gdk::Key::period => {
                    show.black.set(!show.black.get());
                    show.plane.queue_draw();
                }
                k => match k.to_unicode().and_then(|c| c.to_digit(10)) {
                    Some(d) => show.typed.set((show.typed.get() * 10 + d as usize) % 100_000),
                    None => return glib::Propagation::Proceed,
                },
            }
            glib::Propagation::Stop
        }));
        self.plane.add_controller(keys);
        let click = gtk::GestureClick::builder().button(0).build();
        click.connect_released(glib::clone!(#[weak(rename_to = show)] self, move |g, _, x, y| {
            let link = show.link_at(x, y).filter(|_| !show.black.get() && !show.end.get());
            match (g.current_button(), link) {
                (3, _) => show.step(-1),
                (_, Some(link)) => match (jump(&link, show.at.get(), show.of.upgrade().map_or(1, |s| s.count())), show.of.upgrade()) {
                    (Some(to), _) => show.go(to),
                    (None, Some(s)) => {
                        // The question about it needs the window.
                        show.window.close();
                        s.follow(&link);
                    }
                    _ => {}
                },
                _ => show.step(1),
            }
        }));
        self.plane.add_controller(click);
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE);
        wheel.connect_scroll(glib::clone!(#[weak(rename_to = show)] self, #[upgrade_or] glib::Propagation::Stop, move |_, _, dy| {
            show.step(dy.signum() as i64);
            glib::Propagation::Stop
        }));
        self.plane.add_controller(wheel);
        // The pointer hides when it rests.
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = show)] self, move |_, x, y| {
            if show.pointer.replace((x, y)) != (x, y) {
                show.wake(x, y);
            }
        }));
        self.plane.add_controller(motion);
        self.wake(-1.0, -1.0);
    }

    fn wake(self: &Rc<Self>, x: f64, y: f64) {
        self.plane.set_cursor_from_name(Some(if self.link_at(x, y).is_some() { "pointer" } else { "default" }));
        let timer = glib::timeout_add_local_once(Duration::from_millis(1800), glib::clone!(#[weak(rename_to = show)] self, move || {
            show.hide.take();
            show.plane.set_cursor_from_name(Some("none"));
        }));
        if let Some(old) = self.hide.replace(Some(timer)) {
            old.remove();
        }
    }
}

impl Scene for Show {
    fn size(&self, _: (f64, f64)) -> (f64, f64) {
        (0.0, 0.0)
    }

    fn draw(&self, snapshot: &gtk::Snapshot, _: (f64, f64), view: (f64, f64)) {
        let Some(s) = self.of.upgrade() else { return };
        let Some(deck) = s.deck.borrow().clone() else { return };
        snapshot.append_color(&gdk::RGBA::BLACK, &gtk::graphene::Rect::new(0.0, 0.0, view.0 as f32, view.1 as f32));
        if self.black.get() {
            return;
        }
        if self.end.get() {
            let label = self.plane.create_pango_layout(Some(t!("The end. One more step closes the show.")));
            let (w, _) = label.pixel_size();
            snapshot.save();
            snapshot.translate(&gtk::graphene::Point::new((view.0 as f32 - w as f32) / 2.0, 24.0));
            snapshot.append_layout(&label, &gdk::RGBA::new(1.0, 1.0, 1.0, 0.7));
            return snapshot.restore();
        }
        let (scale, left, top) = self.stand(view, (deck.width, deck.height));
        snapshot.save();
        snapshot.translate(&gtk::graphene::Point::new(left as f32, top as f32));
        snapshot.scale(scale as f32, scale as f32);
        s.paint(self.at.get(), snapshot, None);
        snapshot.restore();
    }
}

/// The first slide as a picture, for thumbnails.
pub fn first_slide(path: &std::path::Path, px: i32) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    let deck = Stack::new(doc::read_deck(path).ok()?);
    let page = deck.lay(&Setter::new(deck.doc.clone(), Tone::Paper, None), 0);
    paint(&deck.doc, &page, px)
}

#[cfg(test)]
mod tests {
    #[test]
    fn links_between_slides() {
        let jump = |l| super::jump(l, 3, 9);
        assert_eq!((jump("#next"), jump("#slide2"), jump("#first"), jump("#last"), jump("#99"), jump("http://x"), jump("#slide0")), (Some(4), Some(1), Some(0), Some(8), Some(8), None, None));
    }
}
