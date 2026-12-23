//! Comparing the two panes of a tab: marks in the listings, a bar that sums it up, and the preview from which
//! the folders are made the same.

use obsidra_core::{t, tn};
use crate::pane::Pane;
use crate::ui;
use crate::window::{Tab, Window};
use crate::{settings, transfers};
use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::compare::{self as core, Act, Comparison, Difference, Plan, State, Way};
use obsidra_core::{Cancel, Entry, format};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// What a row in the listing shows about its other half.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Only,
    Newer,
    Older,
    Different,
}

impl Mark {
    pub fn says(self) -> &'static str {
        match self {
            Mark::Only => t!("Only on this side"),
            Mark::Newer => t!("Newer than on the other side"),
            Mark::Older => t!("Older than on the other side"),
            Mark::Different => t!("Different on the other side"),
        }
    }

    fn color(self) -> &'static str {
        match self {
            Mark::Only => "mark_only",
            Mark::Newer => "mark_newer",
            Mark::Older => "mark_older",
            Mark::Different => "mark_different",
        }
    }

    fn shape(self) -> &'static str {
        match self {
            Mark::Only => "M8 4 V12 M4 8 H12",
            Mark::Newer => "M8 12 V4.5 M4.8 7.5 L8 4.2 L11.2 7.5",
            Mark::Older => "M8 4 V11.5 M4.8 8.5 L8 11.8 L11.2 8.5",
            Mark::Different => "M4 6.2 H12 M4 9.8 H12 M10.4 3.6 L5.6 12.4",
        }
    }

    /// Tints the row and puts a badge on the corner of the icon; the badge has a shape, for eyes that miss the colour.
    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    pub fn paint(self, on: &gtk::Widget, snapshot: &gtk::Snapshot, icon: &graphene::Rect) {
        let color = on.style_context().lookup_color(self.color()).unwrap_or(gdk::RGBA::WHITE);
        let row = gsk::RoundedRect::from_rect(graphene::Rect::new(0.0, 0.0, on.width() as f32, on.height() as f32), 7.0);
        snapshot.push_rounded_clip(&row);
        snapshot.append_color(&color.with_alpha(0.10), row.bounds());
        snapshot.pop();
        let size = (icon.width() * 0.46).clamp(13.0, 24.0).round();
        self.badge(snapshot, &color, &graphene::Rect::new(icon.x() + icon.width() - size * 0.72, icon.y() - size * 0.22, size, size));
    }

    fn badge(self, snapshot: &gtk::Snapshot, color: &gdk::RGBA, at: &graphene::Rect) {
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(*at, at.width() / 2.0));
        snapshot.append_color(color, at);
        snapshot.pop();
        snapshot.save();
        snapshot.translate(&graphene::Point::new(at.x(), at.y()));
        snapshot.scale(at.width() / 16.0, at.width() / 16.0);
        let pen = gsk::Stroke::builder(1.9).line_cap(gsk::LineCap::Round).line_join(gsk::LineJoin::Round).build();
        snapshot.append_stroke(&gsk::Path::parse(self.shape()).expect("our own path"), &pen, &gdk::RGBA::WHITE);
        snapshot.restore();
    }

    fn picture(self, on: &gtk::Widget) -> Option<gdk::Paintable> {
        #[allow(deprecated)] // As above.
        let color = on.style_context().lookup_color(self.color())?;
        let snapshot = gtk::Snapshot::new();
        self.badge(&snapshot, &color, &graphene::Rect::new(0.0, 0.0, 16.0, 16.0));
        snapshot.to_paintable(Some(&graphene::Size::new(16.0, 16.0)))
    }
}

fn mark(state: State, right: bool) -> Mark {
    match state {
        State::OnlyLeft | State::OnlyRight => Mark::Only,
        State::Different => Mark::Different,
        State::LeftNewer => if right { Mark::Older } else { Mark::Newer },
        State::RightNewer => if right { Mark::Newer } else { Mark::Older },
    }
}

