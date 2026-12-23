//! Columns side by side: each folder opens to the right of the one it is in, and a file shows a card.
//! Every column is a pane of its own with one fixed folder, so selecting, renaming, dragging, menus,
//! filtering, tags and git marks need nothing special. The pane that holds them (the host) keeps the
//! history and stands for the column in use wherever the window asks for its place.

use obsidra_core::t;
use super::{Pane, Way};
use crate::icons;
use crate::preview::Viewer;
use crate::settings;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use obsidra_core::meta::{self, Need};
use obsidra_core::{Cancel, Entry, Location, format};
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::OsString;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const GRIP: i32 = 7;
const CARD: i32 = 300;

struct Column {
    pane: Pane,
    /// The pane and the grip at its right edge.
    holder: gtk::Box,
}

pub struct Strip {
    host: glib::WeakRef<Pane>,
    pub scroller: gtk::ScrolledWindow,
    line: gtk::Box,
    columns: RefCell<Vec<Column>>,
    active: Cell<usize>,
    /// While columns are put together their selections mean nothing.
    quiet: Cell<bool>,
    due: RefCell<Option<glib::SourceId>>,
    card: gtk::Box,
    viewer: OnceCell<Rc<Viewer>>,
    name: gtk::Label,
    facts: gtk::Grid,
    carded: RefCell<Option<Arc<Entry>>>,
    motion: OnceCell<adw::TimedAnimation>,
}

/// From the outermost folder worth a column to the place itself.
fn chain(to: &Location) -> Vec<Location> {
    let home = Location::Path(glib::home_dir());
    let mut all = vec![to.clone()];
    while let Location::Path(_) | Location::Archive { .. } = &all[0] {
        // Above a network place there is only plumbing.
        let mount = all[0].folder().and_then(|p| p.parent()).is_some_and(|p| p.file_name().is_some_and(|n| n == "gvfs"));
        match all[0].parent() {
            Some(up) if all[0] != home && !mount => all.insert(0, up),
            _ => break,
        }
    }
    all
}

/// What `inner` is called in the folder `outer`.
fn name_in(inner: &Location) -> Option<OsString> {
    match inner {
        Location::Path(p) => p.file_name().map(Into::into),
        Location::Archive { file, inner } => inner.file_name().or(file.file_name()).map(Into::into),
        _ => None,
    }
}

