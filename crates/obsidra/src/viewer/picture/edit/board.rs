//! The picture while it is changed: cut with handles, drawn on, moved about. Only a small version and what is drawn are
//! on the screen; the file is worked on when it is saved.

use super::marks::{AROUND, Cells, Kind, Mark, Point, around, matrix, straight};
use crate::viewer::picture::canvas::squares;
use crate::viewer::picture::load::Part;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::cairo::Matrix;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::retouch::{Area, Look, Pixels};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Points around the picture, so that its handles can be reached.
const EDGE: f64 = 26.0;
/// How near to a handle counts.
const NEAR: f64 = 12.0;
/// Changes of the same thing within this time are one step.
const SOON: Duration = Duration::from_millis(900);
/// Steps that can be taken back.
const STEPS: usize = 300;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub look: Look,
    pub marks: Vec<Rc<Mark>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Only to look at.
    #[default]
    View,
    Crop,
    Draw,
    Light,
}

pub enum News {
    /// Another part or size is on the screen.
    View,
    /// The picture, what is picked, or what can be taken back is another.
    State,
    /// Words are wanted at this place, or these are to be changed.
    Type(Point),
    Retype(usize),
}

#[derive(Default)]
pub enum Drag {
    #[default]
    None,
    Pan(Point),
    /// A handle of the cut, and what it was.
    Cut(usize, Area),
    Shift(Area),
    Draw(Mark),
    Move(usize, Rc<Mark>),
    Pull(usize, usize, Rc<Mark>),
}

