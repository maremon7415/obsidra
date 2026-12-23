//! A surface that scrolls over something larger, and draws only the part that is seen.
//! Pages, sheets and slides share it.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub trait Scene {
    /// How large everything is, for a view of this size.
    fn size(&self, view: (f64, f64)) -> (f64, f64);
    /// Draws what is seen with the corner of the view at `at`.
    fn draw(&self, snapshot: &gtk::Snapshot, at: (f64, f64), view: (f64, f64));
    /// Where to be when the view went from `old` to `new`; None to stay.
    fn resized(&self, _old: (f64, f64), _new: (f64, f64), _at: (f64, f64)) -> Option<(f64, f64)> {
        None
    }
}

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::Plane)]
    pub struct Plane {
        #[property(get, set = Self::set_hadjustment, nullable, override_interface = gtk::Scrollable)]
        pub hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        pub vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        pub vscroll_policy: Cell<gtk::ScrollablePolicy>,
        pub scene: RefCell<Option<Weak<dyn Scene>>>,
        /// Where to be once everything has its new size.
        pub wanted: Cell<Option<(f64, f64)>>,
        pub drift: Cell<(f64, f64)>,
    }

    impl Default for Plane {
        fn default() -> Self {
            Plane {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                scene: RefCell::default(),
                wanted: Cell::default(),
                drift: Cell::default(),
            }
        }
    }

    impl Plane {
        fn follow(&self, new: &Option<gtk::Adjustment>) {
            if let Some(a) = new {
                a.connect_value_changed(glib::clone!(#[weak(rename_to = plane)] self.obj(), move |_| plane.queue_draw()));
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

        pub fn scene(&self) -> Option<Rc<dyn Scene>> {
            self.scene.borrow().as_ref().and_then(Weak::upgrade)
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Plane {
        const NAME: &'static str = "ObsidraPlane";
        type Type = super::Plane;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("plane");
            class.set_accessible_role(gtk::AccessibleRole::Document);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for Plane {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl ScrollableImpl for Plane {}

    impl WidgetImpl for Plane {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (60, 400, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let Some(scene) = self.scene() else { return };
            let view = (width as f64, height as f64);
            let size = scene.size(view);
            let page = |a: &RefCell<Option<gtk::Adjustment>>| a.borrow().as_ref().map_or(0.0, |a| a.page_size());
            let old = (page(&self.hadjustment), page(&self.vadjustment));
            let wanted = self.wanted.take().or_else(|| if old.0 > 0.0 && old != view { scene.resized(old, view, self.obj().at()) } else { None });
            for (a, view, size, wanted) in [(&self.hadjustment, view.0, size.0, wanted.map(|w| w.0)), (&self.vadjustment, view.1, size.1, wanted.map(|w| w.1))] {
                let Some(a) = a.borrow().clone() else { continue };
                let upper = size.max(view).round();
                a.configure(wanted.unwrap_or(a.value()).clamp(0.0, upper - view).round(), 0.0, upper, 48.0, view * 0.9, view);
            }
            let mut child = self.obj().first_child();
            while let Some(c) = child {
                if let Some(popover) = c.downcast_ref::<gtk::Popover>() {
                    popover.present();
                }
                child = c.next_sibling();
            }
            self.obj().queue_draw();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let plane = self.obj();
            if let Some(scene) = self.scene() {
                scene.draw(snapshot, plane.at(), plane.view());
            }
        }
    }
}

glib::wrapper! {
    pub struct Plane(ObjectSubclass<imp::Plane>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl Plane {
    pub fn new() -> Self {
        glib::Object::builder().property("hexpand", true).property("vexpand", true).property("focusable", true).property("overflow", gtk::Overflow::Hidden).build()
    }

    pub fn set_scene(&self, scene: Weak<dyn Scene>) {
        self.imp().scene.replace(Some(scene));
        self.queue_allocate();
    }

    /// Where the view is.
    pub fn at(&self) -> (f64, f64) {
        (self.hadjustment().map_or(0.0, |a| a.value()), self.vadjustment().map_or(0.0, |a| a.value()))
    }

    pub fn view(&self) -> (f64, f64) {
        (self.width() as f64, self.height() as f64)
    }

    /// Scrolls there, also when it only becomes possible with sizes that are not set yet.
    pub fn go(&self, x: f64, y: f64) {
        self.imp().wanted.set(Some((x, y)));
        self.queue_allocate();
    }

    pub fn by(&self, x: f64, y: f64) {
        for (a, by) in [(self.hadjustment(), x), (self.vadjustment(), y)] {
            if let Some(a) = a.filter(|_| by != 0.0) {
                a.set_value((a.value() + by).clamp(0.0, (a.upper() - a.page_size()).max(0.0)));
            }
        }
    }

    /// Goes on scrolling while something is dragged past an edge; calls `then` after every step. Zero stops it.
    pub fn drift(&self, x: f64, y: f64, then: impl Fn() + 'static) {
        let was = self.imp().drift.replace((x, y));
        if was != (0.0, 0.0) || (x, y) == (0.0, 0.0) {
            return;
        }
        self.add_tick_callback(move |plane, _| {
            let (x, y) = plane.imp().drift.get();
            if (x, y) == (0.0, 0.0) {
                return glib::ControlFlow::Break;
            }
            plane.by(x, y);
            then();
            glib::ControlFlow::Continue
        });
    }

    /// How far a pointer is over the edge, as a speed.
    pub fn past(&self, x: f64, y: f64) -> (f64, f64) {
        let one = |v: f64, most: f64| (if v < 0.0 { v } else { (v - most).max(0.0) } * 0.25).clamp(-60.0, 60.0);
        (one(x, self.width() as f64), one(y, self.height() as f64))
    }

    /// Ctrl and the wheel, and two fingers. `zoom` gets a factor and the point to keep.
    pub fn on_zoom(&self, zoom: impl Fn(f64, (f64, f64)) + 'static) {
        let zoom = Rc::new(zoom);
        let pointer = Rc::new(Cell::new((0.0, 0.0)));
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[strong] pointer, move |_, x, y| pointer.set((x, y))));
        self.add_controller(motion);
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        wheel.connect_scroll(glib::clone!(#[strong] zoom, move |w, _, dy| {
            if !w.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            zoom((-dy * 0.1).exp(), pointer.get());
            glib::Propagation::Stop
        }));
        self.add_controller(wheel);
        let pinch = gtk::GestureZoom::new();
        let last = Rc::new(Cell::new(1.0));
        pinch.connect_begin(glib::clone!(#[strong] last, move |_, _| last.set(1.0)));
        pinch.connect_scale_changed(move |g, all| {
            let by = all / last.replace(all);
            zoom(by, g.bounding_box_center().unwrap_or_default());
        });
        self.add_controller(pinch);
    }
}