impl Strip {
    pub fn new(host: &Pane) -> Rc<Self> {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let scroller = gtk::ScrolledWindow::builder().child(&line).vscrollbar_policy(gtk::PolicyType::Never).css_classes(["strip"]).build();
        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(CARD).css_classes(["card-column"]).visible(false).build();
        line.append(&card);
        let strip = Rc::new(Strip {
            host: host.downgrade(),
            scroller,
            line,
            columns: RefCell::default(),
            active: Cell::default(),
            quiet: Cell::default(),
            due: RefCell::default(),
            card,
            viewer: OnceCell::new(),
            name: gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["heading"]).build(),
            facts: gtk::Grid::builder().column_spacing(12).row_spacing(5).css_classes(["card-facts"]).build(),
            carded: RefCell::default(),
            motion: OnceCell::new(),
        });
        let across = strip.scroller.hadjustment();
        let target = adw::CallbackAnimationTarget::new(move |v| across.set_value(v));
        let _ = strip.motion.set(adw::TimedAnimation::builder().widget(&strip.scroller).duration(240).easing(adw::Easing::EaseOutCubic).target(&target).build());
        strip
    }

    /// The column commands act on.
    pub fn pane(&self) -> Option<Pane> {
        self.columns.borrow().get(self.active.get()).map(|c| c.pane.clone())
    }

    pub fn panes(&self) -> Vec<Pane> {
        self.columns.borrow().iter().map(|c| c.pane.clone()).collect()
    }

    fn at(&self, i: usize) -> Option<Pane> {
        self.columns.borrow().get(i).map(|c| c.pane.clone())
    }

    /// Whether a place is on screen, or one step from what is.
    pub fn holds(&self, to: &Location) -> bool {
        let up = to.parent();
        self.columns.borrow().iter().any(|c| c.pane.location() == *to || Some(c.pane.location()) == up)
    }

    /// Shows the columns down to this place, keeping the ones that are there already.
    pub fn go(self: &Rc<Self>, to: &Location, picked: Vec<OsString>) {
        let focused = self.has_focus();
        let chain = chain(to);
        let same = self.columns.borrow().iter().zip(&chain).take_while(|(c, at)| c.pane.location() == **at).count();
        self.quiet.set(true);
        self.truncate(same);
        for at in &chain[same..] {
            self.add(at);
        }
        for (i, below) in chain.iter().enumerate().skip(1) {
            if let (Some(pane), Some(name)) = (self.at(i - 1), name_in(below)) {
                pane.point_at(vec![name]);
            }
        }
        self.active.set(chain.len() - 1);
        self.mark();
        let pane = self.at(chain.len() - 1).expect("just made");
        if !picked.is_empty() {
            pane.point_at(picked);
        }
        self.quiet.set(false);
        if same == chain.len() {
            pane.load();
        }
        if focused {
            pane.focus_list();
        }
        self.follow();
        self.reveal();
    }

    fn has_focus(&self) -> bool {
        self.scroller.root().and_then(|r| r.focus()).is_some_and(|f| f.is_ancestor(&self.scroller))
    }

    fn truncate(&self, n: usize) {
        let gone: Vec<Column> = if n < self.columns.borrow().len() { self.columns.borrow_mut().drain(n..).collect() } else { vec![] };
        gone.iter().for_each(|c| self.line.remove(&c.holder));
    }

    fn add(self: &Rc<Self>, at: &Location) {
        let Some(host) = self.host.upgrade() else { return };
        let pane = Pane::column_of(&host, at);
        pane.add_css_class("column");
        pane.set_width_request(settings::get().column_width);
        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        holder.append(&pane);
        holder.append(&grip(&pane));
        self.line.insert_child_after(&holder, self.columns.borrow().last().map(|c| &c.holder));
        let index = |strip: &Strip, pane: &Pane| strip.columns.borrow().iter().position(|c| c.pane == *pane);
        pane.connect("selection-changed", glib::clone!(
            #[weak(rename_to = strip)]
            self,
            move |p| if !strip.quiet.get() && index(&strip, p) == Some(strip.active.get()) {
                strip.tell("selection-changed");
                strip.follow();
            }
        ));
        pane.connect("loaded", glib::clone!(
            #[weak(rename_to = strip)]
            self,
            move |p| if index(&strip, p) == Some(strip.active.get()) {
                strip.tell("loaded");
                strip.follow();
            }
        ));
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = strip)]
            self,
            #[weak]
            pane,
            move |_| strip.take(&pane)
        ));
        pane.add_controller(focus);
        self.columns.borrow_mut().push(Column { pane, holder });
    }

    fn tell(&self, signal: &str) {
        if let Some(host) = self.host.upgrade() {
            host.emit_by_name::<()>(signal, &[]);
        }
    }

    fn mark(&self) {
        for (i, c) in self.columns.borrow().iter().enumerate() {
            if i == self.active.get() { c.pane.remove_css_class("trail") } else { c.pane.add_css_class("trail") }
        }
    }

    /// Someone clicked or typed in this column: it is the one in use now.
    pub fn take(self: &Rc<Self>, pane: &Pane) {
        let i = self.columns.borrow().iter().position(|c| c.pane == *pane);
        let Some(i) = i.filter(|i| *i != self.active.get() && !self.quiet.get()) else { return };
        self.quiet.set(true);
        self.active.set(i);
        self.mark();
        // A look into a folder further right starts over next time.
        let later: Vec<Pane> = self.columns.borrow().iter().skip(i + 1).map(|c| c.pane.clone()).collect();
        later.iter().for_each(|p| p.imp().list.unselect_all());
        self.quiet.set(false);
        if let Some(host) = self.host.upgrade() {
            host.moved_to(pane.location());
        }
        self.follow();
        self.reveal();
    }

    /// The arrow keys to the left and right. False when there is nowhere to go.
    pub fn across(self: &Rc<Self>, right: bool) -> bool {
        let i = self.active.get();
        if right {
            self.open_next();
            let Some(next) = self.at(i + 1) else { return false };
            next.pick_first();
            next.focus_list();
            self.take(&next);
            return true;
        }
        let Some(before) = i.checked_sub(1).and_then(|i| self.at(i)) else { return false };
        before.focus_list();
        self.take(&before);
        true
    }

    /// The folder that belongs into the next column.
    fn next(&self) -> Option<Location> {
        let entry = self.pane()?.one_selected()?;
        if entry.is_dir() { self.pane()?.place_of(&entry) } else { None }
    }

    /// Puts what the selection leads to on the right. Holding an arrow key opens only where it stops.
    fn follow(self: &Rc<Self>) {
        if let Some(timer) = self.due.take() {
            timer.remove();
        }
        let Some(pane) = self.pane() else { return };
        let (next, i) = (self.next(), self.active.get());
        let there = self.at(i + 1).map(|p| p.location());
        let file = pane.one_selected().filter(|_| next.is_none());
        if next.is_some() && there == next {
            self.truncate(i + 2);
            return self.show_card(None);
        }
        if next.is_none() {
            self.truncate(i + 1);
            self.show_card(file);
            return self.reveal();
        }
        self.due.replace(Some(glib::timeout_add_local_once(
            Duration::from_millis(70),
            glib::clone!(
                #[weak(rename_to = strip)]
                self,
                move || {
                    strip.due.take();
                    strip.open_next();
                    strip.reveal();
                }
            ),
        )));
    }

    fn open_next(self: &Rc<Self>) {
        let (Some(next), i) = (self.next(), self.active.get()) else { return };
        if self.at(i + 1).map(|p| p.location()) == Some(next.clone()) {
            return;
        }
        self.truncate(i + 1);
        self.show_card(None);
        self.add(&next);
        self.mark();
        if let Some(new) = self.at(i + 1) {
            new.play(Way::In);
        }
    }

    /// Glides to where the column in use and what follows it are both in view.
    fn reveal(self: &Rc<Self>) {
        let frames = Cell::new(0);
        let strip = Rc::downgrade(self);
        // New columns have a width only after the next layout.
        self.scroller.add_tick_callback(move |scroller, _| {
            let Some(strip) = strip.upgrade() else { return glib::ControlFlow::Break };
            if frames.replace(frames.get() + 1) < 1 {
                return glib::ControlFlow::Continue;
            }
            let across = scroller.hadjustment();
            let left = strip.columns.borrow().get(strip.active.get()).and_then(|c| c.holder.compute_bounds(&strip.line)).map_or(0.0, |b| if scroller.direction() == gtk::TextDirection::Rtl { (b.x() + b.width()) as f64 - across.page_size() } else { b.x() as f64 });
            let to = (across.upper() - across.page_size()).min(left).max(0.0);
            let motion = strip.motion.get().expect("set in new");
            if (across.value() - to).abs() > 1.0 && (motion.value_to() != to || motion.state() != adw::AnimationState::Playing) {
                motion.pause();
                motion.set_value_from(across.value());
                motion.set_value_to(to);
                motion.play();
            }
            glib::ControlFlow::Break
        });
    }

    fn show_card(&self, entry: Option<Arc<Entry>>) {
        if *self.carded.borrow() == entry {
            return;
        }
        self.carded.replace(entry.clone());
        self.card.set_visible(entry.is_some());
        let Some(entry) = entry else {
            if let Some(viewer) = self.viewer.get() {
                viewer.show(None);
            }
            return;
        };
        let viewer = self.viewer.get_or_init(|| {
            let viewer = Viewer::new(false);
            viewer.facts.set_visible(false);
            viewer.widget.set_size_request(-1, 320);
            viewer.widget.set_vexpand(false);
            self.card.append(&viewer.widget);
            self.card.append(&self.name);
            self.card.append(&self.facts);
            viewer
        });
        let real = self.pane().is_some_and(|p| p.on_disk());
        viewer.widget.set_visible(real);
        self.name.set_label(&entry.display_name());
        viewer.show(real.then(|| entry.clone()));
        self.tell_facts(&entry);
        let need = Need::STAT.and(Need::MEDIA).and(Need::NOTES);
        if !real || meta::known(&entry, need).is_some() {
            return;
        }
        let (facts, asked, carded) = (self.facts.downgrade(), entry.clone(), self.host.clone());
        glib::spawn_future_local(async move {
            let _ = gio::spawn_blocking(move || meta::learn(&[asked], need, None, &Cancel::default())).await;
            let strip = carded.upgrade().and_then(|h| h.imp().strip.borrow().clone());
            if let (Some(strip), Some(_)) = (strip, facts.upgrade())
                && strip.carded.borrow().as_ref() == Some(&entry)
            {
                strip.tell_facts(&entry);
            }
        });
    }

    fn tell_facts(&self, entry: &Entry) {
        while let Some(old) = self.facts.first_child() {
            self.facts.remove(&old);
        }
        let Some(pane) = self.pane() else { return };
        let meta = meta::known(entry, Need::NOTHING).unwrap_or_default();
        let date = |t: Option<i64>| t.map(|t| pane.date(t));
        let words = |t: &Option<Box<str>>| t.as_deref().map(str::to_owned);
        let lines = [
            (t!("Type"), Some(icons::file_type(entry).label.to_string())),
            (t!("Size"), (!entry.is_dir()).then(|| format::size(entry.size))),
            (t!("Dimensions"), meta.pixels.map(|(w, h)| format!("{w} \u{d7} {h}"))),
            (t!("Duration"), meta.seconds.map(meta::length)),
            (t!("Title"), words(&meta.title)),
            (t!("Artist"), words(&meta.artist)),
            (t!("Album"), words(&meta.album)),
            (t!("Taken"), date(meta.taken)),
            (t!("Camera"), words(&meta.camera)),
            (t!("Rating"), meta.notes.stars.map(|n| super::facts::stars(Some(n)))),
            (t!("Comment"), words(&meta.notes.comment)),
            (t!("Modified"), date(Some(entry.modified).filter(|&t| t > 0))),
            (t!("Created"), date(entry.created)),
            (t!("Points to"), words(&meta.target)),
        ];
        for (row, (what, value)) in lines.into_iter().filter_map(|(w, v)| Some((w, v?))).enumerate() {
            self.facts.attach(&gtk::Label::builder().label(what).xalign(1.0).yalign(0.0).css_classes(["soft"]).build(), 0, row as i32, 1, 1);
            self.facts.attach(&gtk::Label::builder().tooltip_text(&value).label(value).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build(), 1, row as i32, 1, 1);
        }
    }

    /// Before the strip goes: nothing may play on or open late.
    pub fn close(&self) {
        if let Some(timer) = self.due.take() {
            timer.remove();
        }
        self.quiet.set(true);
        self.show_card(None);
        self.truncate(0);
    }
}