/// The marks of one side. A folder on both sides is marked when anything in it differs.
fn marks(found: &[Difference], right: bool) -> HashMap<OsString, Mark> {
    let mut all = HashMap::new();
    for d in found {
        let mut parts = d.path.components();
        let Some(first) = parts.next() else { continue };
        if parts.next().is_some() {
            all.insert(first.as_os_str().to_owned(), Mark::Different);
        } else if if right { d.right.is_some() } else { d.left.is_some() } {
            all.insert(first.as_os_str().to_owned(), mark(d.state, right));
        }
    }
    all
}

pub struct Compare {
    pub widget: gtk::Revealer,
    tab: glib::WeakRef<Tab>,
    chips: gtk::FlowBox,
    message: gtk::Label,
    spinner: gtk::Spinner,
    contents: gtk::Button,
    sync: gtk::Button,
    folders: RefCell<Option<(PathBuf, PathBuf)>>,
    result: RefCell<Rc<Comparison>>,
    /// The files were read through, not only their dates.
    deep: Cell<bool>,
    running: RefCell<Cancel>,
    due: Cell<bool>,
}

fn folders(tab: &Tab) -> Option<(PathBuf, PathBuf)> {
    let panes = tab.panes();
    let [left, right] = &panes[..] else { return None };
    let (left, right) = (left.location().folder()?.to_owned(), right.location().folder()?.to_owned());
    // One inside the other could never become the same.
    (!left.starts_with(&right) && !right.starts_with(&left)).then_some((left, right))
}

pub fn possible(window: &Window) -> bool {
    window.try_tab().is_some_and(|t| folders(&t).is_some())
}

