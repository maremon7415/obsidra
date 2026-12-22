//! A picture that can be zoomed at the pointer and dragged around.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use std::cell::{Cell, RefCell};
use std::time::Duration;

mod imp {
    use super::*;

    pub struct Picture {
        pub frames: RefCell<Vec<(gdk::Texture, Duration)>>,
        pub now: Cell<usize>,
        /// 1 fits the picture in the widget.
        pub zoom: Cell<f64>,
        /// How far the middle was dragged, in pixels on screen.
        pub shift: Cell<(f64, f64)>,
        pub pointer: Cell<(f64, f64)>,
    }

    impl Default for Picture {
        fn default() -> Self {
            Picture { frames: RefCell::default(), now: Cell::default(), zoom: Cell::new(1.0), shift: Cell::default(), pointer: Cell::default() }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Picture {
        const NAME: &'static str = "ObsidraPicture";
        type Type = super::Picture;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Picture {}
    impl WidgetImpl for Picture {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (80, 320, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let frames = self.frames.borrow();
            let Some((texture, _)) = frames.get(self.now.get()) else { return };
            let (w, h) = (widget.width() as f64, widget.height() as f64);
            let scale = widget.fit() * self.zoom.get();
            let (tw, th) = (texture.width() as f64 * scale, texture.height() as f64 * scale);
            let (dx, dy) = self.shift.get();
            let rect = graphene::Rect::new(((w - tw) / 2.0 + dx) as f32, ((h - th) / 2.0 + dy) as f32, tw as f32, th as f32);
            let one = scale * widget.scale_factor() as f64;
            // Enlarged pixels stay square; anything else is smoothed.
            let filter = if one >= 3.0 { gsk::ScalingFilter::Nearest } else if one < 0.6 { gsk::ScalingFilter::Trilinear } else { gsk::ScalingFilter::Linear };
            snapshot.append_scaled_texture(texture, filter, &rect);
        }
    }
}

glib::wrapper! {
    pub struct Picture(ObjectSubclass<imp::Picture>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Picture {
    pub fn new(frames: Vec<(gdk::Texture, Duration)>) -> Self {
        let picture: Self = glib::Object::builder().property("hexpand", true).property("vexpand", true).property("overflow", gtk::Overflow::Hidden).build();
        let moving = frames.len() > 1;
        picture.imp().frames.replace(frames);
        picture.gestures();
        if moving && crate::ui::animations() {
            picture.play();
        }
        picture
    }

    /// The scale that shows the whole picture without blowing up a small one.
    fn fit(&self) -> f64 {
        self.imp().frames.borrow().first().map_or(1.0, |(t, _)| (self.width() as f64 / t.width() as f64).min(self.height() as f64 / t.height() as f64).min(1.0).max(0.001))
    }

    fn play(&self) {
        let stay = self.imp().frames.borrow()[self.imp().now.get()].1;
        glib::timeout_add_local_once(stay, glib::clone!(#[weak(rename_to = picture)] self, move || {
            let imp = picture.imp();
            imp.now.set((imp.now.get() + 1) % imp.frames.borrow().len());
            picture.queue_draw();
            if picture.root().is_some() {
                picture.play();
            }
        }));
    }

    fn zoom_to(&self, zoom: f64, at: (f64, f64)) {
        let imp = self.imp();
        let old = imp.zoom.get();
        let zoom = zoom.clamp(1.0, 40.0 / self.fit().max(0.05));
        // What is under the pointer stays under it.
        let (cx, cy) = (at.0 - self.width() as f64 / 2.0, at.1 - self.height() as f64 / 2.0);
        let (x, y) = imp.shift.get();
        let k = zoom / old;
        imp.zoom.set(zoom);
        self.shift_to(cx - (cx - x) * k, cy - (cy - y) * k);
    }

    fn shift_to(&self, x: f64, y: f64) {
        let imp = self.imp();
        let scale = self.fit() * imp.zoom.get();
        let size = imp.frames.borrow().first().map_or((0.0, 0.0), |(t, _)| (t.width() as f64 * scale, t.height() as f64 * scale));
        let room = |picture: f64, widget: i32| ((picture - widget as f64) / 2.0).max(0.0);
        let (rx, ry) = (room(size.0, self.width()), room(size.1, self.height()));
        imp.shift.set((x.clamp(-rx, rx), y.clamp(-ry, ry)));
        self.queue_draw();
    }

    fn gestures(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = p)] self, move |_, x, y| p.imp().pointer.set((x, y))));
        self.add_controller(motion);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(glib::clone!(#[weak(rename_to = p)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, _, dy| {
            p.zoom_to(p.imp().zoom.get() * (-dy * 0.18).exp(), p.imp().pointer.get());
            glib::Propagation::Stop
        }));
        self.add_controller(scroll);
        let pinch = gtk::GestureZoom::new();
        let from = std::rc::Rc::new(Cell::new(1.0));
        pinch.connect_begin(glib::clone!(#[weak(rename_to = p)] self, #[strong] from, move |_, _| from.set(p.imp().zoom.get())));
        pinch.connect_scale_changed(glib::clone!(#[weak(rename_to = p)] self, move |g, by| p.zoom_to(from.get() * by, g.bounding_box_center().unwrap_or_default())));
        self.add_controller(pinch);
        let drag = gtk::GestureDrag::new();
        let from = std::rc::Rc::new(Cell::new((0.0, 0.0)));
        drag.connect_drag_begin(glib::clone!(#[weak(rename_to = p)] self, #[strong] from, move |_, _, _| from.set(p.imp().shift.get())));
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = p)] self, move |_, x, y| p.shift_to(from.get().0 + x, from.get().1 + y)));
        self.add_controller(drag);
        let double = gtk::GestureClick::new();
        double.connect_pressed(glib::clone!(#[weak(rename_to = p)] self, move |_, times, x, y| if times == 2 {
            // Between the whole picture and its own pixels.
            let own = (1.0 / p.fit()).max(2.0);
            p.zoom_to(if p.imp().zoom.get() > 1.01 { 1.0 } else { own }, (x, y));
        }));
        self.add_controller(double);
    }
}