/// The edge that makes a column wider. New columns get the width too.
fn grip(pane: &Pane) -> gtk::Box {
    let grip = gtk::Box::builder().width_request(GRIP).css_classes(["column-grip"]).build();
    grip.set_cursor_from_name(Some("col-resize"));
    let drag = gtk::GestureDrag::new();
    drag.connect_drag_update(glib::clone!(
        #[weak]
        pane,
        // The grip moves with the edge it drags, so each offset adds to the width it has by now.
        move |_, dx, _| pane.set_width_request((pane.width_request() + dx as i32).clamp(150, 520))
    ));
    drag.connect_drag_end(glib::clone!(
        #[weak]
        pane,
        move |_, _, _| settings::update(|s| s.column_width = pane.width_request())
    ));
    grip.add_controller(drag);
    grip
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_start_at_home_or_the_root() {
        let path = |p: &str| Location::Path(p.into());
        assert_eq!(chain(&path("/usr/share")), [path("/"), path("/usr"), path("/usr/share")]);
        let home = glib::home_dir();
        assert_eq!(chain(&Location::Path(home.join("a"))), [Location::Path(home.clone()), Location::Path(home.join("a"))]);
        assert_eq!(chain(&Location::Trash), [Location::Trash]);
        assert_eq!(chain(&path("/run/user/1000/gvfs/smb/x")).len(), 2);
        let zip = Location::Archive { file: "/usr/a.zip".into(), inner: "in".into() };
        assert_eq!(chain(&zip).len(), 4);
        assert_eq!(chain(&zip).iter().map(name_in).collect::<Vec<_>>()[2..], [Some("a.zip".into()), Some("in".into())]);
    }
}