impl Compare {
    pub fn new(tab: &Tab) -> Rc<Self> {
        let chips = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(6).column_spacing(6).row_spacing(4).hexpand(true).valign(gtk::Align::Center).build();
        let message = gtk::Label::builder().xalign(0.0).wrap(true).hexpand(true).build();
        let spinner = gtk::Spinner::new();
        let contents = gtk::Button::builder().css_classes(["flat", "compare-button"]).valign(gtk::Align::Center).build();
        let sync = gtk::Button::builder().label(t!("Synchronise…")).css_classes(["suggested-action", "compare-button"]).valign(gtk::Align::Center).build();
        let close = ui::icon_button("window-close-symbolic", t!("Stop comparing"));
        let line = gtk::Box::builder().spacing(8).css_classes(["slab", "compare-bar"]).build();
        for part in [spinner.upcast_ref::<gtk::Widget>(), message.upcast_ref(), chips.upcast_ref(), contents.upcast_ref(), sync.upcast_ref(), close.upcast_ref()] {
            line.append(part);
        }
        let widget = gtk::Revealer::builder().child(&line).transition_type(gtk::RevealerTransitionType::SlideUp).transition_duration(220).vexpand(false).build();
        let compare = Rc::new(Compare { widget, tab: tab.downgrade(), chips, message, spinner, contents, sync, folders: RefCell::default(), result: RefCell::default(), deep: Cell::default(), running: RefCell::default(), due: Cell::default() });
        close.connect_clicked(glib::clone!(#[weak] compare, move |_| compare.end()));
        compare.contents.connect_clicked(glib::clone!(#[weak] compare, move |_| {
            compare.deep.set(true);
            compare.run();
        }));
        compare.sync.connect_clicked(glib::clone!(#[weak] compare, move |_| compare.preview()));
        let hidden = Cell::new(settings::get().show_hidden);
        settings::on_change(glib::clone!(#[weak] compare, #[upgrade_or] false, move |s| {
            if hidden.replace(s.show_hidden) != s.show_hidden && compare.is_on() {
                compare.run();
            }
            true
        }));
        let dark = adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak] compare, move |_| {
            // The badges are drawn in the colours of the theme, which arrive with the next frame.
            glib::timeout_add_local_once(Duration::from_millis(60), move || if compare.is_on() && !compare.spinner.is_spinning() {
                compare.show();
            });
        }));
        let dark = Cell::new(Some(dark));
        compare.widget.connect_destroy(move |_| if let Some(id) = dark.take() {
            adw::StyleManager::default().disconnect(id);
        });
        compare
    }

    pub fn is_on(&self) -> bool {
        self.folders.borrow().is_some()
    }

    pub fn toggle(self: &Rc<Self>) {
        if self.is_on() {
            return self.end();
        }
        let Some(folders) = self.tab.upgrade().and_then(|t| folders(&t)) else { return };
        self.folders.replace(Some(folders));
        self.deep.set(false);
        self.run();
        self.widget.set_reveal_child(true);
    }

    pub fn end(&self) {
        self.running.borrow().cancel();
        self.folders.take();
        self.spinner.stop();
        self.widget.set_reveal_child(false);
        if let Some(tab) = self.tab.upgrade() {
            tab.panes().iter().for_each(|p| p.set_marks(HashMap::new()));
        }
    }

    /// A pane went elsewhere, or closed.
    pub fn follow(&self) {
        if self.is_on() && self.tab.upgrade().and_then(|t| folders(&t)) != *self.folders.borrow() {
            self.end();
        }
    }

    /// A folder was read again, so something in it may have changed.
    pub fn changed(self: &Rc<Self>) {
        if !self.is_on() || self.due.replace(true) {
            return;
        }
        glib::timeout_add_local_once(Duration::from_millis(350), glib::clone!(#[weak(rename_to = compare)] self, move || {
            compare.due.set(false);
            if compare.is_on() {
                // Reading every file again after each change would keep the drive busy for nothing.
                compare.deep.set(false);
                compare.run();
            }
        }));
    }

    fn run(self: &Rc<Self>) {
        let Some((left, right)) = self.folders.borrow().clone() else { return };
        let cancel = Cancel::default();
        self.running.replace(cancel.clone()).cancel();
        let (hidden, deep) = (settings::get().show_hidden, self.deep.get());
        self.spinner.start();
        self.spinner.set_visible(true);
        self.contents.set_sensitive(false);
        self.sync.set_sensitive(false);
        if self.chips.first_child().is_none() || deep {
            self.chips.set_visible(false);
            self.message.set_visible(true);
            self.message.set_label(if deep { t!("Reading the files on both sides…") } else { t!("Comparing the two folders…") });
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = compare)] self, async move {
            let stop = cancel.clone();
            let done = gio::spawn_blocking(move || core::compare(&left, &right, hidden, deep, &stop)).await;
            if cancel.is_cancelled() {
                return;
            }
            compare.spinner.stop();
            compare.spinner.set_visible(false);
            match done {
                Ok(Ok(result)) => {
                    compare.result.replace(Rc::new(result));
                    compare.show();
                }
                Ok(Err(e)) => {
                    compare.chips.set_visible(false);
                    compare.message.set_visible(true);
                    compare.message.set_label(&t!("The folders could not be compared. {why}", why = obsidra_core::ops::explain(&e)));
                }
                Err(_) => compare.end(),
            }
        }));
    }

    fn show(&self) {
        let result = self.result.borrow().clone();
        if let Some(tab) = self.tab.upgrade() {
            for (i, pane) in tab.panes().iter().enumerate() {
                pane.set_marks(marks(&result.found, i == 1));
            }
        }
        while let Some(chip) = self.chips.first_child() {
            self.chips.remove(&chip);
        }
        let count = |state: State| result.found.iter().filter(|d| d.state == state).count();
        let chip = |state: State, right: bool, text: String| {
            if count(state) == 0 {
                return;
            }
            let line = gtk::Box::builder().spacing(6).css_classes(["compare-chip"]).build();
            line.append(&gtk::Image::builder().paintable(&mark(state, right).picture(self.widget.upcast_ref()).expect("our own colour")).pixel_size(16).build());
            line.append(&gtk::Label::new(Some(&text)));
            self.chips.append(&gtk::FlowBoxChild::builder().child(&line).focusable(false).build());
        };
        chip(State::OnlyLeft, false, t!("{count} only on the left", count = count(State::OnlyLeft)));
        chip(State::OnlyRight, true, t!("{count} only on the right", count = count(State::OnlyRight)));
        chip(State::LeftNewer, false, t!("{count} newer on the left", count = count(State::LeftNewer)));
        chip(State::RightNewer, true, t!("{count} newer on the right", count = count(State::RightNewer)));
        chip(State::Different, false, t!("{count} different", count = count(State::Different)));
        let same = result.found.is_empty();
        self.chips.set_visible(!same);
        self.message.set_visible(same);
        self.message.set_label(&match (result.unread.len(), self.deep.get()) {
            (0, false) => t!("Nothing differs in size or date. Files on both sides: {same}.", same = result.same),
            (0, true) => t!("The files are the same, byte for byte. Files on both sides: {same}.", same = result.same),
            (n, _) => t!("Nothing differs, but {n} folders could not be read.", n),
        });
        self.contents.set_label(if self.deep.get() { t!("Compare again") } else { t!("Compare contents") });
        self.contents.set_tooltip_text(Some(t!("Reads every file with the same size on both sides. Takes a while in large folders.")));
        self.contents.set_sensitive(true);
        self.contents.set_visible(result.same > 0 || !same);
        self.sync.set_visible(!same);
        self.sync.set_sensitive(true);
        let notes = [
            Some(t!("Files that are the same: {same}", same = result.same)),
            (!settings::get().show_hidden).then(|| t!("Hidden files are left out while they are not shown").to_owned()),
            (!result.unread.is_empty()).then(|| t!("Folders that could not be read: {count}", count = result.unread.len())),
        ];
        self.chips.set_tooltip_text(Some(&notes.into_iter().flatten().collect::<Vec<_>>().join("\n")));
    }

    fn preview(&self) {
        let (Some(folders), Some(window)) = (self.folders.borrow().clone(), self.widget.root().and_downcast::<Window>()) else { return };
        preview(&window, folders, self.result.borrow().clone());
    }
}

