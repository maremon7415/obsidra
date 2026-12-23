//! Beside the pages: all of them small, and the contents.

use obsidra_core::t;
use crate::pages::view::{Sheets, Told};
use crate::pages::{Mark, More};
use adw::prelude::*;
use crate::ui;
use gtk::{gio, glib, pango};
use std::cell::RefCell;
use std::rc::Rc;

/// Contents of no more entries than this begin unfolded.
const SHORT: usize = 30;

type Pick = Rc<dyn Fn(usize, f32)>;

type Listener = Rc<RefCell<Option<Box<dyn Fn(Told)>>>>;

pub struct Side {
    pub widget: gtk::Box,
    pub small: Sheets,
    stack: gtk::Stack,
    switch: gtk::StackSwitcher,
    list: gtk::ListView,
    marks: RefCell<Rc<Vec<Mark>>>,
    pick: Rc<RefCell<Option<Pick>>>,
    told: Listener,
    /// What can be done with the chosen pages.
    bar: gtk::Box,
    /// Why nothing can be done with them.
    fixed: gtk::Label,
}

impl Side {
    pub fn new(small: Sheets) -> Self {
        let stack = gtk::Stack::builder().vexpand(true).build();
        let list = gtk::ListView::builder().single_click_activate(true).css_classes(["navigation-sidebar", "contents"]).build();
        list.update_property(&[gtk::accessible::Property::Label(t!("Contents"))]);
        let pages = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        pages.append(&gtk::ScrolledWindow::builder().child(&small).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build());
        let bar = gtk::Box::builder().halign(gtk::Align::Fill).homogeneous(true).visible(false).css_classes(["page-bar"]).build();
        for (icon, name, action) in [
            ("object-rotate-left-symbolic", t!("Turn these pages left"), "page-left"),
            ("object-rotate-right-symbolic", t!("Turn these pages right"), "page-right"),
            ("obsidra-page-take-symbolic", t!("Save these pages as a new PDF…"), "page-take"),
            ("obsidra-page-add-symbolic", t!("Add pages of other PDFs, or pictures…"), "page-add"),
            ("edit-delete-symbolic", t!("Delete these pages (Delete)"), "page-delete"),
        ] {
            let button = ui::icon_button(icon, name);
            button.set_action_name(Some(&format!("pages.{action}")));
            bar.append(&button);
        }
        let fixed = gtk::Label::builder().wrap(true).xalign(0.0).visible(false).css_classes(["caption", "soft", "page-bar"]).build();
        pages.append(&bar);
        pages.append(&fixed);
        stack.add_titled(&pages, Some("pages"), t!("Pages"));
        stack.add_titled(&gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).build(), Some("contents"), t!("Contents"));
        let switch = gtk::StackSwitcher::builder().stack(&stack).halign(gtk::Align::Center).visible(false).css_classes(["side-switch"]).build();
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["pages-side"]).build();
        widget.append(&switch);
        widget.append(&stack);
        let side = Side { widget, small, stack, switch, list, marks: RefCell::default(), pick: Rc::default(), told: Rc::default(), bar, fixed };
        side.list.set_factory(Some(&factory()));
        side
    }

    pub fn on_pick(&self, pick: impl Fn(usize, f32) + 'static) {
        let pick: Pick = Rc::new(pick);
        self.pick.replace(Some(pick.clone()));
        let on = self.told.clone();
        self.small.on_told(move |told| match told {
            Told::Picked(page) => pick(page, 0.0),
            told => if let Some(on) = &*on.borrow() { on(told) },
        });
    }

    /// What happens to the small pages, apart from picking one.
    pub fn on_told(&self, told: impl Fn(Told) + 'static) {
        self.told.replace(Some(Box::new(told)));
    }

    pub fn set_change(&self, shown: bool, why_not: Option<&str>) {
        self.bar.set_visible(shown && why_not.is_none());
        self.fixed.set_visible(shown && why_not.is_some());
        self.fixed.set_label(&why_not.map(|w| t!("These pages can’t be changed. {w}", w)).unwrap_or_default());
    }

    pub fn set(&self, more: &More) {
        self.small.set_labels(more.labels.clone());
        let marks = Rc::new(more.outline.clone());
        self.switch.set_visible(!marks.is_empty());
        self.marks.replace(marks.clone());
        if marks.is_empty() {
            self.stack.set_visible_child_name("pages");
            return self.list.set_model(gtk::SelectionModel::NONE);
        }
        let level = |from: usize, depth: u8, marks: &Rc<Vec<Mark>>| {
            let level = gio::ListStore::new::<glib::BoxedAnyObject>();
            let inside = marks[from..].iter().enumerate().take_while(|(_, m)| m.depth >= depth).filter(|(_, m)| m.depth == depth);
            inside.for_each(|(i, m)| level.append(&glib::BoxedAnyObject::new((from + i, m.clone()))));
            level
        };
        let children = marks.clone();
        let tree = gtk::TreeListModel::new(level(0, marks[0].depth, &marks), false, marks.len() <= SHORT, move |item| {
            let (at, depth) = item.downcast_ref::<glib::BoxedAnyObject>().map(|b| { let b = b.borrow::<(usize, Mark)>(); (b.0, b.1.depth) })?;
            children.get(at + 1).filter(|m| m.depth > depth).map(|m| level(at + 1, m.depth, &children).upcast())
        });
        self.list.set_model(Some(&gtk::SingleSelection::builder().model(&tree).autoselect(false).can_unselect(true).build()));
        let pick = self.pick.clone();
        self.list.connect_activate(move |list, at| {
            let mark = list.model().and_then(|m| mark(&m, at));
            if let (Some((_, Mark { page: Some(page), y, .. })), Some(pick)) = (mark, pick.borrow().clone()) {
                pick(page, y);
            }
        });
    }

    /// Points out the page in front, and the chapter it is in.
    pub fn follow(&self, page: usize) {
        self.small.set_front(page);
        let Some(model) = self.list.model().and_downcast::<gtk::SingleSelection>().filter(|_| !self.marks.borrow().is_empty()) else { return };
        let mut best = gtk::INVALID_LIST_POSITION;
        for at in 0..model.n_items() {
            match mark(model.upcast_ref(), at) {
                Some((_, Mark { page: Some(p), .. })) if p > page => break,
                Some((_, Mark { page: Some(_), .. })) => best = at,
                _ => {}
            }
        }
        if model.selected() != best {
            model.set_selected(best);
            if best != gtk::INVALID_LIST_POSITION && self.list.is_mapped() {
                self.list.scroll_to(best, gtk::ListScrollFlags::NONE, None);
            }
        }
    }
}

fn mark(model: &gtk::SelectionModel, at: u32) -> Option<(usize, Mark)> {
    let row = model.item(at).and_downcast::<gtk::TreeListRow>()?;
    let item = row.item().and_downcast::<glib::BoxedAnyObject>()?;
    let mark = item.borrow::<(usize, Mark)>().clone();
    Some(mark)
}

fn factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let label = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        item.set_child(Some(&gtk::TreeExpander::builder().child(&label).build()));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(row), Some(expander)) = (item.item().and_downcast::<gtk::TreeListRow>(), item.child().and_downcast::<gtk::TreeExpander>()) else { return };
        expander.set_list_row(Some(&row));
        let (Some(label), Some(held)) = (expander.child().and_downcast::<gtk::Label>(), row.item().and_downcast::<glib::BoxedAnyObject>()) else { return };
        let title = held.borrow::<(usize, Mark)>().1.title.clone();
        label.set_label(&title);
        expander.set_tooltip_text(Some(&title));
    });
    factory
}
