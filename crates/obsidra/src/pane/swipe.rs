//! Two fingers sideways on a touchpad go back and forward, as in a browser: an arrow comes in with the fingers, and
//! where they lift decides.

use super::Pane;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How far the fingers go until lifting them counts, in pixels.
const ENOUGH: f64 = 140.0;
/// Below this nobody can tell where they are heading.
const HEADING: f64 = 10.0;
/// A flick counts sooner, from this many pixels in a millisecond.
const FLICK: f64 = 0.7;
const SIZE: i32 = 44;

#[derive(Clone, Copy, PartialEq)]
enum Now {
    /// Not known yet which way.
    Starting,
    /// None of our business: up and down, or the columns can still move.
    Theirs,
    Back,
    Forward,
}

struct Swipe {
    now: Cell<Now>,
    /// The edge the arrow comes from is the left one.
    left: Cell<bool>,
    /// What the fingers did so far, right and down.
    gone: Cell<(f64, f64)>,
    /// Where the arrow is: 0 out of sight, 1 where lifting counts.
    part: Cell<f64>,
    /// The last steps: when, and how much.
    pace: RefCell<Vec<(u32, f64)>>,
    arrow: gtk::Image,
    over: gtk::Overlay,
    ending: RefCell<Option<adw::TimedAnimation>>,
}

impl Swipe {
    fn show(&self, part: f64) {
        self.part.set(part);
        self.arrow.set_visible(part > 0.0);
        if part >= 1.0 { self.arrow.add_css_class("ready") } else { self.arrow.remove_css_class("ready") }
        self.over.queue_allocate();
    }

    /// From outside the edge to well inside it, and past that against a growing resistance.
    fn place(&self) -> gdk::Rectangle {
        let (width, height, size) = (self.over.width(), self.over.height(), f64::from(SIZE));
        let part = self.part.get();
        let x = part.min(1.0) * (size + 18.0) - size + 26.0 * (1.0 - (-(part - 1.0).max(0.0)).exp());
        let x = if self.left.get() { x } else { f64::from(width) - x - size };
        gdk::Rectangle::new(x.round() as i32, (height - SIZE) / 2, SIZE, SIZE)
    }

