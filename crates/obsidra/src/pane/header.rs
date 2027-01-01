//! The column titles over the details view: click to sort, drag an edge to resize, drag a title to move
//! the column, right-click to choose columns.

use obsidra_core::t;
use super::{Column, Pane};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::sort::SortBy;
use std::cell::{Cell, RefCell};

const GRAB: f64 = 7.0;
/// The margin and the edge of the rows below.
const EDGE: i32 = 1;

/// How wide a row is below a header `width` wide.
fn row(pane: &Pane, width: i32) -> i32 {
    width.max(pane.least_width() - 16) - 2 * EDGE
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Header {
        pub pane: glib::WeakRef<Pane>,
        /// The name first (None), then the shown columns.
        pub titles: RefCell<Vec<(Option<Column>, gtk::Button, gtk::Label)>>,
        pub dragging: Cell<Option<(Column, i32)>>,
        /// A title on the move, and where the pointer is.
        pub moving: Cell<Option<(Column, f64)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Header {
        const NAME: &'static str = "ObsidraHeader";
        type Type = super::Header;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("columns");
        }
    }

    impl ObjectImpl for Header {
        fn dispose(&self) {
            self.titles.take().iter().for_each(|(_, b, _)| b.unparent());
        }
    }

    impl WidgetImpl for Header {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                return (0, 0, -1, -1);
            }
            let high = self.titles.borrow().iter().map(|(_, b, _)| b.measure(orientation, -1).1).max().unwrap_or(0);
            (high, high, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let Some(pane) = self.pane.upgrade() else { return };
            let shown = self.obj().places(width);
            let text_x = pane.text_x() + EDGE;
            let name_end = self.obj().name_end();
            for (column, button, _) in &*self.titles.borrow() {
                let place = match column {
                    None => Some((text_x, name_end - text_x)),
                    Some(c) => shown.iter().find(|s| s.0 == *c && s.1 + s.2 > name_end).map(|s| (s.1, s.2)),
                };
                button.set_child_visible(place.is_some());
                if let Some((x, w)) = place {
                    // The button's own padding (8px) hangs outside, so its text lines up with the rows.
                    let w = (w + 16).max(button.measure(gtk::Orientation::Horizontal, -1).0);
                    button.allocate(w, height, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(self.obj().in_line(x as f64 - 8.0, w) as f32, 0.0))));
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let edge = obj.name_end() as f32 + 7.0;
            for (column, b, _) in &*self.titles.borrow() {
                let clip = column.is_some() && obj.slid() > 0;
                if clip {
                    snapshot.push_clip(&graphene::Rect::new(obj.in_line(edge as f64, obj.width()) as f32, 0.0, obj.width() as f32, obj.height() as f32));
                }
                obj.snapshot_child(b, snapshot);
                if clip {
                    snapshot.pop();
                }
            }
            if let Some((_, x)) = self.moving.get()
                && let Some(pane) = self.pane.upgrade()
            {
                let places = self.obj().places(self.obj().width());
                let before = self.obj().before(x);
                let line = places.iter().find(|p| Some(p.0) == before).map(|p| p.1 - 12).or(places.last().map(|p| p.1 + p.2 + 6));
                if let Some(line) = line {
                    let mark = gsk::RoundedRect::from_rect(graphene::Rect::new(obj.in_line(line as f64 - 1.0, 3) as f32, 2.0, 3.0, self.obj().height() as f32 - 4.0), 1.5);
                    snapshot.push_rounded_clip(&mark);
                    snapshot.append_color(&pane.accent(), mark.bounds());
                    snapshot.pop();
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Header(ObjectSubclass<imp::Header>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Header {
    pub fn new(pane: &Pane) -> Self {
        let header: Self = glib::Object::new();
        header.imp().pane.set(Some(pane));
        header.set_overflow(gtk::Overflow::Hidden);
        header.watch_edges(pane);
        header.fill();
        header
    }

    /// One title for each column that is shown now.
    pub fn fill(&self) {
        let Some(pane) = self.imp().pane.upgrade() else { return };
        let wanted: Vec<_> = std::iter::once(None).chain(pane.columns().into_iter().map(|c| Some(c.0))).collect();
        if self.imp().titles.borrow().iter().map(|t| t.0).eq(wanted.iter().copied()) {
            return self.queue_allocate();
        }
        self.imp().titles.take().iter().for_each(|(_, b, _)| b.unparent());
        for column in wanted {
            let label = gtk::Label::builder().label(t!("Name")).ellipsize(gtk::pango::EllipsizeMode::End).build();
            let arrow = gtk::Image::from_icon_name("pan-up-symbolic");
            let title = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            if column.is_some_and(Column::is_number) {
                title.set_halign(gtk::Align::End);
                title.append(&arrow);
                title.append(&label);
            } else {
                title.append(&label);
                title.append(&arrow);
            }
            let button = gtk::Button::builder().child(&title).css_classes(["flat", "column-title"]).focus_on_click(false).build();
            button.set_parent(self);
            if let Some(by) = column.map_or(Some(SortBy::Name), Column::sort) {
                button.connect_clicked(glib::clone!(
                    #[weak]
                    pane,
                    move |button| {
                        // With Shift it is the second column; only what a file knows by itself can be that.
                        let shift = button.display().default_seat().and_then(|s| s.keyboard()).is_some_and(|k| k.modifier_state().contains(gtk::gdk::ModifierType::SHIFT_MASK));
                        if shift && matches!(by, SortBy::Name | SortBy::Size | SortBy::Modified | SortBy::Type | SortBy::Extension | SortBy::Created | SortBy::Permissions) {
                            pane.then_by(by)
                        } else {
                            pane.sort_by(by)
                        }
                    }
                ));
            }
            self.imp().titles.borrow_mut().push((column, button, label));
        }
        self.show_sort();
        self.queue_resize();
    }

    /// All places here count from the side where lines begin.
    fn in_line(&self, x: f64, wide: i32) -> f64 {
        if self.direction() == gtk::TextDirection::Rtl { (self.width() - wide) as f64 - x } else { x }
    }

    fn slid(&self) -> i32 {
        self.imp().pane.upgrade().map_or(0, |p| p.slid())
    }

    /// Where the name ends; other columns slide under it from there.
    fn name_end(&self) -> i32 {
        self.places(self.width()).first().map_or(self.width() - 10, |c| c.1 + self.slid() - 16)
    }

    /// The columns as they stand on the screen, moved along with the rows.
    fn places(&self, width: i32) -> Vec<(Column, i32, i32)> {
        let Some(pane) = self.imp().pane.upgrade() else { return vec![] };
        let shift = EDGE - self.slid();
        pane.columns_at(row(&pane, width)).into_iter().map(|(c, x, w)| (c, x + shift, w)).collect()
    }

    /// The column a title dropped at `x` would stand before; None is the end.
    fn before(&self, x: f64) -> Option<Column> {
        let places = self.places(self.width());
        places.iter().find(|p| x < (p.1 + p.2 / 2) as f64).map(|p| p.0)
    }

    /// Turns the arrow of the sorted column, and names the columns after the place.
    pub fn show_sort(&self) {
        let Some(pane) = self.imp().pane.upgrade() else { return };
        let (sort, trash) = (pane.sort(), pane.location() == obsidra_core::Location::Trash);
        for (column, button, label) in &*self.imp().titles.borrow() {
            if let Some(c) = column {
                label.set_label(c.title(trash));
            }
            let by = column.map_or(Some(SortBy::Name), Column::sort);
            let first = by == Some(sort.by);
            let second = sort.then.filter(|t| by == Some(t.0));
            let on = first || second.is_some();
            let descending = second.map_or(sort.descending, |t| t.1);
            let set = |class, on| if on { button.add_css_class(class) } else { button.remove_css_class(class) };
            set("sorted", on);
            set("down", on && descending);
            set("second", second.is_some());
            button.update_state(&[gtk::accessible::State::Pressed(if on { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False })]);
            button.set_tooltip_text(on.then_some(if descending { t!("Sorted from high to low") } else { t!("Sorted from low to high") }));
        }
    }

    /// The column whose left edge is under `x`.
    fn edge(&self, x: f64) -> Option<(Column, i32)> {
        self.places(self.width()).into_iter().find(|c| c.1 >= self.name_end() && (x - (c.1 - 8) as f64).abs() < GRAB).map(|c| (c.0, c.2))
    }

    fn watch_edges(&self, pane: &Pane) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = header)]
            self,
            move |_, x, _| header.set_cursor_from_name(header.edge(header.in_line(x, 0)).or(header.imp().dragging.get()).map(|_| "col-resize"))
        ));
        self.add_controller(motion);
        let drag = gtk::GestureDrag::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = header)]
            self,
            move |g, x, _| {
                let edge = header.edge(header.in_line(x, 0));
                header.imp().dragging.set(edge);
                if edge.is_some() {
                    g.set_state(gtk::EventSequenceState::Claimed);
                }
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = header)]
            self,
            #[weak]
            pane,
            move |g, dx, _| {
                let imp = header.imp();
                let dx = if header.direction() == gtk::TextDirection::Rtl { -dx } else { dx };
                if let Some((column, was)) = imp.dragging.get() {
                    return pane.set_column_width(column, was - dx as i32, row(&pane, header.width()), false);
                }
                let Some((from, _)) = g.start_point() else { return };
                let from = header.in_line(from, 0);
                // A click that shakes a little still sorts.
                if imp.moving.get().is_none() && dx.abs() > 8.0 {
                    let on = header.places(header.width()).into_iter().find(|p| (p.1 as f64 - 8.0..(p.1 + p.2 + 8) as f64).contains(&from));
                    match on {
                        Some((column, ..)) => {
                            imp.moving.set(Some((column, from)));
                            g.set_state(gtk::EventSequenceState::Claimed);
                        }
                        None => _ = g.set_state(gtk::EventSequenceState::Denied),
                    }
                }
                if let Some((column, _)) = imp.moving.get() {
                    imp.moving.set(Some((column, from + dx)));
                    header.queue_draw();
                }
            }
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak(rename_to = header)]
            self,
            #[weak]
            pane,
            move |_, dx, _| {
                let dx = if header.direction() == gtk::TextDirection::Rtl { -dx } else { dx };
                if let Some((column, was)) = header.imp().dragging.take() {
                    pane.set_column_width(column, was - dx as i32, row(&pane, header.width()), true);
                }
                if let Some((column, x)) = header.imp().moving.take() {
                    pane.move_column(column, header.before(x));
                    header.queue_draw();
                }
            }
        ));
        self.add_controller(drag);
        let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        menu.connect_pressed(glib::clone!(
            #[weak(rename_to = header)]
            self,
            #[weak]
            pane,
            move |_, _, x, y| crate::menu::columns(&pane, header.upcast_ref(), x, y)
        ));
        self.add_controller(menu);
    }
}
