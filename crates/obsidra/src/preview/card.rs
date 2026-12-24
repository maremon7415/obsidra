//! The card of the quick look: a small window over the list, as large as what is in it needs.

use super::*;

/// How much room the contents would like, in the units of the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    wide: f32,
    high: f32,
    /// A picture keeps its shape when the window is too small for it.
    shape: bool,
}

impl Room {
    /// Before anything was read, and when nothing says more.
    pub const USUAL: Room = Room::new(560.0, 380.0);
    pub const TWO: Room = Room::new(1280.0, 860.0);

    const fn new(wide: f32, high: f32) -> Self {
        Room { wide, high, shape: false }
    }

    /// `scale` is how many dots of the screen make one unit.
    fn picture((wide, high): (i32, i32), scale: i32) -> Self {
        let scale = scale.max(1) as f32;
        let (wide, high) = (wide.max(1) as f32 / scale, high.max(1) as f32 / scale);
        let by = (860.0 / wide).min(640.0 / high).min(1.0);
        Room { wide: wide * by, high: high * by, shape: true }
    }

    /// A film never comes up larger than a good look at it needs.
    pub fn film((wide, high): (i32, i32)) -> Self {
        let (wide, high) = (wide.max(1) as f32, high.max(1) as f32);
        let by = (720.0 / wide).min(520.0 / high);
        Room { wide: wide * by, high: high * by, shape: true }
    }

    /// What the name and what is already known about the file promise.
    pub fn guess(entry: &Entry, scale: i32) -> Self {
        let pixels = meta::known(entry, Need::NOTHING).and_then(|m| m.pixels).map(|(w, h)| (w as i32, h as i32));
        match (meta::medium(entry), pixels) {
            (Some(Medium::Picture), Some(size)) => Room::picture(size, scale),
            (Some(Medium::Film), size) => Room::film(size.unwrap_or((16, 9))),
            (Some(Medium::Sound), _) => Room::SOUND,
            _ if entry.is_dir() => Room::new(440.0, 320.0),
            _ => Room::USUAL,
        }
    }

    const SOUND: Room = Room::new(460.0, 190.0);

    pub fn of(shown: &Shown, scale: i32) -> Option<Self> {
        Some(match shown {
            Shown::Picture(loaded) if loaded.how == load::How::Drawn => Room::film(loaded.size),
            Shown::Picture(loaded) => Room::picture(loaded.size, scale),
            Shown::Text(styled) => Room::text(&styled.text, styled.prose),
            Shown::Pages { sizes, .. } => {
                let [wide, high] = sizes.first().copied().unwrap_or([210.0, 297.0]);
                let shape = high / wide.max(1.0);
                if shape > 1.0 { Room::new(620.0, (620.0 * shape).min(800.0)) } else { Room::new(860.0, 860.0 * shape + 24.0) }
            }
            Shown::Office => Room::new(780.0, 640.0),
            Shown::Own(_) => Room::new(760.0, 560.0),
            Shown::Font(_) => Room::new(640.0, 480.0),
            Shown::Names { rows, .. } => Room::new(440.0, (rows.len() as f32 * 27.0 + 40.0).clamp(150.0, 480.0)),
            Shown::Media { video: false, .. } => Room::SOUND,
            // Its size comes with the first picture.
            Shown::Media { .. } => return None,
            Shown::Refused(_) | Shown::Missing(_) | Shown::Nothing(_) => Room::new(440.0, 210.0),
            Shown::Details(_) | Shown::About(_) => return None,
        })
    }

    /// Five colours in a row, and about 24 bytes for each of them.
    pub fn palette(bytes: u64) -> Self {
        Room::new(760.0, (bytes.div_ceil(120) as f32 * 136.0 + 40.0).clamp(180.0, 560.0))
    }

    /// Short notes get a small card, long ones a page.
    fn text(text: &str, prose: bool) -> Self {
        const LINES: usize = 40;
        if prose {
            let lines: usize = text.lines().take(LINES).map(|l| l.chars().take(4000).count() / 84 + 1).sum();
            return Room::new(620.0, (lines as f32 * 22.0 + 48.0).clamp(130.0, 640.0));
        }
        let (mut lines, mut longest) = (0, 0);
        for line in text.lines().take(LINES) {
            lines += 1;
            longest = longest.max(line.chars().take(120).count());
        }
        Room::new((longest as f32 * 8.0 + 60.0).clamp(460.0, 860.0), (lines as f32 * 19.0 + 40.0).clamp(130.0, 640.0))
    }

    fn within(self, (wide, high): (f32, f32)) -> (f32, f32) {
        if self.shape {
            // The list stays in sight around a picture.
            let (wide, high) = (wide * 0.86, high * 0.86);
            let by = (wide / self.wide).min(high / self.high).min(1.0);
            // Below this there is no place for the name and the buttons.
            return ((self.wide * by).max(420.0).min(wide), (self.high * by).max(160.0).min(high));
        }
        (self.wide.min(wide), self.high.min(high))
    }
}