/// The preview's state: what would happen to each difference, and what is ticked.
struct Preview {
    result: Rc<Comparison>,
    plans: RefCell<Vec<Plan>>,
    ticks: RefCell<Vec<bool>>,
    /// Positions in `result.found`, in the order shown.
    order: RefCell<Vec<usize>>,
}

impl Preview {
    fn turn(&self, way: Way) {
        let plans: Vec<Plan> = self.result.found.iter().map(|d| core::plan(d.state, way)).collect();
        let mut order: Vec<usize> = (0..plans.len()).collect();
        order.sort_by(|&a, &b| (plans[a].act, &self.result.found[a].path).cmp(&(plans[b].act, &self.result.found[b].path)));
        self.ticks.replace(plans.iter().map(Plan::is_safe).collect());
        self.plans.replace(plans);
        self.order.replace(order);
    }

    fn count(&self, act: Act, ticked: bool) -> usize {
        self.plans.borrow().iter().zip(&*self.ticks.borrow()).filter(|(p, t)| p.act == act && (**t || !ticked)).count()
    }
}

fn date(entry: &Entry) -> String {
    crate::lang::moment(entry.modified, t!("%-d %b %Y, %H:%M"))
}

/// What happens to this one, in words, and whether they are a warning.
fn words(d: &Difference, plan: Plan) -> (String, bool) {
    let (new, old) = if plan.right { (&d.left, &d.right) } else { (&d.right, &d.left) };
    let folder = new.as_ref().or(old.as_ref()).is_some_and(|e| e.is_dir() && !e.is_link);
    let files = tn!("{n} file", "{n} files", n = d.files);
    match plan.act {
        Act::Copy => (match (plan.right, folder) {
            (true, false) => t!("Copied to the right").into(),
            (false, false) => t!("Copied to the left").into(),
            (true, true) => t!("Folder copied to the right, {files}", files),
            (false, true) => t!("Folder copied to the left, {files}", files),
        }, false),
        Act::Remove => (match (plan.right, folder) {
            (true, false) => t!("Only on the right. Goes to the trash").into(),
            (false, false) => t!("Only on the left. Goes to the trash").into(),
            (true, true) => t!("Folder only on the right, {files}. Goes to the trash", files),
            (false, true) => t!("Folder only on the left, {files}. Goes to the trash", files),
        }, true),
        Act::Leave => (t!("Different, and nothing says which one is newer. Choose a direction to settle it.").into(), false),
        Act::Replace => {
            let (new, old) = (new.as_ref().map(date).unwrap_or_default(), old.as_ref().map(date).unwrap_or_default());
            (match (plan.right, plan.older_wins) {
                (true, false) => t!("Replaces the right one of {old} with the one of {new}", old, new),
                (false, false) => t!("Replaces the left one of {old} with the one of {new}", old, new),
                (true, true) => t!("The right one is newer: {old}. It would be replaced with the one of {new}", old, new),
                (false, true) => t!("The left one is newer: {old}. It would be replaced with the one of {new}", old, new),
            }, plan.older_wins)
        }
    }
}