type Told = RefCell<Option<Rc<dyn Fn(News)>>>;
/// A mark as it was drawn last: which one, where to, and the look its squares were made for.
type Drawn = (Rc<Mark>, Matrix, Look, Option<gsk::RenderNode>);

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Board {
        pub base: RefCell<Option<gdk::Texture>>,
        pub sharp: RefCell<Option<(Part, gdk::Texture)>>,
        /// Pixels to look at for the squares, and how many there are for each of the picture.
        pub small: RefCell<Option<(Rc<Pixels>, f64)>>,
        pub size: Cell<Point>,
        pub alpha: Cell<bool>,
        pub state: RefCell<State>,
        pub undo: RefCell<Vec<State>>,
        pub redo: RefCell<Vec<State>>,
        /// What the last change was about, to join the next one to it.
        pub last: Cell<Option<(&'static str, Instant)>>,
        pub mode: Cell<Mode>,
        /// None: marks are picked and moved.
        pub tool: Cell<Option<Kind>>,
        pub picked: Cell<Option<usize>>,
        /// A mark whose words are being typed: not drawn meanwhile.
        pub typed: Cell<Option<usize>>,
        /// Width to height of the cut, when that is fixed.
        pub ratio: Cell<Option<f64>>,
        pub colour: Cell<[f64; 3]>,
        pub width: Cell<f64>,
        pub fit: Cell<bool>,
        pub scale: Cell<f64>,
        pub centre: Cell<Point>,
        pub drag: RefCell<Drag>,
        pub before: RefCell<Option<State>>,
        pub pointer: Cell<Point>,
        /// Shows the picture as it was.
        pub old: Cell<bool>,
        pub drawn: RefCell<Vec<Drawn>>,
        pub told: Told,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Board {
        const NAME: &'static str = "ObsidraPictureBoard";
        type Type = super::Board;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("board");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Board {}
    impl WidgetImpl for Board {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (80, 320, -1, -1)
        }

        fn size_allocate(&self, w: i32, h: i32, base: i32) {
            self.parent_size_allocate(w, h, base);
            self.obj().place(self.scale.get(), self.centre.get());
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct Board(ObjectSubclass<imp::Board>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The farthest way from one area to another that stays in the picture.
fn limit(look: &Look, size: Point, from: Area, to: Area) -> Area {
    let at = |t: f64| Area { x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t, w: from.w + (to.w - from.w) * t, h: from.h + (to.h - from.h) * t };
    if look.holds(size, to) {
        return to;
    }
    let (mut good, mut bad) = (0.0, 1.0);
    for _ in 0..24 {
        let middle = (good + bad) / 2.0;
        if look.holds(size, at(middle)) { good = middle } else { bad = middle }
    }
    at(good)
}

/// The area after a handle was pulled by so much.
fn pulled(from: Area, (hx, hy): (i32, i32), (dx, dy): Point, ratio: Option<f64>, least: f64) -> Area {
    let (hx, hy) = (f64::from(hx), f64::from(hy));
    let (mut w, mut h) = ((from.w + hx * dx).max(least), (from.h + hy * dy).max(least));
    if let Some(ratio) = ratio {
        if hy == 0.0 || (hx != 0.0 && w / from.w > h / from.h) { h = w / ratio } else { w = h * ratio }
        if w < least || h < least {
            (w, h) = if ratio > 1.0 { (least * ratio, least) } else { (least, least / ratio) };
        }
    }
    // The other side stays; a side without a handle grows both ways.
    let along = |at: f64, old: f64, new: f64, handle: f64| if handle < 0.0 { at + old - new } else if handle > 0.0 { at } else { at + (old - new) / 2.0 };
    Area { x: along(from.x, from.w, w, hx), y: along(from.y, from.h, h, hy), w, h }
}

impl Board {
    pub fn new() -> Self {
        let board: Self = glib::Object::builder().property("hexpand", true).property("vexpand", true).property("focusable", true).property("overflow", gtk::Overflow::Hidden).build();
        board.imp().scale.set(1.0);
        board.imp().fit.set(true);
        board.gestures();
        board
    }

    pub fn on_news(&self, told: impl Fn(News) + 'static) {
        self.imp().told.replace(Some(Rc::new(told)));
    }

    fn tell(&self, news: News) {
        let told = self.imp().told.borrow().clone();
        if let Some(told) = told {
            told(news);
        }
    }

    pub fn show(&self, base: gdk::Texture, size: (i32, i32), alpha: bool) {
        let imp = self.imp();
        imp.base.replace(Some(base));
        imp.size.set((f64::from(size.0.max(1)), f64::from(size.1.max(1))));
        imp.alpha.set(alpha);
        self.fit();
    }

    pub fn base(&self) -> Option<gdk::Texture> {
        self.imp().base.borrow().clone()
    }

    pub fn set_small(&self, pixels: Pixels) {
        let by = pixels.wide as f64 / self.size().0;
        self.imp().small.replace(Some((Rc::new(pixels), by)));
        self.imp().drawn.take();
        self.queue_draw();
    }

    pub fn set_sharp(&self, part: Part, texture: gdk::Texture) {
        self.imp().sharp.replace(Some((part, texture)));
        self.queue_draw();
    }

    pub fn sharp(&self) -> Option<(Part, f64)> {
        self.imp().sharp.borrow().as_ref().map(|(p, t)| (*p, f64::from(t.width()) / p.w))
    }

    // ---- what is changed

    pub fn size(&self) -> Point {
        self.imp().size.get()
    }

    pub fn state(&self) -> State {
        self.imp().state.borrow().clone()
    }

    pub fn look(&self) -> Look {
        self.imp().state.borrow().look
    }

    /// The size the picture has now.
    pub fn area(&self) -> Area {
        self.look().area(self.size())
    }

    pub fn is_changed(&self) -> bool {
        *self.imp().state.borrow() != State::default()
    }

    pub fn can_undo(&self) -> (bool, bool) {
        (!self.imp().undo.borrow().is_empty(), !self.imp().redo.borrow().is_empty())
    }

    /// Changes the picture as one step. Steps about the same thing that follow at once are joined.
    pub fn change(&self, about: &'static str, work: impl FnOnce(&mut State)) {
        let before = self.state();
        work(&mut self.imp().state.borrow_mut());
        self.commit(about, before);
    }

    fn commit(&self, about: &'static str, before: State) {
        let imp = self.imp();
        if before != *imp.state.borrow() {
            let joined = !about.is_empty() && imp.last.get().is_some_and(|(was, when)| was == about && when.elapsed() < SOON);
            if !joined {
                let mut undo = imp.undo.borrow_mut();
                undo.push(before);
                if undo.len() > STEPS {
                    undo.remove(0);
                }
            }
            imp.last.set(Some((about, Instant::now())));
            imp.redo.borrow_mut().clear();
        }
        self.settled();
    }

    /// Something of the state is new.
    fn settled(&self) {
        let imp = self.imp();
        let count = imp.state.borrow().marks.len();
        imp.picked.set(imp.picked.get().filter(|p| *p < count));
        if !matches!(*imp.drag.borrow(), Drag::Cut(..) | Drag::Shift(_)) {
            self.place(imp.scale.get(), imp.centre.get());
        }
        self.queue_draw();
        self.tell(News::State);
    }

    pub fn step(&self, back: bool) {
        let imp = self.imp();
        let (from, to) = if back { (&imp.undo, &imp.redo) } else { (&imp.redo, &imp.undo) };
        let Some(next) = from.borrow_mut().pop() else { return };
        to.borrow_mut().push(imp.state.replace(next));
        imp.last.set(None);
        imp.picked.set(None);
        self.settled();
    }

    pub fn mode(&self) -> Mode {
        self.imp().mode.get()
    }

    pub fn set_mode(&self, mode: Mode) {
        self.imp().mode.set(mode);
        self.imp().picked.set(None);
        self.fit();
        self.point();
        self.tell(News::State);
    }

    pub fn set_tool(&self, tool: Option<Kind>) {
        self.imp().tool.set(tool);
        if tool.is_some() {
            self.pick(None);
        }
        self.point();
    }

    pub fn set_ink(&self, colour: [f64; 3], width: f64) {
        self.imp().colour.set(colour);
        self.imp().width.set(width);
    }

    /// Gives the picked mark this look.
    pub fn dress(&self, colour: Option<[f64; 3]>, width: Option<f64>) {
        let unit = self.unit();
        self.change_picked("dress", |m| {
            m.colour = colour.unwrap_or(m.colour);
            if m.kind != Kind::Pixels {
                m.width = width.map_or(m.width, |w| w * unit);
            }
        });
    }

    fn change_picked(&self, about: &'static str, work: impl FnOnce(&mut Mark)) {
        if let Some(at) = self.imp().picked.get() {
            self.change(about, |s| {
                let mut mark = (*s.marks[at]).clone();
                work(&mut mark);
                if mark != *s.marks[at] {
                    s.marks[at] = Rc::new(mark);
                }
            });
        }
    }

    pub fn picked(&self) -> Option<Rc<Mark>> {
        let imp = self.imp();
        imp.picked.get().and_then(|at| imp.state.borrow().marks.get(at).cloned())
    }

    pub fn pick(&self, at: Option<usize>) {
        if self.imp().picked.replace(at) != at {
            self.queue_draw();
            self.tell(News::State);
        }
    }

    pub fn delete(&self) {
        if let Some(at) = self.imp().picked.take() {
            self.change("", |s| _ = s.marks.remove(at));
        }
    }

    /// The mark whose words are typed now is left out.
    pub fn set_typed(&self, at: Option<usize>) {
        self.imp().typed.set(at);
        self.queue_draw();
    }

    /// Words that were typed. Without any the mark goes.
    pub fn set_words(&self, at: Option<usize>, place: Point, words: &str) {
        let words = words.trim_end();
        let new = Mark { text: words.into(), ..self.fresh(Kind::Text, place) };
        self.set_typed(None);
        self.change("", |s| match at {
            Some(at) if words.is_empty() => _ = s.marks.remove(at),
            Some(at) => s.marks[at] = Rc::new(Mark { text: words.into(), ..(*s.marks[at]).clone() }),
            None if words.is_empty() => {}
            None => s.marks.push(Rc::new(new)),
        });
        self.imp().picked.set(if words.is_empty() { None } else { at.or(Some(self.imp().state.borrow().marks.len().saturating_sub(1))) });
        self.tell(News::State);
    }

    /// Lines are as wide on a large photo as on a small screenshot, seen as a whole.
    pub fn unit(&self) -> f64 {
        let a = self.area();
        (a.w.max(a.h) / 1000.0).max(0.7)
    }

    fn laid(&self) -> Matrix {
        matrix(&self.look(), self.size())
    }

    fn fresh(&self, kind: Kind, at: Point) -> Mark {
        let mut to = self.laid();
        to = to.try_invert().unwrap_or(to);
        let count = self.imp().state.borrow().marks.iter().filter(|m| m.kind == Kind::Number).filter_map(|m| m.text.parse::<u32>().ok()).max().unwrap_or(0);
        let text = if kind == Kind::Number { (count + 1).to_string() } else { String::new() };
        Mark { kind, points: vec![at], colour: self.imp().colour.get(), width: self.imp().width.get() * self.unit(), text, to }
    }

    // ---- the cut

    fn ratio(&self) -> Option<f64> {
        self.imp().ratio.get()
    }

    /// From now on the cut keeps this shape.
    pub fn hold_ratio(&self, ratio: Option<f64>) {
        self.imp().ratio.set(ratio);
    }

    /// Gives the cut a fixed shape, as large as the picture allows around the middle of the one before.
    pub fn set_ratio(&self, ratio: Option<f64>) {
        self.hold_ratio(ratio);
        let Some(ratio) = ratio else { return };
        let size = self.size();
        self.change("ratio", |s| {
            let now = s.look.area(size);
            let most = Look { crop: None, ..s.look }.area(size);
            let (w, h) = if most.w / most.h > ratio { (most.h * ratio, most.h) } else { (most.w, most.w / ratio) };
            let centred = Area { x: most.x + (most.w - w) / 2.0, y: most.y + (most.h - h) / 2.0, w, h };
            let there = Area { x: now.x + (now.w - w) / 2.0, y: now.y + (now.h - h) / 2.0, w, h };
            s.look.crop = Some(limit(&s.look, size, centred, there));
        });
    }

    /// With the keys: moves the cut, or its lower right corner.
    fn nudge(&self, dx: f64, dy: f64, corner: bool) {
        let (size, ratio) = (self.size(), self.ratio());
        let step = (1.0 / self.imp().scale.get()).round().max(1.0);
        self.change("nudge", |s| {
            let from = s.look.area(size);
            let to = if corner {
                let handle = match ratio { Some(_) => (i32::from(dx != 0.0), i32::from(dy != 0.0)), None => (1, 1) };
                pulled(from, handle, (dx * step, dy * step), ratio, 8.0)
            } else {
                Area { x: from.x + dx * step, y: from.y + dy * step, ..from }
            };
            s.look.crop = Some(limit(&s.look, size, from, to));
        });
    }

    // ---- where things are on the screen

    fn screen(&self) -> Point {
        (f64::from(self.width().max(1)), f64::from(self.height().max(1)))
    }

    /// What the widget shows: all of the picture while it is cut, else what is left of it.
    fn region(&self) -> Area {
        let look = self.seen_look();
        let (w, h) = look.whole(self.size());
        if self.mode() == Mode::Crop && !self.imp().old.get() { Area { x: -w / 2.0, y: -h / 2.0, w, h } } else { look.area(self.size()) }
    }

    fn seen_look(&self) -> Look {
        if self.imp().old.get() { Look::default() } else { self.look() }
    }

    fn real(&self) -> f64 {
        1.0 / f64::from(self.scale_factor())
    }

    pub fn sharpness(&self) -> f64 {
        self.imp().scale.get() / self.real()
    }

    fn fitting(&self) -> f64 {
        let ((w, h), r) = (self.screen(), self.region());
        // Tiny pictures are shown larger, or nobody could hit them.
        let most = self.real() * (260.0 / r.w.max(r.h)).clamp(1.0, 12.0);
        ((w - 2.0 * EDGE) / r.w).min((h - 2.0 * EDGE) / r.h).clamp(1e-3, most)
    }

    fn place(&self, scale: f64, centre: Point) {
        let imp = self.imp();
        if imp.base.borrow().is_none() {
            return;
        }
        let (least, r, (w, h)) = (self.fitting(), self.region(), self.screen());
        let scale = if imp.fit.get() { least } else { scale.clamp(least, (40.0 * self.real()).max(least)) };
        let room = |c: f64, at: f64, all: f64, half: f64| {
            let more = EDGE / scale;
            if all + 2.0 * more <= 2.0 * half { at + all / 2.0 } else { c.clamp(at - more + half, at + all + more - half) }
        };
        imp.scale.set(scale);
        imp.centre.set((room(centre.0, r.x, r.w, w / scale / 2.0), room(centre.1, r.y, r.h, h / scale / 2.0)));
        self.queue_draw();
        self.tell(News::View);
    }

    pub fn fit(&self) {
        self.imp().fit.set(true);
        self.place(1.0, (0.0, 0.0));
    }

    pub fn is_fit(&self) -> bool {
        self.imp().fit.get()
    }

    /// From the picture as it lies now to the widget.
    fn onto(&self) -> Matrix {
        let ((w, h), (cx, cy), s) = (self.screen(), self.imp().centre.get(), self.imp().scale.get());
        Matrix::new(s, 0.0, 0.0, s, w / 2.0 - cx * s, h / 2.0 - cy * s)
    }

    /// The place in the picture, as it lies, under a point of the widget.
    pub fn under(&self, (x, y): Point) -> Point {
        let ((w, h), (cx, cy), s) = (self.screen(), self.imp().centre.get(), self.imp().scale.get());
        (cx + (x - w / 2.0) / s, cy + (y - h / 2.0) / s)
    }

    /// Where a place in the picture is on the widget.
    pub fn over(&self, p: Point) -> Point {
        self.onto().transform_point(p.0, p.1)
    }

    fn mark_onto(&self, m: &Mark) -> Matrix {
        Matrix::multiply(&Matrix::multiply(&m.to, &self.laid()), &self.onto())
    }

    /// Where a mark's own corner is on the widget, and how large one of its pixels is.
    pub fn mark_place(&self, m: &Mark) -> (Point, f64) {
        (self.mark_onto(m).transform_point(m.points[0].0, m.points[0].1), self.imp().scale.get())
    }

    pub fn zoom_at(&self, scale: f64, at: Point) {
        let spot = self.under(at);
        let (least, (w, h)) = (self.fitting(), self.screen());
        self.imp().fit.set(scale <= least * 1.001);
        let scale = scale.max(least);
        self.place(scale, (spot.0 - (at.0 - w / 2.0) / scale, spot.1 - (at.1 - h / 2.0) / scale));
    }

    pub fn zoom_by(&self, by: f64) {
        let (w, h) = self.screen();
        self.zoom_at(self.imp().scale.get() * by, (w / 2.0, h / 2.0));
    }

    /// The part of the file on the screen.
    pub fn seen(&self) -> Part {
        let all = Matrix::multiply(&matrix(&self.seen_look(), self.size()), &self.onto());
        let ((w, h), size) = (self.screen(), self.size());
        let [l, t, r, b] = around(&all.try_invert().unwrap_or(all), [0.0, 0.0, w, h]);
        let (x, y) = (l.clamp(0.0, size.0), t.clamp(0.0, size.1));
        Part { x, y, w: r.clamp(0.0, size.0) - x, h: b.clamp(0.0, size.1) - y }
    }

    pub fn show_old(&self, old: bool) {
        self.imp().old.set(old);
        self.place(self.imp().scale.get(), self.imp().centre.get());
    }

    // ---- drawing

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let base = imp.base.borrow();
        let Some(base) = &*base else { return };
        let (look, size, onto) = (self.seen_look(), self.size(), self.onto());
        let (w, h) = self.screen();
        let rect = |l: f64, t: f64, r: f64, b: f64| graphene::Rect::new(l as f32, t as f32, (r - l) as f32, (b - t) as f32);
        let on = |a: Area| { let [l, t, r, b] = around(&onto, [a.x, a.y, a.x + a.w, a.y + a.h]); (l, t, r, b) };
        let cutting = self.mode() == Mode::Crop && !imp.old.get();
        let area = look.area(size);
        if !cutting {
            let (l, t, r, b) = on(area);
            snapshot.push_clip(&rect(l, t, r, b));
            if imp.alpha.get() {
                squares(snapshot, &rect(l, t, r, b), &rect(l.max(0.0), t.max(0.0), r.min(w), b.min(h)));
            }
        }
        let tone = look.tone();
        if let Some((m, off)) = &tone {
            // Each row holds what one colour gives to the three.
            let of = |from: usize| [m[0][from], m[1][from], m[2][from], 0.0];
            let all: Vec<f32> = [of(0), of(1), of(2), [0.0, 0.0, 0.0, 1.0]].concat();
            let matrix = graphene::Matrix::from_float(all.try_into().expect("sixteen"));
            snapshot.push_color_matrix(&matrix, &graphene::Vec4::new(off[0], off[1], off[2], 0.0));
        }
        snapshot.save();
        let scale = imp.scale.get();
        let centre = onto.transform_point(0.0, 0.0);
        snapshot.translate(&graphene::Point::new(centre.0 as f32, centre.1 as f32));
        snapshot.rotate(look.angle as f32);
        if look.mirrored {
            snapshot.scale(-1.0, 1.0);
        }
        snapshot.rotate(90.0 * look.quarters as f32);
        // In points of the screen, as pixels of a large picture are too small for the numbers GTK counts in.
        let put = |texture: &gdk::Texture, p: Part| {
            let (l, t) = ((p.x - size.0 / 2.0) * scale, (p.y - size.1 / 2.0) * scale);
            let one = p.w * scale / f64::from(texture.width()) * f64::from(self.scale_factor());
            let filter = if one >= 3.0 { gsk::ScalingFilter::Nearest } else if one < 0.6 { gsk::ScalingFilter::Trilinear } else { gsk::ScalingFilter::Linear };
            snapshot.append_scaled_texture(texture, filter, &rect(l, t, l + p.w * scale, t + p.h * scale));
        };
        put(base, Part { x: 0.0, y: 0.0, w: size.0, h: size.1 });
        if let Some((part, texture)) = imp.sharp.borrow().as_ref().filter(|_| !imp.alpha.get()) {
            put(texture, *part);
        }
        snapshot.restore();
        if tone.is_some() {
            snapshot.pop();
        }
        if !imp.old.get() {
            self.draw_marks(snapshot, &look);
        }
        if cutting {
            self.draw_cut(snapshot, on(area));
        } else {
            snapshot.pop();
            self.draw_picked(snapshot);
        }
    }

    fn draw_marks(&self, snapshot: &gtk::Snapshot, look: &Look) {
        let imp = self.imp();
        let (w, h) = self.screen();
        let mut before = imp.drawn.take();
        let state = imp.state.borrow();
        let live = match &*imp.drag.borrow() { Drag::Draw(m) if !m.is_nothing(0.5) => Some(Rc::new(m.clone())), _ => None };
        let mut now = vec![];
        for (i, mark) in state.marks.iter().chain(&live).enumerate() {
            if imp.typed.get() == Some(i) {
                continue;
            }
            let to = self.mark_onto(mark);
            let known = before.iter().position(|(m, at, was, _)| Rc::ptr_eq(m, mark) && *at == to && (was == look || m.kind != Kind::Pixels));
            let node = match known {
                Some(at) => before.swap_remove(at).3,
                None => {
                    let [l, t, r, b] = around(&to, mark.bounds());
                    let (l, t, r, b) = (l.floor().max(0.0), t.floor().max(0.0), r.ceil().min(w), b.ceil().min(h));
                    let cells: Option<Cells> = imp.small.borrow().as_ref().and_then(|(pixels, by)| mark.cells(pixels, *by, look));
                    // Before the pixels are at hand, a box says that something is hidden.
                    (r > l && b > t).then(|| {
                        let own = gtk::Snapshot::new();
                        let cr = own.append_cairo(&graphene::Rect::new(l as f32, t as f32, (r - l) as f32, (b - t) as f32));
                        cr.transform(to);
                        let _ = mark.paint(&cr, cells.as_ref());
                        drop(cr);
                        own.to_node()
                    }).flatten()
                }
            };
            if let Some(node) = &node {
                snapshot.append_node(node);
            }
            now.push((mark.clone(), to, *look, node));
        }
        drop(state);
        imp.drawn.replace(now);
    }

    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    fn named(&self, name: &str) -> gdk::RGBA {
        self.style_context().lookup_color(name).unwrap_or(self.color())
    }

    fn draw_cut(&self, snapshot: &gtk::Snapshot, (l, t, r, b): (f64, f64, f64, f64)) {
        let (w, h) = self.screen();
        let fill = |c: &gdk::RGBA, x: f64, y: f64, w: f64, h: f64| if w > 0.0 && h > 0.0 { snapshot.append_color(c, &graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)) };
        // What goes fades into the ground.
        let ground = self.named("view_bg_color").with_alpha(if matches!(*self.imp().drag.borrow(), Drag::None) { 0.76 } else { 0.6 });
        fill(&ground, 0.0, 0.0, w, t);
        fill(&ground, 0.0, b, w, h - b);
        fill(&ground, 0.0, t, l, b - t);
        fill(&ground, r, t, w - r, b - t);
        let (light, dark) = (gdk::RGBA::WHITE, gdk::RGBA::BLACK.with_alpha(0.38));
        let frame = |c: &gdk::RGBA, out: f64, thick: f64| {
            let (l, t, r, b) = (l - out, t - out, r + out, b + out);
            fill(c, l, t, r - l, thick);
            fill(c, l, b - thick, r - l, thick);
            fill(c, l, t + thick, thick, b - t - 2.0 * thick);
            fill(c, r - thick, t + thick, thick, b - t - 2.0 * thick);
        };
        frame(&dark, 2.0, 2.0);
        frame(&light, 1.0, 1.0);
        for third in [1.0, 2.0] {
            let (x, y) = ((l + (r - l) * third / 3.0).round(), (t + (b - t) * third / 3.0).round());
            for (c, off) in [(&dark.with_alpha(0.22), 1.0), (&light.with_alpha(0.55), 0.0)] {
                fill(c, x + off, t, 1.0, b - t);
                fill(c, l, y + off, r - l, 1.0);
            }
        }
        // Angles at the corners and bars on the sides, outside, so that they hide nothing.
        let long = 20f64.min((r - l) / 3.0).min((b - t) / 3.0);
        let thick = 4.0;
        for (c, more) in [(&dark, 1.0), (&light, 0.0)] {
            for (hx, hy) in AROUND {
                let (hx, hy) = (f64::from(hx), f64::from(hy));
                let (x, y) = ((l + r + hx * (r - l)) / 2.0, (t + b + hy * (b - t)) / 2.0);
                let bar = |x: f64, y: f64, w: f64, h: f64| fill(c, x - more, y - more, w + 2.0 * more, h + 2.0 * more);
                // Where a bar of this length begins that lies along a side.
                let along = |at: f64, dir: f64| if dir == 0.0 { at - long / 2.0 } else if dir < 0.0 { at - thick } else { at + thick - long };
                let across = |at: f64, dir: f64| if dir < 0.0 { at - thick } else { at };
                if hy != 0.0 {
                    bar(along(x, hx), across(y, hy), long, thick);
                }
                if hx != 0.0 {
                    bar(across(x, hx), along(y, hy), thick, long);
                }
            }
        }
    }

    fn draw_picked(&self, snapshot: &gtk::Snapshot) {
        let Some(mark) = self.picked().filter(|_| self.mode() == Mode::Draw && self.imp().typed.get().is_none()) else { return };
        let to = self.mark_onto(&mark);
        let accent = self.named("accent_bg_color");
        let handles = mark.handles();
        if handles.len() != 2 {
            let [l, t, r, b] = if mark.is_box() { mark.corners() } else { mark.bounds() };
            let path = gsk::PathBuilder::new();
            for (i, (x, y)) in [(l, t), (r, t), (r, b), (l, b)].into_iter().enumerate() {
                let (x, y) = to.transform_point(x, y);
                if i == 0 { path.move_to(x as f32, y as f32) } else { path.line_to(x as f32, y as f32) }
            }
            path.close();
            let path = path.to_path();
            snapshot.append_stroke(&path, &gsk::Stroke::new(3.0), &gdk::RGBA::WHITE.with_alpha(0.7));
            snapshot.append_stroke(&path, &gsk::Stroke::new(1.5), &accent);
        }
        for (x, y) in handles {
            let (x, y) = to.transform_point(x, y);
            let disc = |r: f32| { let p = gsk::PathBuilder::new(); p.add_circle(&graphene::Point::new(x as f32, y as f32), r); p.to_path() };
            snapshot.append_fill(&disc(7.0), gsk::FillRule::Winding, &gdk::RGBA::BLACK.with_alpha(0.25));
            snapshot.append_fill(&disc(6.0), gsk::FillRule::Winding, &gdk::RGBA::WHITE);
            snapshot.append_fill(&disc(4.0), gsk::FillRule::Winding, &accent);
        }
    }

    // ---- the hand

    fn cut_handle(&self, at: Point) -> Option<usize> {
        let a = self.area();
        let ((l, t), (r, b)) = (self.over((a.x, a.y)), self.over((a.x + a.w, a.y + a.h)));
        let near = |p: f64, q: f64| (p - q).abs() <= NEAR;
        // The corners come first; a side can be taken anywhere along it.
        AROUND.iter().position(|&(hx, hy)| {
            let x = match hx { -1 => near(at.0, l), 1 => near(at.0, r), _ => at.0 > l && at.0 < r };
            let y = match hy { -1 => near(at.1, t), 1 => near(at.1, b), _ => at.1 > t && at.1 < b };
            x && y
        })
    }

    /// A handle of the picked mark.
    fn mark_handle(&self, at: Point) -> Option<usize> {
        let mark = self.picked()?;
        let to = self.mark_onto(&mark);
        mark.handles().iter().position(|p| { let p = to.transform_point(p.0, p.1); (p.0 - at.0).hypot(p.1 - at.1) <= NEAR })
    }

    /// The topmost mark there.
    fn mark_at(&self, at: Point) -> Option<usize> {
        let slack = 8.0 / self.imp().scale.get();
        let state = self.imp().state.borrow();
        state.marks.iter().rposition(|m| {
            let to = self.mark_onto(m);
            to.try_invert().is_ok_and(|back| m.hit(back.transform_point(at.0, at.1), slack))
        })
    }

    fn inside(&self, at: Point) -> bool {
        let (a, p) = (self.area(), self.under(at));
        p.0 >= a.x && p.0 <= a.x + a.w && p.1 >= a.y && p.1 <= a.y + a.h
    }

    /// The pointer says what a press would do.
    fn point(&self) {
        const PULL: [&str; 8] = ["nw-resize", "ne-resize", "se-resize", "sw-resize", "n-resize", "e-resize", "s-resize", "w-resize"];
        let at = self.imp().pointer.get();
        let name = match self.mode() {
            Mode::Crop => match self.cut_handle(at) {
                Some(handle) => Some(PULL[handle]),
                None => self.inside(at).then_some("move"),
            },
            Mode::Draw => match (self.mark_handle(at), self.imp().tool.get()) {
                (Some(_), _) => Some("pointer"),
                _ if self.mark_at(at).is_some_and(|m| self.imp().picked.get() == Some(m) || self.imp().tool.get().is_none()) => Some("move"),
                (_, Some(Kind::Text)) => Some("text"),
                (_, Some(_)) => Some("crosshair"),
                _ => None,
            },
            _ => (!self.is_fit()).then_some("grab"),
        };
        self.set_cursor_from_name(name);
    }

    fn begin(&self, at: Point) {
        let imp = self.imp();
        self.grab_focus();
        imp.before.replace(Some(self.state()));
        imp.last.set(None);
        let drag = match self.mode() {
            Mode::Crop => match self.cut_handle(at) {
                Some(handle) => Drag::Cut(handle, self.area()),
                None if self.inside(at) => Drag::Shift(self.area()),
                None => Drag::Pan(imp.centre.get()),
            },
            Mode::Draw => {
                let picked = self.picked().zip(imp.picked.get());
                let hit = self.mark_at(at);
                match (picked, self.mark_handle(at), imp.tool.get()) {
                    (Some((mark, i)), Some(handle), _) => Drag::Pull(i, handle, mark),
                    (Some((mark, i)), ..) if hit == Some(i) => Drag::Move(i, mark),
                    (_, _, None) => match hit {
                        Some(i) => {
                            self.pick(hit);
                            Drag::Move(i, imp.state.borrow().marks[i].clone())
                        }
                        None => {
                            self.pick(None);
                            Drag::Pan(imp.centre.get())
                        }
                    },
                    (_, _, Some(kind)) => {
                        let mut mark = self.fresh(kind, self.under(at));
                        if !matches!(kind, Kind::Pen | Kind::Marker | Kind::Text | Kind::Number) {
                            mark.points.push(mark.points[0]);
                        }
                        Drag::Draw(mark)
                    }
                }
            }
            _ => Drag::Pan(imp.centre.get()),
        };
        imp.drag.replace(drag);
        self.queue_draw();
    }

    fn go_on(&self, start: Point, (dx, dy): Point, even: bool) {
        let imp = self.imp();
        let scale = imp.scale.get();
        let at = (start.0 + dx, start.1 + dy);
        let size = self.size();
        // Marks that were drawn before the picture was turned move by their own directions.
        let own = |m: &Mark, p: Point| { let to = self.mark_onto(m); to.try_invert().unwrap_or(to).transform_point(p.0, p.1) };
        let unit = self.unit();
        let mut pan = None;
        match &mut *imp.drag.borrow_mut() {
            Drag::None => return,
            Drag::Pan(from) => pan = Some((from.0 - dx / scale, from.1 - dy / scale)),
            Drag::Cut(handle, from) => {
                let ratio = self.ratio().or(even.then_some(from.w / from.h));
                let look = self.look();
                let by = (dx / scale, dy / scale);
                let least = (16.0 / scale).max(1.0).min(from.w).min(from.h);
                let to = pulled(*from, AROUND[*handle], by, ratio, least);
                let to = if ratio.is_some() { limit(&look, size, *from, to) } else {
                    // One way after the other, so that it glides along the edge.
                    let first = limit(&look, size, *from, Area { x: to.x, w: to.w, ..*from });
                    limit(&look, size, first, Area { y: to.y, h: to.h, ..first })
                };
                imp.state.borrow_mut().look.crop = Some(to);
            }
            Drag::Shift(from) => {
                let look = self.look();
                let first = limit(&look, size, *from, Area { x: from.x + dx / scale, ..*from });
                imp.state.borrow_mut().look.crop = Some(limit(&look, size, first, Area { y: first.y + dy / scale, ..first }));
            }
            Drag::Draw(mark) => {
                let p = self.under(at);
                match mark.kind {
                    Kind::Text | Kind::Number => mark.points[0] = p,
                    Kind::Pen | Kind::Marker if even => mark.points = vec![mark.points[0], straight(mark.points[0], p)],
                    Kind::Pen | Kind::Marker => {
                        let last = mark.points[mark.points.len() - 1];
                        if (p.0 - last.0).hypot(p.1 - last.1) * scale >= 2.0 {
                            mark.points.push(p);
                        }
                    }
                    Kind::Arrow | Kind::Line => mark.points[1] = if even { straight(mark.points[0], p) } else { p },
                    _ => {
                        let from = mark.points[0];
                        let (mut w, mut h) = (p.0 - from.0, p.1 - from.1);
                        if even {
                            let side = w.abs().max(h.abs());
                            (w, h) = (side * w.signum(), side * h.signum());
                        }
                        mark.points[1] = (from.0 + w, from.1 + h);
                    }
                }
                if mark.kind == Kind::Pixels {
                    mark.width = mark.grain(unit);
                }
            }
            Drag::Move(i, from) => {
                let (a, b) = (own(from, start), own(from, at));
                imp.state.borrow_mut().marks[*i] = Rc::new(from.moved(b.0 - a.0, b.1 - a.1));
            }
            Drag::Pull(i, handle, from) => {
                let mut new = from.pulled(*handle, own(from, at), even);
                if new.kind == Kind::Pixels {
                    new.width = new.grain(unit);
                }
                imp.state.borrow_mut().marks[*i] = Rc::new(new);
            }
        }
        if let Some(centre) = pan {
            return self.place(scale, centre);
        }
        self.queue_draw();
        self.tell(News::View);
    }

    fn end(&self, start: Point, moved: Point) {
        let imp = self.imp();
        let (drag, before) = (imp.drag.take(), imp.before.take().unwrap_or_default());
        let still = moved.0.hypot(moved.1) < 4.0;
        let hit = self.mark_at(start);
        match drag {
            Drag::None | Drag::Pan(_) => self.queue_draw(),
            Drag::Cut(..) | Drag::Shift(_) => {
                // On whole pixels, and none when it is all of it.
                let look = self.look();
                let (now, all) = (look.area(self.size()), Look { crop: None, ..look }.area(self.size()));
                imp.state.borrow_mut().look.crop = (now != all).then_some(now);
                self.commit("", before);
            }
            Drag::Move(i, mark) if still => {
                imp.state.replace(before);
                self.settled();
                if mark.kind == Kind::Text && imp.tool.get() == Some(Kind::Text) {
                    self.tell(News::Retype(i));
                }
            }
            Drag::Move(..) | Drag::Pull(..) => self.commit("", before),
            // A press on something that is there is for that.
            Drag::Draw(mark) if still && hit.is_some() && mark.kind != Kind::Number => {
                self.pick(hit);
                if let (Kind::Text, Some(i)) = (mark.kind, hit.filter(|i| imp.state.borrow().marks[*i].kind == Kind::Text)) {
                    self.tell(News::Retype(i));
                }
                self.queue_draw();
            }
            Drag::Draw(mark) if mark.kind == Kind::Text => self.tell(News::Type(mark.points[0])),
            Drag::Draw(mark) if mark.is_nothing(4.0 / imp.scale.get()) => {
                self.pick(None);
                self.queue_draw();
            }
            Drag::Draw(mark) => {
                // Strokes of a pen follow each other; anything else is likely to be moved a little.
                let stays = !matches!(mark.kind, Kind::Pen | Kind::Marker);
                imp.state.borrow_mut().marks.push(Rc::new(mark));
                imp.picked.set(stays.then_some(before.marks.len()));
                self.commit("", before);
            }
        }
        self.point();
    }

    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        if mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
            return false;
        }
        let way = match key {
            gdk::Key::Left | gdk::Key::KP_Left => Some((-1.0, 0.0)),
            gdk::Key::Right | gdk::Key::KP_Right => Some((1.0, 0.0)),
            gdk::Key::Up | gdk::Key::KP_Up => Some((0.0, -1.0)),
            gdk::Key::Down | gdk::Key::KP_Down => Some((0.0, 1.0)),
            _ => None,
        };
        match (self.mode(), way, key) {
            (Mode::Crop, Some((x, y)), _) => self.nudge(x, y, shift),
            (_, Some((x, y)), _) if self.picked().is_some() => {
                let step = if shift { 10.0 } else { 1.0 } / self.imp().scale.get();
                // Along the screen, however the mark was turned since.
                let own = self.picked().map(|m| { let to = self.mark_onto(&m); to.try_invert().unwrap_or(to) }).map(|b| b.transform_distance(x, y));
                let (x, y) = own.map_or((x, y), |(a, b)| { let long = a.hypot(b).max(1e-9); (a / long, b / long) });
                self.change_picked("nudge", |m| *m = m.moved(x * step, y * step));
            }
            (_, Some((x, y)), _) if !self.is_fit() => {
                let (c, s) = (self.imp().centre.get(), self.imp().scale.get());
                self.place(s, (c.0 + x * 60.0 / s, c.1 + y * 60.0 / s));
            }
            (_, Some(_), _) => {}
            (_, _, gdk::Key::Delete | gdk::Key::KP_Delete | gdk::Key::BackSpace) if self.picked().is_some() => self.delete(),
            (_, _, gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add) => self.zoom_by(1.3),
            (_, _, gdk::Key::minus | gdk::Key::KP_Subtract) => self.zoom_by(1.0 / 1.3),
            (_, _, gdk::Key::_0) => self.fit(),
            _ => return false,
        }
        true
    }

    fn gestures(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = b)] self, move |_, x, y| {
            b.imp().pointer.set((x, y));
            if matches!(*b.imp().drag.borrow(), Drag::None) {
                b.point();
            }
        }));
        self.add_controller(motion);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        scroll.connect_scroll(glib::clone!(#[weak(rename_to = b)] self, #[upgrade_or] glib::Propagation::Proceed, move |scroll, dx, dy| {
            let (scale, fingers) = (b.imp().scale.get(), scroll.unit() == gdk::ScrollUnit::Surface);
            if !matches!(*b.imp().drag.borrow(), Drag::None) {
                return glib::Propagation::Stop;
            }
            if fingers && !scroll.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) && !b.is_fit() {
                let centre = b.imp().centre.get();
                b.place(scale, (centre.0 + dx / scale, centre.1 + dy / scale));
            } else {
                b.zoom_at(scale * (-dy * if fingers { 0.01 } else { 0.18 }).exp(), b.imp().pointer.get());
            }
            glib::Propagation::Stop
        }));
        self.add_controller(scroll);
        let pinch = gtk::GestureZoom::new();
        let from = Rc::new(Cell::new(1.0));
        pinch.connect_begin(glib::clone!(#[weak(rename_to = b)] self, #[strong] from, move |_, _| from.set(b.imp().scale.get())));
        pinch.connect_scale_changed(glib::clone!(#[weak(rename_to = b)] self, move |g, by| b.zoom_at(from.get() * by, g.bounding_box_center().unwrap_or_default())));
        self.add_controller(pinch);
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(#[weak(rename_to = b)] self, move |_, x, y| b.begin((x, y))));
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = b)] self, move |g, x, y| if let Some(start) = g.start_point() {
            b.go_on(start, (x, y), g.current_event_state().contains(gdk::ModifierType::SHIFT_MASK));
        }));
        drag.connect_drag_end(glib::clone!(#[weak(rename_to = b)] self, move |g, x, y| if let Some(start) = g.start_point() { b.end(start, (x, y)) }));
        // A second finger or a popup: back to what it was.
        drag.connect_cancel(glib::clone!(#[weak(rename_to = b)] self, move |_, _| {
            b.imp().drag.take();
            if let Some(before) = b.imp().before.take() {
                b.imp().state.replace(before);
                b.settled();
            }
        }));
        self.add_controller(drag);
        // With the middle button the paper moves in every mode.
        let pan = gtk::GestureDrag::builder().button(2).build();
        let from = Rc::new(Cell::new((0.0, 0.0)));
        pan.connect_drag_begin(glib::clone!(#[weak(rename_to = b)] self, #[strong] from, move |_, _, _| from.set(b.imp().centre.get())));
        pan.connect_drag_update(glib::clone!(#[weak(rename_to = b)] self, move |_, x, y| {
            let scale = b.imp().scale.get();
            b.place(scale, (from.get().0 - x / scale, from.get().1 - y / scale));
        }));
        self.add_controller(pan);
        let double = gtk::GestureClick::new();
        double.connect_pressed(glib::clone!(#[weak(rename_to = b)] self, move |_, times, x, y| if times == 2 {
            if let Some(i) = b.mark_at((x, y)).filter(|i| b.mode() == Mode::Draw && b.imp().state.borrow().marks[*i].kind == Kind::Text) {
                b.tell(News::Retype(i));
            }
        }));
        self.add_controller(double);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = b)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| if b.key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }));
        self.add_controller(keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_is_pulled() {
        let from = Area { x: 0.0, y: 0.0, w: 100.0, h: 50.0 };
        assert_eq!(pulled(from, (1, 1), (10.0, -20.0), None, 1.0), Area { x: 0.0, y: 0.0, w: 110.0, h: 30.0 });
        assert_eq!(pulled(from, (-1, 0), (10.0, 99.0), None, 1.0), Area { x: 10.0, y: 0.0, w: 90.0, h: 50.0 });
        // The upper left corner with a fixed shape: the lower right one stays.
        let to = pulled(from, (-1, -1), (-100.0, 0.0), Some(2.0), 1.0);
        assert_eq!(to, Area { x: -100.0, y: -50.0, w: 200.0, h: 100.0 });
        assert_eq!(pulled(from, (0, 1), (0.0, 50.0), Some(2.0), 1.0), Area { x: -50.0, y: 0.0, w: 200.0, h: 100.0 });
        assert!(pulled(from, (1, 1), (-500.0, -500.0), Some(2.0), 8.0).h >= 8.0);
    }

    #[test]
    fn it_never_leaves_the_picture() {
        let size = (200.0, 100.0);
        for look in [Look::default(), Look { angle: 10.0, ..Look::default() }] {
            let from = look.area(size);
            let to = limit(&look, size, from, Area { x: from.x - 500.0, y: from.y, w: from.w + 500.0, h: from.h });
            assert!(look.holds(size, to) && to.w >= from.w);
        }
    }
}