mod imp {
    use super::*;

    /// Dims the window and flies its card out of the selected row.
    pub struct Sheet {
        pub open: Cell<f64>,
        pub from: Cell<Option<graphene::Rect>>,
        pub card: OnceCell<gtk::Widget>,
        /// The parts of the card around the contents.
        pub around: OnceCell<Vec<gtk::Widget>>,
        pub room: Cell<Room>,
        /// The card grows from here to what `room` asks for.
        pub was: Cell<(f32, f32)>,
        pub is: Cell<(f32, f32)>,
        pub grown: Cell<f32>,
        pub growing: OnceCell<adw::TimedAnimation>,
        /// How far it was pulled away from the middle.
        pub pulled: Cell<(f32, f32)>,
    }

    impl Default for Sheet {
        fn default() -> Self {
            Sheet {
                open: Cell::default(),
                from: Cell::default(),
                card: OnceCell::new(),
                around: OnceCell::new(),
                room: Cell::new(Room::USUAL),
                was: Cell::default(),
                is: Cell::default(),
                grown: Cell::new(1.0),
                growing: OnceCell::new(),
                pulled: Cell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sheet {
        const NAME: &'static str = "ObsidraSheet";
        type Type = super::Sheet;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Dialog);
        }
    }

    impl ObjectImpl for Sheet {
        fn dispose(&self) {
            if let Some(card) = self.card.get() {
                card.unparent();
            }
        }
    }

    impl WidgetImpl for Sheet {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // It takes what the window has, and never asks the window for more.
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let Some(card) = self.card.get() else { return };
            let edge = if width < 560 { 10.0 } else { 24.0 };
            let most = (width as f32 - 2.0 * edge, height as f32 - 2.0 * edge);
            let around: i32 = self.around.get().into_iter().flatten().filter(|w| w.is_visible()).map(|w| w.measure(gtk::Orientation::Vertical, -1).1).sum();
            let around = around as f32;
            let (wide, high) = self.room.get().within((most.0, (most.1 - around).max(1.0)));
            let least = card.measure(gtk::Orientation::Horizontal, -1).0 as f32;
            let (was, grown) = (self.was.get(), self.grown.get());
            let mid = |a: f32, b: f32| a + (b - a) * grown;
            let wide = mid(was.0, wide.max(least)).max(least);
            let high = mid(was.1, high + around).max(card.measure(gtk::Orientation::Vertical, wide as i32).0 as f32);
            self.is.set((wide, high));
            let free = ((width as f32 - wide) / 2.0, (height as f32 - high) / 2.0);
            let pulled = self.pulled.get();
            let place = |free: f32, by: f32| (free + by).clamp(8.0_f32.min(free), (2.0 * free - 8.0).max(free));
            let at = graphene::Point::new(place(free.0, pulled.0).round(), place(free.1, pulled.1).round());
            card.allocate(wide.round() as i32, high.round() as i32, -1, Some(gsk::Transform::new().translate(&at)));
        }