fn preview(window: &Window, (left, right): (PathBuf, PathBuf), result: Rc<Comparison>) {
    let state = Rc::new(Preview { result, plans: RefCell::default(), ticks: RefCell::default(), order: RefCell::default() });
    let name = |p: &Path| obsidra_core::Location::Path(p.into()).title();
    let cancel = gtk::Button::with_label(t!("Cancel"));
    let go = gtk::Button::builder().label(t!("Synchronise")).css_classes(["suggested-action"]).build();
    let head = adw::HeaderBar::builder().css_classes(["dialog-head"]).show_end_title_buttons(false).show_start_title_buttons(false).build();
    head.set_title_widget(Some(&adw::WindowTitle::new(t!("Synchronise"), &t!("{one} and {other}", one = name(&left), other = name(&right)))));
    head.pack_start(&cancel);
    head.pack_end(&go);

    let cards = gtk::Box::builder().spacing(8).homogeneous(true).build();
    let summary = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["heading"]).build();
    let trash = gtk::CheckButton::new();
    let note = gtk::Label::builder().label(t!("Replaced versions go to the trash, and Undo turns all of it around.")).xalign(0.0).wrap(true).css_classes(["soft", "caption"]).build();
    let top = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_start(18).margin_end(18).margin_top(4).margin_bottom(12).build();
    for part in [cards.upcast_ref::<gtk::Widget>(), summary.upcast_ref(), note.upcast_ref(), trash.upcast_ref()] {
        top.append(part);
    }
    summary.set_margin_top(8);

    let rows = gio::ListStore::new::<glib::BoxedAnyObject>();
    let tell = Rc::new(glib::clone!(#[strong] state, #[weak] summary, #[weak] go, #[weak] trash, move || {
        let (copy, replace, remove) = (state.count(Act::Copy, true), state.count(Act::Replace, true), state.count(Act::Remove, true));
        summary.set_label(&if copy + replace + remove == 0 {
            t!("Nothing is ticked, so nothing will change").to_owned()
        } else {
            t!("To copy: {copy}. To replace: {replace}. To move to the trash: {remove}.", copy, replace, remove)
        });
        go.set_sensitive(copy + replace + remove > 0);
        let all = state.count(Act::Remove, false);
        trash.set_visible(all > 0);
        trash.set_label(Some(&t!("Also move what is missing on the other side to the trash ({all})", all)));
        trash.set_inconsistent(remove > 0 && remove < all);
    }));
    let refill = Rc::new(glib::clone!(#[strong] state, #[strong] rows, move || {
        let all: Vec<glib::BoxedAnyObject> = state.order.borrow().iter().map(|i| glib::BoxedAnyObject::new(*i)).collect();
        rows.splice(0, rows.n_items(), &all);
    }));

    let quiet = Rc::new(Cell::new(false));
    let mut leader: Option<gtk::ToggleButton> = None;
    let (l, r) = (name(&left), name(&right));
    for (way, icon, title, about) in [
        (Way::ToRight, "go-next-symbolic", t!("Left to right"), t!("Makes {r} like {l}", r, l)),
        (Way::ToLeft, "go-previous-symbolic", t!("Right to left"), t!("Makes {l} like {r}", l, r)),
        (Way::Both, "object-flip-horizontal-symbolic", t!("Both ways"), t!("The newer version wins, nothing is removed").to_owned()),
    ] {
        let inside = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
        inside.append(&gtk::Image::from_icon_name(icon));
        inside.append(&gtk::Label::builder().label(title).css_classes(["card-name"]).build());
        inside.append(&gtk::Label::builder().label(about).css_classes(["caption", "soft"]).wrap(true).wrap_mode(pango::WrapMode::WordChar).justify(gtk::Justification::Center).build());
        let card = gtk::ToggleButton::builder().child(&inside).css_classes(["choice-card"]).build();
        card.set_group(leader.as_ref());
        card.connect_toggled(glib::clone!(#[strong] state, #[strong] tell, #[strong] refill, #[strong] quiet, #[weak] trash, move |c| if c.is_active() {
            state.turn(way);
            quiet.set(true);
            trash.set_active(false);
            quiet.set(false);
            refill();
            tell();
        }));
        cards.append(&card);
        leader.get_or_insert(card);
    }
    trash.connect_toggled(glib::clone!(#[strong] state, #[strong] tell, #[strong] refill, #[strong] quiet, move |c| if !quiet.get() {
        for (tick, plan) in state.ticks.borrow_mut().iter_mut().zip(&*state.plans.borrow()) {
            if plan.act == Act::Remove {
                *tick = c.is_active();
            }
        }
        refill();
        tell();
    }));

    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(glib::clone!(#[strong] state, #[strong] tell, move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
        let line = gtk::Box::builder().spacing(12).css_classes(["sync-row"]).build();
        let check = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).hexpand(true).valign(gtk::Align::Center).build();
        text.append(&gtk::Label::builder().xalign(0.0).single_line_mode(true).ellipsize(pango::EllipsizeMode::Middle).build());
        text.append(&gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["caption"]).build());
        line.append(&check);
        line.append(&gtk::Image::new());
        line.append(&text);
        line.append(&gtk::Label::builder().css_classes(["soft", "caption"]).build());
        item.set_child(Some(&line));
        item.set_activatable(false);
        check.connect_toggled(glib::clone!(#[weak] item, #[strong] state, #[strong] tell, move |c| {
            let Some(at) = item.item().and_downcast::<glib::BoxedAnyObject>().map(|b| *b.borrow::<usize>()) else { return };
            // Rows are used again for other files; only a real change counts.
            if std::mem::replace(&mut state.ticks.borrow_mut()[at], c.is_active()) != c.is_active() {
                tell();
            }
        }));
    }));
    factory.connect_bind(glib::clone!(#[strong] state, move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
        let at = *item.item().and_downcast::<glib::BoxedAnyObject>().expect("our item").borrow::<usize>();
        let (d, plan, ticked) = (&state.result.found[at], state.plans.borrow()[at], state.ticks.borrow()[at]);
        let mut parts = std::iter::successors(item.child().and_then(|c| c.first_child()), |c| c.next_sibling());
        let check = parts.next().and_downcast::<gtk::CheckButton>().expect("the check");
        let icon = parts.next().and_downcast::<gtk::Image>().expect("the icon");
        let text = parts.next().expect("the text");
        let size = parts.next().and_downcast::<gtk::Label>().expect("the size");
        let path = d.path.display().to_string();
        check.set_active(ticked);
        check.set_opacity(if plan.act == Act::Leave { 0.0 } else { 1.0 });
        check.set_sensitive(plan.act != Act::Leave);
        check.set_tooltip_text(Some(t!("Do this one")));
        check.update_property(&[gtk::accessible::Property::Label(&path)]);
        let (name, says) = match (plan.act, plan.right) {
            (Act::Copy | Act::Replace, true) => ("go-next-symbolic", t!("From left to right")),
            (Act::Copy | Act::Replace, false) => ("go-previous-symbolic", t!("From right to left")),
            (Act::Remove, _) => ("user-trash-symbolic", t!("Moved to the trash")),
            (Act::Leave, _) => ("dialog-question-symbolic", t!("Left as it is")),
        };
        icon.set_icon_name(Some(name));
        icon.set_tooltip_text(Some(says));
        let (what, warn) = words(d, plan);
        text.first_child().and_downcast::<gtk::Label>().expect("the name").set_label(&path);
        let about = text.last_child().and_downcast::<gtk::Label>().expect("the words");
        about.set_label(&what);
        about.set_css_classes(&["caption", if warn { "sync-warning" } else { "soft" }]);
        let bytes = if plan.act == Act::Replace { if plan.right { d.left.as_ref() } else { d.right.as_ref() }.map_or(0, |e| e.size) } else { d.bytes };
        size.set_label(&if plan.act == Act::Leave { String::new() } else { format::size(bytes) });
    }));
    let list = gtk::ListView::builder().model(&gtk::NoSelection::new(Some(rows))).factory(&factory).css_classes(["sync-list"]).build();
    list.update_property(&[gtk::accessible::Property::Label(t!("What will be done"))]);
    let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).css_classes(["sync-scroll"]).build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&top);
    body.append(&scroll);
    let page = adw::ToolbarView::builder().content(&body).build();
    page.add_top_bar(&head);
    let dialog = adw::Dialog::builder().title(t!("Synchronise")).content_width(680).content_height(640).child(&page).build();
    leader.expect("three cards").set_active(true);
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        dialog.close();
        let (plans, ticks) = (state.plans.borrow(), state.ticks.borrow());
        let ticked: Vec<(&Path, Plan)> = state.result.found.iter().zip(&*plans).zip(&*ticks).filter(|(_, t)| **t).map(|((d, p), _)| (d.path.as_path(), *p)).collect();
        transfers::start(&window, core::request(&left, &right, &ticked));
    }));
    dialog.present(Some(window));
}

