//! The row of small pictures below the large one.

use obsidra_core::t;
use super::Frame;
use crate::thumbs::{self, Want};
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::Entry;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

const SIDE: i32 = 60;

pub struct Strip {
    pub widget: gtk::ScrolledWindow,
    list: gtk::ListView,
    model: gio::ListStore,
    pick: gtk::SingleSelection,
    frame: Weak<Frame>,
    files: RefCell<Vec<Arc<Entry>>>,
    /// The ones on the screen, and what they wait for.
    bound: RefCell<Vec<(gtk::Picture, Want)>>,
    asked: Cell<bool>,
    /// We pick, not the user.
    quiet: Cell<bool>,
}

impl Strip {
    pub fn new(frame: &Rc<Frame>) -> Rc<Self> {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let pick = gtk::SingleSelection::builder().model(&model).autoselect(false).can_unselect(false).build();
        let factory = gtk::SignalListItemFactory::new();
        let list = gtk::ListView::builder().model(&pick).factory(&factory).orientation(gtk::Orientation::Horizontal).css_classes(["strip"]).build();
        list.update_property(&[gtk::accessible::Property::Label(t!("Pictures in this folder"))]);
        let strip = Rc::new(Strip {
            widget: gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&list).visible(false).build(),
            list,
            model,
            pick,
            frame: Rc::downgrade(frame),
            files: RefCell::default(),
            bound: RefCell::default(),
            asked: Cell::default(),
            quiet: Cell::default(),
        });
        factory.connect_setup(|_, item| if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&gtk::Picture::builder().width_request(SIDE).height_request(SIDE).content_fit(gtk::ContentFit::Cover).overflow(gtk::Overflow::Hidden).css_classes(["small-picture"]).build()));
        });
        factory.connect_bind(glib::clone!(#[weak] strip, move |_, item| strip.bind(item)));
        factory.connect_unbind(glib::clone!(#[weak] strip, move |_, item| if let Some(picture) = item.downcast_ref::<gtk::ListItem>().and_then(|i| i.child()).and_downcast::<gtk::Picture>() {
            strip.bound.borrow_mut().retain(|b| b.0 != picture);
        }));
        strip.pick.connect_selected_notify(glib::clone!(#[weak] strip, move |pick| if !strip.quiet.get() && pick.selected() != gtk::INVALID_LIST_POSITION && let Some(frame) = strip.frame.upgrade() {
            frame.go_to(Some(pick.selected() as usize));
        }));
        // The wheel goes along the row.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        wheel.connect_scroll(glib::clone!(#[weak] strip, #[upgrade_or] glib::Propagation::Proceed, move |_, _, dy| {
            let bar = strip.widget.hadjustment();
            bar.set_value(bar.value() + dy * f64::from(SIDE));
            glib::Propagation::Stop
        }));
        strip.widget.add_controller(wheel);
        let weak = Rc::downgrade(&strip);
        thumbs::on_ready(move |want, texture| {
            let Some(strip) = weak.upgrade() else { return false };
            strip.bound.borrow().iter().filter(|b| b.1 == *want).for_each(|b| b.0.set_paintable(Some(texture)));
            true
        });
        strip
    }

    fn bind(self: &Rc<Self>, item: &glib::Object) {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(picture), Some(entry)) = (item.child().and_downcast::<gtk::Picture>(), item.item().and_downcast::<glib::BoxedAnyObject>().map(|b| b.borrow::<Arc<Entry>>().clone())) else { return };
        picture.set_alternative_text(Some(&entry.display_name()));
        picture.set_tooltip_text(Some(&entry.display_name()));
        let want = thumbs::want(&entry, SIDE * picture.scale_factor() * 2, adw::StyleManager::default().is_dark());
        picture.set_paintable(want.as_ref().and_then(thumbs::cached).as_ref());
        if let Some(want) = want {
            self.bound.borrow_mut().push((picture, want));
            self.ask();
        }
    }

    fn owner(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    /// Asks for all that are missing at once.
    fn ask(self: &Rc<Self>) {
        if self.asked.replace(true) {
            return;
        }
        glib::idle_add_local_once(glib::clone!(#[weak(rename_to = strip)] self, move || {
            strip.asked.set(false);
            thumbs::request(strip.owner(), strip.bound.borrow().iter().filter(|b| b.0.paintable().is_none()).map(|b| b.1.clone()).collect(), false);
        }));
    }

    pub fn set(&self, all: &[Arc<Entry>], at: usize) {
        self.quiet.set(true);
        if *self.files.borrow() != all {
            self.files.replace(all.to_vec());
            let new: Vec<glib::BoxedAnyObject> = all.iter().map(|e| glib::BoxedAnyObject::new(e.clone())).collect();
            self.model.splice(0, self.model.n_items(), &new);
        }
        if at < all.len() {
            self.pick.set_selected(at as u32);
            if self.widget.is_visible() {
                self.list.scroll_to(at as u32, gtk::ListScrollFlags::NONE, None);
            }
        }
        self.quiet.set(false);
    }

    /// This file was written, so it looks different.
    pub fn renew(&self, new: &Arc<Entry>) {
        let Some(at) = self.files.borrow().iter().position(|e| e.path() == new.path()) else { return };
        let picked = self.pick.selected();
        self.quiet.set(true);
        self.files.borrow_mut()[at] = new.clone();
        self.model.splice(at as u32, 1, &[glib::BoxedAnyObject::new(new.clone())]);
        self.pick.set_selected(picked);
        self.quiet.set(false);
    }

    pub fn leave(&self) {
        thumbs::request(self.owner(), vec![], false);
    }
}