        #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let open = self.open.get() as f32;
            let full = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            let scrim = widget.style_context().lookup_color("quick_scrim").unwrap_or(gdk::RGBA::new(0.0, 0.0, 0.0, 0.2));
            snapshot.append_color(&scrim.with_alpha(scrim.alpha() * open.clamp(0.0, 1.0)), &full);
            let Some(card) = self.card.get() else { return };
            if open >= 1.0 {
                return widget.snapshot_child(card, snapshot);
            }
            let Some(to) = card.compute_bounds(&*widget) else { return };
            let from = self.from.get().unwrap_or(graphene::Rect::new(to.x() + to.width() * 0.04, to.y() + to.height() * 0.04, to.width() * 0.92, to.height() * 0.92));
            // A row is far flatter than the card: it grows evenly from the row's middle instead of stretching.
            let start = (from.width() / to.width()).min(from.height() / to.height()).clamp(0.25, 0.96);
            let scale = start + (1.0 - start) * open;
            let mid = |a: f32, b: f32| a + (b - a) * open;
            let (x, y) = (mid(from.center().x(), to.center().x()), mid(from.center().y(), to.center().y()));
            snapshot.push_opacity((open as f64 * 1.6).clamp(0.0, 1.0));
            let place = gsk::Transform::new()
                .translate(&graphene::Point::new(x, y))
                .scale(scale, scale)
                .translate(&graphene::Point::new(-to.center().x(), -to.center().y()));
            snapshot.save();
            snapshot.transform(Some(&place));
            widget.snapshot_child(card, snapshot);
            snapshot.restore();
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Sheet(ObjectSubclass<imp::Sheet>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Sheet {
    /// `around` are the parts of the card that stand above and below its contents; the first one can be pulled.
    pub fn new(card: &impl IsA<gtk::Widget>, around: Vec<gtk::Widget>) -> Self {
        let sheet: Sheet = glib::Object::builder().property("visible", false).property("focusable", true).build();
        let imp = sheet.imp();
        card.set_parent(&sheet);
        let _ = imp.card.set(card.clone().upcast());
        if let Some(head) = around.first() {
            sheet.pull_by(head);
        }
        let _ = imp.around.set(around);
        let growing = adw::TimedAnimation::builder()
            .widget(&sheet)
            .value_from(0.0)
            .value_to(1.0)
            .duration(170)
            .easing(adw::Easing::EaseOutCubic)
            .target(&adw::CallbackAnimationTarget::new(glib::clone!(#[weak] sheet, move |v| {
                sheet.imp().grown.set(v as f32);
                sheet.queue_allocate();
            })))
            .build();
        let _ = imp.growing.set(growing);
        sheet
    }

    pub fn open(&self) -> f64 {
        self.imp().open.get()
    }

    pub fn set_open(&self, open: f64) {
        self.imp().open.set(open);
        self.queue_draw();
    }

    /// Where the card comes from, and that it stands in the middle again.
    pub fn come_from(&self, row: Option<graphene::Rect>) {
        self.imp().from.set(row);
        self.imp().pulled.take();
    }

    pub fn ask(&self, room: Room) {
        let imp = self.imp();
        if imp.room.replace(room) == room {
            return;
        }
        let growing = imp.growing.get().expect("built with the sheet");
        if !self.is_visible() || self.open() < 0.3 {
            growing.reset();
            imp.grown.set(1.0);
            self.queue_allocate();
            return;
        }
        // From where it is now, also in the middle of growing.
        imp.was.set(imp.is.get());
        growing.reset();
        growing.play();
    }

    /// Whether this place is on the card.
    pub fn holds(&self, x: f64, y: f64) -> bool {
        self.imp().card.get().and_then(|c| c.compute_bounds(self)).is_none_or(|b| b.contains_point(&graphene::Point::new(x as f32, y as f32)))
    }

    fn pull_by(&self, head: &gtk::Widget) {
        let pull = gtk::GestureDrag::new();
        let from = Rc::new(Cell::new((0.0, 0.0, 0.0, 0.0)));
        // Measured on the sheet: the head moves along with the pointer.
        let at = |gesture: &gtk::GestureDrag, sheet: &Sheet, x: f64, y: f64| {
            let head = gesture.widget()?;
            head.compute_point(sheet, &graphene::Point::new(x as f32, y as f32)).map(|p| (p.x(), p.y()))
        };
        pull.connect_drag_begin(glib::clone!(#[weak(rename_to = sheet)] self, #[strong] from, move |g, x, y| if let Some(p) = at(g, &sheet, x, y) {
            let pulled = sheet.imp().pulled.get();
            from.set((p.0, p.1, pulled.0, pulled.1));
        }));
        pull.connect_drag_update(glib::clone!(#[weak(rename_to = sheet)] self, move |g, dx, dy| {
            let Some((x, y)) = g.start_point() else { return };
            let Some(p) = at(g, &sheet, x + dx, y + dy) else { return };
            let (x, y, was_x, was_y) = from.get();
            if g.current_button() == gdk::BUTTON_PRIMARY && (p.0 - x).abs() + (p.1 - y).abs() > 6.0 {
                g.set_state(gtk::EventSequenceState::Claimed);
            }
            sheet.imp().pulled.set((was_x + p.0 - x, was_y + p.1 - y));
            sheet.queue_allocate();
        }));
        head.add_controller(pull);
    }
}

#[cfg(test)]
mod tests {
    use super::Room;

    #[test]
    fn rooms() {
        // A photo keeps its shape in a small window, an icon is not blown up.
        let photo = Room::picture((6000, 4000), 1);
        assert_eq!(photo.within((2000.0, 2000.0)), (860.0, 860.0 / 1.5));
        assert_eq!(photo.within((800.0, 2000.0)).0, 688.0);
        assert!((photo.within((800.0, 2000.0)).1 - 688.0 / 1.5).abs() < 0.01);
        assert_eq!(Room::picture((32, 32), 1).within((2000.0, 2000.0)), (420.0, 160.0));
        assert_eq!(Room::film((3840, 2160)).within((2000.0, 2000.0)), (720.0, 405.0));
        // One line of text needs less than a page of it.
        let (note, page) = (Room::text("milk, bread", true), Room::text(&"words and words\n".repeat(400), true));
        assert_eq!((note.high, page.high), (130.0, 640.0));
        assert_eq!(Room::text("", false).within((300.0, 100.0)), (300.0, 100.0));
    }
}