/// For the listing: draws the mark of this row, when there is one.
pub fn paint(pane: &Pane, on: &gtk::Widget, entry: &Entry, snapshot: &gtk::Snapshot, icon: &graphene::Rect) {
    if let Some(mark) = pane.mark_of(entry) {
        mark.paint(on, snapshot, icon);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_carry_the_mark_of_what_is_in_them() {
        let entry = || Some(Entry { dir: Path::new("/").into(), name: "x".into(), kind: obsidra_core::Kind::File, is_link: false, broken: false, size: 0, modified: 0, created: None, mode: 0, uid: 0, gid: 0 });
        let d = |path: &str, state, l: bool, r: bool| Difference { path: path.into(), left: entry().filter(|_| l), right: entry().filter(|_| r), state, files: 1, bytes: 0 };
        let found = [d("a", State::OnlyLeft, true, false), d("b/c/d", State::OnlyRight, false, true), d("e", State::LeftNewer, true, true)];
        let (left, right) = (marks(&found, false), marks(&found, true));
        assert_eq!((left.len(), right.len()), (3, 2));
        assert_eq!((left[&OsString::from("a")], left[&OsString::from("b")], right[&OsString::from("b")]), (Mark::Only, Mark::Different, Mark::Different));
        assert_eq!((left[&OsString::from("e")], right[&OsString::from("e")]), (Mark::Newer, Mark::Older));
    }
}