    /// Lets the arrow go: out where it came from, or away on the spot.
    fn end(self: &Rc<Self>, done: bool) {
        let from = self.part.get();
        let target = adw::CallbackAnimationTarget::new(glib::clone!(#[weak(rename_to = swipe)] self, move |left| {
            if done { swipe.arrow.set_opacity(left) } else { swipe.show(from * left) }
        }));
        let ending = adw::TimedAnimation::builder().widget(&self.arrow).value_from(1.0).value_to(0.0).duration(200).easing(adw::Easing::EaseOutCubic).target(&target).build();
        ending.connect_done(glib::clone!(#[weak(rename_to = swipe)] self, move |_| swipe.show(0.0)));
        ending.play();
        self.ending.replace(Some(ending));
    }
}

/// Pixels in a millisecond at the end. Fingers that rested before they lifted have none.
fn speed(pace: &[(u32, f64)], now: u32) -> f64 {
    let last = &pace[pace.partition_point(|s| now.saturating_sub(s.0) > 90)..];
    match last {
        [first, rest @ .., end] => (rest.iter().map(|s| s.1).sum::<f64>() + end.1) / f64::from(end.0.saturating_sub(first.0).max(8)),
        _ => 0.0,
    }
}

/// What lifting the fingers means at this part of the way and this speed towards it.
fn counts(part: f64, speed: f64) -> bool {
    if part >= 1.0 { speed > -FLICK / 2.0 } else { part > 0.25 && speed > FLICK }
}

impl Pane {
    /// Puts the listing under the arrow.
    pub(super) fn watch_swipes(&self) -> gtk::Overlay {
        let arrow = gtk::Image::builder().css_classes(["swipe"]).can_target(false).visible(false).build();
        let over = gtk::Overlay::builder().child(&self.imp().stage).build();
        over.add_overlay(&arrow);
        let swipe = Rc::new(Swipe { now: Cell::new(Now::Theirs), left: Cell::default(), gone: Cell::default(), part: Cell::default(), pace: RefCell::default(), arrow, over: over.clone(), ending: RefCell::default() });
        over.connect_get_child_position(glib::clone!(#[weak] swipe, #[upgrade_or] None, move |_, _| Some(swipe.place())));

        // Touchpads alone tell when fingers come and lift.
        let fingers = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        fingers.set_propagation_phase(gtk::PropagationPhase::Capture);
        fingers.connect_scroll_begin(glib::clone!(#[strong] swipe, move |_| {
            if let Some(ending) = swipe.ending.take() {
                ending.pause();
            }
            swipe.show(0.0);
            swipe.arrow.set_opacity(1.0);
            swipe.gone.set((0.0, 0.0));
            swipe.pace.borrow_mut().clear();
            swipe.now.set(Now::Starting);
        }));
        fingers.connect_scroll(glib::clone!(#[weak(rename_to = pane)] self, #[strong] swipe, #[upgrade_or] glib::Propagation::Proceed, move |fingers, dx, dy| {
            if swipe.now.get() == Now::Starting && fingers.current_event_state().intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK) {
                swipe.now.set(Now::Theirs);
            }
            if swipe.now.get() == Now::Theirs {
                return glib::Propagation::Proceed;
            }
            let (x, y) = swipe.gone.get();
            let (x, y) = (x + dx, y + dy);
            swipe.gone.set((x, y));
            if swipe.now.get() == Now::Starting {
                if x.hypot(y) < HEADING {
                    return glib::Propagation::Proceed;
                }
                let back = (x < 0.0) == (pane.direction() != gtk::TextDirection::Rtl);
                let can = if back { pane.can_back() } else { pane.can_forward() };
                if x.abs() < 2.0 * y.abs() || !can || pane.can_slide(x < 0.0) {
                    swipe.now.set(Now::Theirs);
                    return glib::Propagation::Proceed;
                }
                swipe.now.set(if back { Now::Back } else { Now::Forward });
                swipe.left.set(x < 0.0);
                swipe.arrow.set_icon_name(Some(if back { "go-previous-symbolic" } else { "go-next-symbolic" }));
                swipe.gone.set((0.0, 0.0));
                return glib::Propagation::Stop;
            }
            let way = if swipe.left.get() { -1.0 } else { 1.0 };
            swipe.pace.borrow_mut().push((fingers.current_event_time(), dx * way));
            swipe.show((x * way / ENOUGH).max(0.0));
            glib::Propagation::Stop
        }));
        fingers.connect_scroll_end(glib::clone!(#[weak(rename_to = pane)] self, #[strong] swipe, move |fingers| {
            let now = swipe.now.replace(Now::Theirs);
            if !matches!(now, Now::Back | Now::Forward) {
                return;
            }
            let done = counts(swipe.part.get(), speed(&swipe.pace.borrow(), fingers.current_event_time()));
            swipe.end(done);
            match now {
                Now::Back if done => pane.back(),
                Now::Forward if done => pane.forward(),
                _ => {}
            }
        }));
        over.add_controller(fingers);
        over
    }

    /// Something in here can still move that way by itself.
    fn can_slide(&self, left: bool) -> bool {
        let imp = self.imp();
        let across = imp.strip.borrow().as_ref().map_or_else(|| imp.scroller.hadjustment(), |s| s.scroller.hadjustment());
        if left { across.value() > across.lower() + 0.5 } else { across.value() + across.page_size() < across.upper() - 0.5 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifting() {
        assert_eq!(speed(&[(100, 9.0), (110, 10.0), (120, 10.0)], 125), 1.0);
        assert_eq!(speed(&[(100, 9.0), (110, 10.0)], 400), 0.0);
        assert!(counts(1.0, 0.0) && counts(1.4, -0.1) && counts(0.4, 1.0));
        // Too short, slowly there, or on the way back again.
        assert!(!counts(0.1, 3.0) && !counts(0.9, 0.2) && !counts(1.2, -1.0));
    }
}
