//! Takes colours out of a picture: the pixels under the pointer large, and a click copies the one in the middle.

use super::canvas::Canvas;
use super::load::{self, Loaded};
use crate::settings;
use crate::ui;
use crate::viewer::Frame;
use crate::viewer::kinds::colours::{self, Patch};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::retouch::Pixels;
use obsidra_core::t;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

/// Pixels on each side of the one in the middle, and how large each is shown.
const AROUND: i32 = 5;
const EACH: f32 = 13.0;
/// Colours that were copied stay in the bar, so many.
const TAKEN: usize = 6;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Lens {
        /// Where the pointer is, and the pixels around it, row by row.
        pub at: Cell<Option<(f64, f64)>>,
        pub pixels: RefCell<Vec<Option<[u8; 4]>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Lens {
        const NAME: &'static str = "ObsidraLens";
        type Type = super::Lens;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Lens {}
    impl WidgetImpl for Lens {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct Lens(ObjectSubclass<imp::Lens>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Lens {
    fn draw(&self, snapshot: &gtk::Snapshot) {
        let (pixels, Some((x, y))) = (self.imp().pixels.borrow(), self.imp().at.get()) else { return };
        let count = 2 * AROUND + 1;
        let Some(Some(middle)) = pixels.get((count * AROUND + AROUND) as usize).copied() else { return };
        let layout = self.create_pango_layout(Some(&settings::get().colour_form.write(middle)));
        let bold = pango::AttrList::new();
        bold.insert(pango::AttrInt::new_weight(pango::Weight::Semibold));
        layout.set_attributes(Some(&bold));
        let (tw, th) = layout.pixel_size();
        let side = count as f32 * EACH;
        let (wide, high) = (side.max(tw as f32 + 24.0), side + 34.0);
        // Beside the pointer, on the side where there is room.
        let (w, h) = (self.width() as f32, self.height() as f32);
        let from = |at: f32, long: f32, all: f32| if at + 22.0 + long <= all { at + 22.0 } else { (at - 22.0 - long).max(4.0) };
        let (left, top) = (from(x as f32, wide, w), from(y as f32, high, h));
        let all = gsk::RoundedRect::from_rect(graphene::Rect::new(left, top, wide, high), 12.0);
        snapshot.append_outset_shadow(&all, &gdk::RGBA::new(0.0, 0.0, 0.0, 0.45), 0.0, 3.0, 0.0, 14.0);
        snapshot.push_rounded_clip(&all);
        let [r, g, b, _] = middle;
        snapshot.append_color(&colours::seen([r, g, b, 255]), all.bounds());
        let area = graphene::Rect::new(left + (wide - side) / 2.0, top, side, side);
        super::canvas::squares(snapshot, &area, &area);
        for (i, colour) in pixels.iter().enumerate() {
            let (col, row) = (i as i32 % count, i as i32 / count);
            // Beyond the edge of the picture there is nothing.
            let colour = colour.map_or(gdk::RGBA::new(0.1, 0.1, 0.1, 1.0), colours::seen);
            snapshot.append_color(&colour, &graphene::Rect::new(area.x() + col as f32 * EACH, area.y() + row as f32 * EACH, EACH, EACH));
        }
        for (grow, colour) in [(1.0, gdk::RGBA::BLACK), (0.0, gdk::RGBA::WHITE)] {
            let one = graphene::Rect::new(area.x() + AROUND as f32 * EACH - grow, area.y() + AROUND as f32 * EACH - grow, EACH + 2.0 * grow, EACH + 2.0 * grow);
            snapshot.append_border(&gsk::RoundedRect::from_rect(one, 0.0), &[1.0 + grow; 4], &[colour; 4]);
        }
        snapshot.save();
        snapshot.translate(&graphene::Point::new(left + (wide - tw as f32) / 2.0, top + side + (34.0 - th as f32) / 2.0));
        snapshot.append_layout(&layout, &colours::ink_on([r, g, b]));
        snapshot.restore();
        snapshot.pop();
    }
}

pub struct Picker {
    frame: Weak<Frame>,
    canvas: Canvas,
    pixels: RefCell<Option<Arc<Pixels>>>,
    size: Cell<(f64, f64)>,
    lens: Lens,
    bar: gtk::Box,
    taken: gtk::Box,
    controllers: RefCell<Vec<gtk::EventController>>,
}

impl Picker {
    /// `leave` is for the button that ends it.
    pub fn new(frame: &Weak<Frame>, canvas: &Canvas, over: &gtk::Overlay, leave: impl Fn() + 'static) -> Rc<Self> {
        let lens: Lens = glib::Object::builder().property("can-target", false).build();
        let bar = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).valign(gtk::Align::Start).css_classes(["over-bar"]).build();
        let picker = Rc::new(Picker { frame: frame.clone(), canvas: canvas.clone(), pixels: RefCell::default(), size: Cell::default(), lens, bar, taken: gtk::Box::builder().spacing(2).build(), controllers: RefCell::default() });
        picker.bar.append(&colours::forms(glib::clone!(#[weak] picker, move || picker.lens.queue_draw())));
        picker.bar.append(&picker.taken);
        let close = ui::icon_button("window-close-symbolic", t!("Stop picking colours (Esc)"));
        close.connect_clicked(move |_| leave());
        picker.bar.append(&close);
        over.add_overlay(&picker.lens);
        over.add_overlay(&picker.bar);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(#[weak] picker, move |_, x, y| picker.aim(Some((x, y)))));
        motion.connect_leave(glib::clone!(#[weak] picker, move |_| picker.aim(None)));
        let click = gtk::GestureClick::new();
        let from = Rc::new(Cell::new((0.0, 0.0)));
        click.connect_pressed(glib::clone!(#[strong] from, move |_, _, x, y| from.set((x, y))));
        // One that was moved on the way dragged the picture.
        click.connect_released(glib::clone!(#[weak] picker, move |_, _, x, y| if (x - from.get().0).hypot(y - from.get().1) < 4.0 { picker.take(x, y) }));
        for one in [motion.upcast::<gtk::EventController>(), click.upcast()] {
            canvas.add_controller(one.clone());
            picker.controllers.borrow_mut().push(one);
        }
        canvas.set_cursor_from_name(Some("crosshair"));
        picker
    }

    /// Another picture, or this one with all its pixels.
    pub fn load(self: &Rc<Self>, path: PathBuf, shown: Loaded) {
        self.pixels.take();
        self.aim(None);
        self.size.set((f64::from(shown.size.0), f64::from(shown.size.1)));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picker)] self, async move {
            let (size, of) = (picker.size.get(), shown.clone());
            let read = gio::spawn_blocking(move || load::colours(&path, &of)).await.ok().flatten();
            if picker.size.get() == size {
                picker.pixels.replace(read);
            }
        }));
    }

    fn at(&self, x: f64, y: f64) -> Option<(i32, i32, Arc<Pixels>)> {
        let pixels = self.pixels.borrow().clone()?;
        let ((px, py), (w, h)) = (self.canvas.under((x, y)), self.size.get());
        Some(((px / w * pixels.wide as f64).floor() as i32, (py / h * pixels.high as f64).floor() as i32, pixels))
    }

    pub fn aim(&self, at: Option<(f64, f64)>) {
        let imp = self.lens.imp();
        let found = at.and_then(|(x, y)| self.at(x, y));
        imp.at.set(at.filter(|_| found.is_some()));
        if let Some((x, y, pixels)) = found {
            let one = |x: i32, y: i32| pixels.colour(usize::try_from(x).ok()?, usize::try_from(y).ok()?);
            // The way it lies on the screen, also when it was turned.
            let turn = |dx: i32, dy: i32| match self.canvas.turned() { 1 => (dy, -dx), 2 => (-dx, -dy), 3 => (-dy, dx), _ => (dx, dy) };
            *imp.pixels.borrow_mut() = (-AROUND..=AROUND).flat_map(|dy| (-AROUND..=AROUND).map(move |dx| turn(dx, dy))).map(|(dx, dy)| one(x + dx, y + dy)).collect();
        }
        self.lens.queue_draw();
    }

    pub fn take(&self, x: f64, y: f64) {
        let Some(colour) = self.at(x, y).and_then(|(x, y, p)| p.colour(usize::try_from(x).ok()?, usize::try_from(y).ok()?)) else { return };
        colours::take(&self.canvas, &self.frame, colour);
        let patch = Patch::new(24, 24);
        patch.set(colour);
        let again = gtk::Button::builder().child(&patch).css_classes(["flat", "swatch"]).tooltip_text(settings::get().colour_form.write(colour)).build();
        let frame = self.frame.clone();
        again.connect_clicked(move |b| colours::take(b, &frame, colour));
        self.taken.prepend(&again);
        while self.taken.observe_children().n_items() as usize > TAKEN {
            self.taken.last_child().inspect(|c| self.taken.remove(c));
        }
    }

    pub fn end(&self, over: &gtk::Overlay) {
        self.controllers.take().iter().for_each(|c| self.canvas.remove_controller(c));
        self.canvas.set_cursor(None);
        over.remove_overlay(&self.lens);
        over.remove_overlay(&self.bar);
    }
}
