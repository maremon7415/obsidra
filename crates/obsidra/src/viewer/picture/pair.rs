//! Two pictures to compare: under one slider or side by side, always at the same place and the same size.

use super::canvas::Canvas;
use super::load::{self, How, Loaded};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::{Cancel, t};
use std::cell::{Cell, OnceCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// Between the two when they stand side by side.
const GAP: i32 = 2;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Pair {
        pub both: OnceCell<[Canvas; 2]>,
        pub beside: Cell<bool>,
        /// Where the edge between them is, from 0 to 1.
        pub at: Cell<f64>,
        /// One of them follows the other just now.
        pub busy: Cell<bool>,
        pub cancel: Cancel,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Pair {
        const NAME: &'static str = "ObsidraPair";
        type Type = super::Pair;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Slider);
        }
    }

    impl ObjectImpl for Pair {
        fn dispose(&self) {
            self.cancel.cancel();
            self.both.get().into_iter().flatten().for_each(|c| c.unparent());
        }
    }

    impl WidgetImpl for Pair {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (80, 320, -1, -1)
        }

        fn size_allocate(&self, w: i32, h: i32, _: i32) {
            let Some([a, b]) = self.both.get() else { return };
            // The second only follows when it has its new size too.
            self.busy.set(true);
            if self.beside.get() {
                let half = ((w - GAP) / 2).max(1);
                a.size_allocate(&gdk::Rectangle::new(0, 0, half, h), -1);
                b.size_allocate(&gdk::Rectangle::new(w - half, 0, half, h), -1);
            } else {
                [a, b].into_iter().for_each(|c| c.size_allocate(&gdk::Rectangle::new(0, 0, w, h), -1));
            }
            self.busy.set(false);
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (widget, Some([a, b])) = (self.obj(), self.both.get()) else { return };
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            if self.beside.get() {
                widget.snapshot_child(a, snapshot);
                widget.snapshot_child(b, snapshot);
                return;
            }
            let edge = widget.edge();
            for (canvas, clip) in [(a, graphene::Rect::new(0.0, 0.0, edge, h)), (b, graphene::Rect::new(edge, 0.0, w - edge, h))] {
                snapshot.push_clip(&clip);
                widget.snapshot_child(canvas, snapshot);
                snapshot.pop();
            }
            let frame = widget.frame();
            let white = gdk::RGBA::WHITE;
            let shade = gdk::RGBA::new(0.0, 0.0, 0.0, 0.35);
            snapshot.append_color(&shade, &graphene::Rect::new(edge - 2.0, frame.y(), 4.0, frame.height()));
            snapshot.append_color(&white, &graphene::Rect::new(edge - 1.0, frame.y(), 2.0, frame.height()));
            let (r, mid) = (17.0, frame.y() + frame.height() / 2.0);
            let knob = gsk::RoundedRect::from_rect(graphene::Rect::new(edge - r, mid - r, 2.0 * r, 2.0 * r), r);
            snapshot.append_outset_shadow(&knob, &shade, 0.0, 1.0, 0.0, 6.0);
            snapshot.push_rounded_clip(&knob);
            snapshot.append_color(&white, knob.bounds());
            snapshot.pop();
            let arrows = gsk::PathBuilder::new();
            for side in [-1.0, 1.0] {
                arrows.move_to(edge + side * 4.5, mid - 5.0);
                arrows.line_to(edge + side * 9.5, mid);
                arrows.line_to(edge + side * 4.5, mid + 5.0);
            }
            let stroke = gsk::Stroke::new(2.0);
            stroke.set_line_cap(gsk::LineCap::Round);
            stroke.set_line_join(gsk::LineJoin::Round);
            snapshot.append_stroke(&arrows.to_path(), &stroke, &gdk::RGBA::new(0.1, 0.12, 0.13, 1.0));
        }
    }
}

