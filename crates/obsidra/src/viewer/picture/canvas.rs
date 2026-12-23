//! The picture itself: zoomed at the pointer, dragged around, turned.

use super::load::{How, Loaded, Part};
use crate::settings;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use std::cell::{Cell, RefCell};

type Told = RefCell<Option<Box<dyn Fn()>>>;

/// What stands behind the clear parts of a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ground {
    #[default]
    Squares,
    Light,
    Dark,
}

impl Ground {
    pub const ALL: [Ground; 3] = [Ground::Squares, Ground::Light, Ground::Dark];

    pub fn word(self) -> &'static str {
        match self { Ground::Squares => "squares", Ground::Light => "light", Ground::Dark => "dark" }
    }
}

/// From so many pixels of the screen on each pixel of the picture gets a line around it.
const GRID: f64 = 12.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub base: RefCell<Option<gdk::Texture>>,
        /// A sharper part, and where it belongs.
        pub sharp: RefCell<Option<(Part, gdk::Texture)>>,
        pub size: Cell<(f64, f64)>,
        pub alpha: Cell<bool>,
        /// May be shown larger than it is, to fit.
        pub grows: Cell<bool>,
        /// How many pixels of the screen one of its own may take to fit, when that is more than one.
        pub stretch: Cell<f64>,
        pub fit: Cell<bool>,
        /// Points of the screen for each pixel of the picture.
        pub scale: Cell<f64>,
        /// What of the picture is in the middle.
        pub centre: Cell<(f64, f64)>,
        /// Quarter turns.
        pub turn: Cell<i32>,
        pub pointer: Cell<(f64, f64)>,
        pub moving: RefCell<Option<adw::TimedAnimation>>,
        pub told: Told,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "ObsidraCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Canvas {}
    impl WidgetImpl for Canvas {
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
    pub struct Canvas(ObjectSubclass<imp::Canvas>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Turns a vector by quarters, clockwise as the screen counts.
fn turned((x, y): (f64, f64), quarters: i32) -> (f64, f64) {
    match quarters.rem_euclid(4) {
        0 => (x, y),
        1 => (-y, x),
        2 => (-x, -y),
        _ => (y, -x),
    }
}

/// The squares that stand for "nothing here", only where they can be seen.
pub fn squares(snapshot: &gtk::Snapshot, all: &graphene::Rect, seen: &graphene::Rect) {
    let side = 9.0;
    let (x, y) = (all.x() + ((seen.x() - all.x()) / (2.0 * side)).floor() * 2.0 * side, all.y() + ((seen.y() - all.y()) / (2.0 * side)).floor() * 2.0 * side);
    let (light, dark) = if adw::StyleManager::default().is_dark() { (0.20, 0.15) } else { (1.0, 0.91) };
    let grey = |v: f32| gdk::RGBA::new(v, v, v, 1.0);
    snapshot.append_color(&grey(light), seen);
    snapshot.push_repeat(seen, Some(&graphene::Rect::new(x, y, 2.0 * side, 2.0 * side)));
    snapshot.append_color(&grey(dark), &graphene::Rect::new(x, y, side, side));
    snapshot.append_color(&grey(dark), &graphene::Rect::new(x + side, y + side, side, side));
    snapshot.pop();
}

impl Canvas {
    pub fn new() -> Self {
        let canvas: Self = glib::Object::builder().property("hexpand", true).property("vexpand", true).property("focusable", true).property("overflow", gtk::Overflow::Hidden).build();
        canvas.imp().scale.set(1.0);
        canvas.imp().stretch.set(1.0);
        canvas.imp().fit.set(true);
        canvas.gestures();
        canvas
    }

    /// Called when another part or size of the picture is on the screen.
    pub fn on_view(&self, told: impl Fn() + 'static) {
        self.imp().told.replace(Some(Box::new(told)));
    }

    fn tell(&self) {
        if let Some(told) = &*self.imp().told.borrow() {
            told();
        }
    }

    pub fn show(&self, base: gdk::Texture, size: (i32, i32), alpha: bool, grows: bool) {
        let imp = self.imp();
        self.stop();
        imp.sharp.take();
        imp.base.replace(Some(base));
        imp.size.set((f64::from(size.0.max(1)), f64::from(size.1.max(1))));
        imp.alpha.set(alpha);
        imp.grows.set(grows);
        imp.turn.set(0);
        self.fit();
    }

    /// The same picture, only sharper: what is looked at stays where it is.
    pub fn better(&self, base: gdk::Texture, alpha: bool) {
        self.imp().alpha.set(alpha);
        self.imp().base.replace(Some(base));
        self.queue_draw();
        self.tell();
    }

    /// The next frame of a picture that moves.
    pub fn set_frame(&self, frame: gdk::Texture) {
        self.imp().sharp.take();
        self.imp().base.replace(Some(frame));
        self.queue_draw();
    }

    pub fn set_sharp(&self, part: Part, texture: gdk::Texture) {
        self.imp().sharp.replace(Some((part, texture)));
        self.queue_draw();
    }

    pub fn base(&self) -> Option<gdk::Texture> {
        self.imp().base.borrow().clone()
    }

    /// The part a sharper version is at hand for, and how many pixels it has for each of the picture.
    pub fn sharp(&self) -> Option<(Part, f64)> {
        self.imp().sharp.borrow().as_ref().map(|(p, t)| (*p, f64::from(t.width()) / p.w))
    }

    fn screen(&self) -> (f64, f64) {
        (f64::from(self.width().max(1)), f64::from(self.height().max(1)))
    }

    fn fitting(&self) -> f64 {
        let imp = self.imp();
        let (w, h) = self.screen();
        let (pw, ph) = imp.size.get();
        let (pw, ph) = if imp.turn.get() % 2 == 0 { (pw, ph) } else { (ph, pw) };
        let fit = (w / pw).min(h / ph);
        if imp.grows.get() { fit * 0.94 } else { fit.min(self.real() * imp.stretch.get()) }
    }

    /// One pixel of the picture on one of the screen.
    fn real(&self) -> f64 {
        1.0 / f64::from(self.scale_factor())
    }

    /// The same place at the same size as in another one, whatever the two have for pixels.
    pub fn follow(&self, other: &Canvas) {
        let (imp, its) = (self.imp(), other.imp());
        self.stop();
        let ((w, h), (ow, oh)) = (imp.size.get(), its.size.get());
        imp.fit.set(its.fit.get());
        let (x, y) = its.centre.get();
        self.place(other.scale() * (ow / w).max(oh / h), (x / ow * w, y / oh * h));
    }

    /// What is missing for the part on the screen to be sharp, with some more on each side for the next few steps of
    /// a drag, and how many pixels of the screen each of its own has.
    pub fn lacks(&self, shown: &Loaded) -> Option<(Part, f64)> {
        let (seen, needed) = (self.seen(), self.sharpness());
        let has = f64::from(shown.base.width()) / f64::from(shown.size.0);
        let most = if shown.how == How::Drawn { f64::INFINITY } else { 1.0 };
        let enough = |has: f64| has * 1.05 >= needed.min(most);
        if shown.how == How::Small || seen.w <= 0.0 || seen.h <= 0.0 || enough(has) || self.sharp().is_some_and(|(p, has)| p.holds(&seen) && enough(has)) {
            return None;
        }
        let size = (f64::from(shown.size.0), f64::from(shown.size.1));
        let (x, y) = ((seen.x - seen.w * 0.3).max(0.0), (seen.y - seen.h * 0.3).max(0.0));
        Some((Part { x, y, w: (seen.w * 1.6).min(size.0 - x), h: (seen.h * 1.6).min(size.1 - y) }, needed))
    }

    pub fn scale(&self) -> f64 {
        self.imp().scale.get()
    }

    /// Pixels of the screen for each of the picture.
    pub fn sharpness(&self) -> f64 {
        self.scale() / self.real()
    }

    fn place(&self, scale: f64, centre: (f64, f64)) {
        let imp = self.imp();
        if imp.base.borrow().is_none() {
            return;
        }
        let least = self.fitting();
        // Small ones up to 40 times their size, and drawings, which have none, as often as they fit.
        let most = if imp.grows.get() { least * 64.0 } else { (40.0 * self.real() * imp.stretch.get()).max(least) };
        let scale = if imp.fit.get() { least } else { scale.clamp(least, most) };
        let (w, h) = self.screen();
        let half = turned((w / scale / 2.0, h / scale / 2.0), imp.turn.get());
        let room = |centre: f64, half: f64, all: f64| if all <= 2.0 * half { all / 2.0 } else { centre.clamp(half, all - half) };
        let size = imp.size.get();
        let centre = (room(centre.0, half.0.abs(), size.0), room(centre.1, half.1.abs(), size.1));
        // Its own pixels on whole ones of the screen, not between them, where they would blur.
        let each = scale / self.real();
        let (w, h) = if imp.turn.get() % 2 == 0 { (w, h) } else { (h, w) };
        let on = |centre: f64, all: f64| {
            let edge = all / 2.0 / self.real() - centre * each;
            (all / 2.0 / self.real() - edge.round()) / each
        };
        let centre = if (each - each.round()).abs() < 1e-6 && each > 0.5 { (on(centre.0, w), on(centre.1, h)) } else { centre };
        imp.scale.set(scale);
        imp.centre.set(centre);
        self.queue_draw();
        self.tell();
    }

    /// The place in the picture under a point of the widget.
    pub fn under(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (w, h) = self.screen();
        let (dx, dy) = turned((x - w / 2.0, y - h / 2.0), -self.imp().turn.get());
        let (cx, cy) = self.imp().centre.get();
        (cx + dx / self.scale(), cy + dy / self.scale())
    }

    pub fn fit(&self) {
        self.imp().fit.set(true);
        self.place(1.0, (0.0, 0.0));
    }

    /// What is at this point stays there.
    fn zoom_at(&self, scale: f64, at: (f64, f64)) {
        let spot = self.under(at);
        self.zoom_on(scale, at, spot);
    }

    /// Pixels of the screen for each of its own.
    pub fn enlarge(&self, sharpness: f64, at: (f64, f64)) {
        self.zoom_at(sharpness * self.real(), at);
    }

    fn zoom_on(&self, scale: f64, at: (f64, f64), spot: (f64, f64)) {
        let imp = self.imp();
        let least = self.fitting();
        imp.fit.set(scale <= least * 1.001);
        let scale = scale.max(least);
        let (w, h) = self.screen();
        let (dx, dy) = turned((at.0 - w / 2.0, at.1 - h / 2.0), -imp.turn.get());
        self.place(scale, (spot.0 - dx / scale, spot.1 - dy / scale));
    }

    fn stop(&self) {
        if let Some(old) = self.imp().moving.take() {
            old.pause();
        }
    }

    /// Glides to another size.
    fn glide(&self, scale: f64, at: (f64, f64)) {
        self.stop();
        let (from, to) = (self.scale().ln(), scale.max(self.fitting()).ln());
        let spot = self.under(at);
        let target = adw::CallbackAnimationTarget::new(glib::clone!(#[weak(rename_to = canvas)] self, move |v| canvas.zoom_on(v.exp(), at, spot)));
        let glide = adw::TimedAnimation::builder().widget(self).value_from(from).value_to(to).duration(160).easing(adw::Easing::EaseOutCubic).target(&target).build();
        glide.play();
        self.imp().moving.replace(Some(glide));
    }

    fn middle(&self) -> (f64, f64) {
        let (w, h) = self.screen();
        (w / 2.0, h / 2.0)
    }

    pub fn zoom_by(&self, by: f64) {
        // Steps that come quickly add up.
        let going = self.imp().moving.borrow().as_ref().filter(|m| m.state() == adw::AnimationState::Playing).map(|m| m.value_to().exp());
        self.glide(going.unwrap_or(self.scale()) * by, self.middle());
    }

    pub fn glide_to_fit(&self) {
        self.glide(self.fitting(), self.middle());
    }

    pub fn real_size(&self) {
        self.glide(self.real(), self.middle());
    }

    pub fn is_fit(&self) -> bool {
        self.imp().fit.get()
    }

    pub fn turn(&self, by: i32) {
        let imp = self.imp();
        self.stop();
        imp.turn.set((imp.turn.get() + by).rem_euclid(4));
        self.place(self.scale(), imp.centre.get());
    }

    pub fn turned(&self) -> i32 {
        self.imp().turn.get()
    }

    /// The part on the screen.
    pub fn seen(&self) -> Part {
        let (w, h) = self.screen();
        let (a, b) = (self.under((0.0, 0.0)), self.under((w, h)));
        let size = self.imp().size.get();
        let (x, y) = (a.0.min(b.0).clamp(0.0, size.0), a.1.min(b.1).clamp(0.0, size.1));
        Part { x, y, w: a.0.max(b.0).clamp(0.0, size.0) - x, h: a.1.max(b.1).clamp(0.0, size.1) - y }
    }

    /// What of the widget it takes.
    pub fn covers(&self) -> graphene::Rect {
        let ((w, h), seen) = (self.screen(), self.seen());
        let (sw, sh) = if self.turned() % 2 == 0 { (seen.w, seen.h) } else { (seen.h, seen.w) };
        let (sw, sh) = ((sw * self.scale()).min(w), (sh * self.scale()).min(h));
        graphene::Rect::new(((w - sw) / 2.0) as f32, ((h - sh) / 2.0) as f32, sw as f32, sh as f32)
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let base = imp.base.borrow();
        let Some(base) = &*base else { return };
        let scale = self.scale();
        let (w, h) = self.screen();
        let (pw, ph) = imp.size.get();
        let (cx, cy) = imp.centre.get();
        snapshot.save();
        snapshot.translate(&graphene::Point::new((w / 2.0) as f32, (h / 2.0) as f32));
        snapshot.rotate(90.0 * imp.turn.get() as f32);
        // In points of the screen, as pixels of a large picture are too small for the numbers GTK counts in.
        let on = |p: &Part| graphene::Rect::new(((p.x - cx) * scale) as f32, ((p.y - cy) * scale) as f32, (p.w * scale) as f32, (p.h * scale) as f32);
        let all = on(&Part { x: 0.0, y: 0.0, w: pw, h: ph });
        if imp.alpha.get() {
            let seen = on(&self.seen());
            match settings::get().viewer_ground {
                Ground::Squares => squares(snapshot, &all, &seen),
                Ground::Light => snapshot.append_color(&gdk::RGBA::WHITE, &seen),
                Ground::Dark => snapshot.append_color(&gdk::RGBA::new(0.07, 0.07, 0.07, 1.0), &seen),
            }
        }
        let put = |texture: &gdk::Texture, rect: &graphene::Rect| {
            let one = f64::from(rect.width()) / f64::from(texture.width()) * f64::from(self.scale_factor());
            // Enlarged pixels stay square; anything else is smoothed.
            let filter = if one >= 3.0 && !imp.grows.get() { gsk::ScalingFilter::Nearest } else if one < 0.6 { gsk::ScalingFilter::Trilinear } else { gsk::ScalingFilter::Linear };
            snapshot.append_scaled_texture(texture, filter, rect);
        };
        let seen = self.seen();
        let sharp = imp.sharp.borrow();
        let covers = sharp.as_ref().is_some_and(|(p, _)| p.holds(&seen));
        // Two layers of something half transparent would look different from one.
        if !covers {
            put(base, &all);
        }
        if let Some((part, texture)) = sharp.as_ref().filter(|_| covers || !imp.alpha.get()) {
            put(texture, &on(part));
        }
        if self.sharpness() >= GRID && !imp.grows.get() {
            // Half black, half white, so that it shows on every colour.
            let (line, faint) = (self.real(), (((self.sharpness() - GRID) / 6.0).clamp(0.3, 1.0) * 0.22) as f32);
            let seen = seen.on_pixels();
            let area = on(&seen);
            for (from, count, upright) in [(seen.x, seen.w, true), (seen.y, seen.h, false)] {
                for i in 0..=count as i64 {
                    let at = from + i as f64;
                    let put = |by: f64, grey: f32| {
                        let rect = if upright { graphene::Rect::new(((at - cx) * scale + by) as f32, area.y(), line as f32, area.height()) } else { graphene::Rect::new(area.x(), ((at - cy) * scale + by) as f32, area.width(), line as f32) };
                        snapshot.append_color(&gdk::RGBA::new(grey, grey, grey, faint), &rect);
                    };
                    put(-line, 0.0);
                    put(0.0, 1.0);
                }
            }
        }
        snapshot.restore();
    }

    fn gestures(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = c)] self, move |_, x, y| c.imp().pointer.set((x, y))));
        self.add_controller(motion);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        scroll.connect_scroll(glib::clone!(#[weak(rename_to = c)] self, #[upgrade_or] glib::Propagation::Proceed, move |scroll, dx, dy| {
            c.stop();
            let ctrl = scroll.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
            if scroll.unit() == gdk::ScrollUnit::Surface && !ctrl && !c.is_fit() {
                // Two fingers move the paper.
                let (x, y) = turned((dx, dy), -c.imp().turn.get());
                let centre = c.imp().centre.get();
                c.place(c.scale(), (centre.0 + x / c.scale(), centre.1 + y / c.scale()));
            } else {
                let step = if scroll.unit() == gdk::ScrollUnit::Surface { dy * 0.01 } else { dy * 0.18 };
                c.zoom_at(c.scale() * (-step).exp(), c.imp().pointer.get());
            }
            glib::Propagation::Stop
        }));
        self.add_controller(scroll);
        let pinch = gtk::GestureZoom::new();
        let from = std::rc::Rc::new(Cell::new(1.0));
        pinch.connect_begin(glib::clone!(#[weak(rename_to = c)] self, #[strong] from, move |_, _| {
            c.stop();
            from.set(c.scale());
        }));
        pinch.connect_scale_changed(glib::clone!(#[weak(rename_to = c)] self, move |g, by| c.zoom_at(from.get() * by, g.bounding_box_center().unwrap_or(c.middle()))));
        self.add_controller(pinch);
        let drag = gtk::GestureDrag::new();
        let from = std::rc::Rc::new(Cell::new((0.0, 0.0)));
        drag.connect_drag_begin(glib::clone!(#[weak(rename_to = c)] self, #[strong] from, move |_, _, _| {
            c.grab_focus();
            c.stop();
            from.set(c.imp().centre.get());
            if !c.is_fit() {
                c.set_cursor_from_name(Some("grabbing"));
            }
        }));
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = c)] self, move |_, x, y| {
            let (x, y) = turned((x, y), -c.imp().turn.get());
            c.place(c.scale(), (from.get().0 - x / c.scale(), from.get().1 - y / c.scale()));
        }));
        drag.connect_drag_end(glib::clone!(#[weak(rename_to = c)] self, move |_, _, _| c.set_cursor(None)));
        self.add_controller(drag);
        let double = gtk::GestureClick::new();
        double.connect_pressed(glib::clone!(#[weak(rename_to = c)] self, move |_, times, x, y| if times == 2 {
            // Between all of it and its own pixels.
            let own = c.real().max(c.fitting() * 2.0);
            c.glide(if c.is_fit() { own } else { c.fitting() }, (x, y));
        }));
        self.add_controller(double);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn four_quarters_are_none() {
        assert_eq!(super::turned((1.0, 2.0), 1), (-2.0, 1.0));
        assert_eq!(super::turned(super::turned((1.0, 2.0), 1), -1), (1.0, 2.0));
        assert_eq!(super::turned((1.0, 2.0), 6), (-1.0, -2.0));
    }
}
