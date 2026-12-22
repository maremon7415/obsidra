//! The column titles over the details view: click to sort, drag an edge to resize, right-click to choose columns.

use super::cell::TEXT_X;
use super::{Column, Pane};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::sort::SortBy;
use std::cell::{Cell, RefCell};

const GRAB: f64 = 7.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Header {
        pub pane: glib::WeakRef<Pane>,
        /// The name first (None), then every column, shown or not.
        pub titles: RefCell<Vec<(Option<Column>, gtk::Button, gtk::Label)>>,
        pub dragging: Cell<Option<(Column, i32)>>,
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
            let shown = pane.columns_at(width);
            let name_end = shown.first().map_or(width - 10, |c| c.1 - 16);
            for (column, button, _) in &*self.titles.borrow() {
                let place = match column {
                    None => Some((TEXT_X, name_end - TEXT_X)),
                    Some(c) => shown.iter().find(|s| s.0 == *c).map(|s| (s.1, s.2)),
                };
                button.set_child_visible(place.is_some());
                if let Some((x, w)) = place {
                    // The button's own padding (8px) hangs outside, so its text lines up with the rows.
                    let w = (w + 16).max(button.measure(gtk::Orientation::Horizontal, -1).0);
                    button.allocate(w, height, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(x as f32 - 8.0, 0.0))));
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            for (_, b, _) in &*self.titles.borrow() {
                self.obj().snapshot_child(b, snapshot);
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
        for column in std::iter::once(None).chain(Column::ALL.map(Some)) {
            let label = gtk::Label::builder().label("Name").ellipsize(gtk::pango::EllipsizeMode::End).build();
            let arrow = gtk::Image::from_icon_name("pan-up-symbolic");
            let title = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            if column == Some(Column::Size) {
                title.set_halign(gtk::Align::End);
                title.append(&arrow);
                title.append(&label);
            } else {
                title.append(&label);
                title.append(&arrow);
            }
            let button = gtk::Button::builder().child(&title).css_classes(["flat", "column-title"]).focus_on_click(false).build();
            button.set_parent(&header);
            if let Some(by) = column.map_or(Some(SortBy::Name), Column::sort) {
                button.connect_clicked(glib::clone!(
                    #[weak]
                    pane,
                    move |_| pane.sort_by(by)
                ));
            }
            header.imp().titles.borrow_mut().push((column, button, label));
        }
        header.watch_edges(pane);
        header.show_sort();
        header
    }

    /// Turns the arrow of the sorted column, and names the columns after the place.
    pub fn show_sort(&self) {
        let Some(pane) = self.imp().pane.upgrade() else { return };
        let (sort, trash) = (pane.sort(), pane.location() == obsidra_core::Location::Trash);
        for (column, button, label) in &*self.imp().titles.borrow() {
            if let Some(c) = column {
                label.set_label(c.title(trash));
            }
            let on = column.map_or(Some(SortBy::Name), Column::sort) == Some(sort.by);
            let set = |class, on| if on { button.add_css_class(class) } else { button.remove_css_class(class) };
            set("sorted", on);
            set("down", on && sort.descending);
            button.update_state(&[gtk::accessible::State::Pressed(if on { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False })]);
            button.set_tooltip_text(on.then_some(if sort.descending { "Sorted from high to low" } else { "Sorted from low to high" }));
        }
    }

    /// The column whose left edge is under `x`.
    fn edge(&self, x: f64) -> Option<(Column, i32)> {
        let pane = self.imp().pane.upgrade()?;
        pane.columns_at(self.width()).into_iter().find(|c| (x - (c.1 - 8) as f64).abs() < GRAB).map(|c| (c.0, c.2))
    }

    fn watch_edges(&self, pane: &Pane) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = header)]
            self,
            move |_, x, _| header.set_cursor_from_name(header.edge(x).or(header.imp().dragging.get()).map(|_| "col-resize"))
        ));
        self.add_controller(motion);
        let drag = gtk::GestureDrag::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = header)]
            self,
            move |g, x, _| {
                let edge = header.edge(x);
                header.imp().dragging.set(edge);
                g.set_state(if edge.is_some() { gtk::EventSequenceState::Claimed } else { gtk::EventSequenceState::Denied });
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = header)]
            self,
            #[weak]
            pane,
            move |_, dx, _| {
                if let Some((column, was)) = header.imp().dragging.get() {
                    pane.set_column_width(column, was - dx as i32, false);
                }
            }
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak(rename_to = header)]
            self,
            #[weak]
            pane,
            move |_, dx, _| {
                if let Some((column, was)) = header.imp().dragging.take() {
                    pane.set_column_width(column, was - dx as i32, true);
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