glib::wrapper! {
    pub struct Pair(ObjectSubclass<imp::Pair>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Pair {
    fn new(both: [(PathBuf, Loaded); 2]) -> Self {
        let pair: Self = glib::Object::builder().property("hexpand", true).property("vexpand", true).property("overflow", gtk::Overflow::Hidden).build();
        pair.imp().at.set(0.5);
        let longest = both.iter().map(|b| b.1.size.0.max(b.1.size.1)).max().unwrap_or(1);
        let canvases = [Canvas::new(), Canvas::new()];
        for (canvas, (path, loaded)) in canvases.iter().zip(both) {
            canvas.set_parent(&pair);
            // The smaller of two versions of a picture is shown as large as the other.
            canvas.imp().stretch.set(f64::from(longest) / f64::from(loaded.size.0.max(loaded.size.1).max(1)));
            canvas.show(loaded.base.clone(), loaded.size, loaded.alpha, loaded.how == How::Drawn);
            let view = Rc::new(Cell::new(0u32));
            canvas.on_view(glib::clone!(#[weak] pair, #[weak] canvas, move || {
                if !pair.imp().busy.replace(true) {
                    if let Some(other) = pair.imp().both.get().and_then(|b| b.iter().find(|c| **c != canvas)) {
                        other.follow(&canvas);
                    }
                    pair.imp().busy.set(false);
                    pair.queue_draw();
                }
                let now = view.get().wrapping_add(1);
                view.set(now);
                let (view, path, loaded) = (view.clone(), path.clone(), loaded.clone());
                glib::timeout_add_local_once(Duration::from_millis(70), move || if view.get() == now && !pair.imp().cancel.is_cancelled() {
                    sharpen(&canvas, path, loaded, pair.imp().cancel.clone());
                });
            }));
        }
        let _ = pair.imp().both.set(canvases);
        pair.connect();
        pair.move_to(0.5);
        pair
    }

    fn connect(&self) {
        let drag = gtk::GestureDrag::new();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        drag.connect_drag_begin(glib::clone!(#[weak(rename_to = pair)] self, move |drag, x, _| {
            // With all of it in sight there is nothing else to drag.
            if pair.takes(x) || (!pair.imp().beside.get() && pair.imp().both.get().is_some_and(|b| b[0].is_fit())) {
                drag.set_state(gtk::EventSequenceState::Claimed);
                pair.place(x);
            } else {
                drag.set_state(gtk::EventSequenceState::Denied);
            }
        }));
        drag.connect_drag_update(glib::clone!(#[weak(rename_to = pair)] self, move |d, x, _| if let Some((from, _)) = d.start_point() { pair.place(from + x) }));
        self.add_controller(drag);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak(rename_to = pair)] self, move |_, x, _| pair.set_cursor_from_name(pair.takes(x).then_some("ew-resize"))));
        self.add_controller(motion);
    }

    /// Whether a press here is meant for the edge.
    fn takes(&self, x: f64) -> bool {
        !self.imp().beside.get() && (x - f64::from(self.edge())).abs() < 18.0
    }

    fn place(&self, x: f64) {
        let frame = self.frame();
        self.move_to((x - f64::from(frame.x())) / f64::from(frame.width().max(1.0)));
    }

    fn edge(&self) -> f32 {
        let frame = self.frame();
        frame.x() + frame.width() * self.imp().at.get() as f32
    }

    /// What of the widget the two pictures take.
    fn frame(&self) -> graphene::Rect {
        let Some([a, b]) = self.imp().both.get() else { return graphene::Rect::zero() };
        a.covers().union(&b.covers())
    }

    fn move_to(&self, at: f64) {
        let at = at.clamp(0.0, 1.0);
        self.imp().at.set(at);
        self.update_property(&[gtk::accessible::Property::ValueNow((at * 100.0).round())]);
        self.queue_draw();
    }
}

fn sharpen(canvas: &Canvas, path: PathBuf, loaded: Loaded, cancel: Cancel) {
    let Some((want, needed)) = canvas.lacks(&loaded) else { return };
    let canvas = canvas.clone();
    glib::spawn_future_local(async move {
        if let Ok(Some((part, texture))) = gio::spawn_blocking(move || load::part(&path, &loaded, want, needed, &cancel)).await {
            canvas.set_sharp(part, texture);
        }
    });
}

/// The two with their names, a switch between the two ways to see them, and what the arrow keys do.
pub fn widget(both: [(PathBuf, Loaded); 2], names: [&str; 2]) -> (gtk::Widget, Rc<dyn Fn(i32)>) {
    let pair = Pair::new(both);
    pair.update_property(&[gtk::accessible::Property::Label(t!("How much of the left picture shows")), gtk::accessible::Property::ValueMin(0.0), gtk::accessible::Property::ValueMax(100.0)]);
    let over = gtk::Overlay::builder().child(&pair).build();
    for (name, side) in names.into_iter().zip([gtk::Align::Start, gtk::Align::End]) {
        over.add_overlay(&gtk::Label::builder().label(name).halign(side).valign(gtk::Align::Start).ellipsize(pango::EllipsizeMode::Middle).max_width_chars(28).css_classes(["tab-name"]).can_target(false).build());
    }
    let ways = gtk::Box::builder().halign(gtk::Align::Center).valign(gtk::Align::End).css_classes(["over-bar"]).build();
    let slider = gtk::ToggleButton::builder().label(t!("Slider")).active(true).css_classes(["flat"]).build();
    let beside = gtk::ToggleButton::builder().label(t!("Side by side")).group(&slider).css_classes(["flat"]).build();
    ways.append(&slider);
    ways.append(&beside);
    beside.connect_toggled(glib::clone!(#[weak] pair, move |b| {
        pair.imp().beside.set(b.is_active());
        pair.queue_resize();
    }));
    over.add_overlay(&ways);
    let turn = glib::clone!(#[weak] pair, move |by: i32| pair.move_to(pair.imp().at.get() + f64::from(by) * 0.05));
    (over.upcast(), Rc::new(turn))
}
