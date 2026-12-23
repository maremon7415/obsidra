//! The tree of a JSON, YAML, TOML, XML or property list file, beside its text: each part leads to its place, and the
//! place of the cursor shows in the tree.

use crate::settings;
use crate::ui;
use crate::viewer::syntax;
use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::lang::tr;
use obsidra_core::t;
use obsidra_core::text::secret::{Finder, Hide, is_secret};
use obsidra_core::text::tree::{ini, Form, Item, Key, Kids, TOP, Tree, What};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

/// Up to this size a part is read while the user waits, which takes no longer than a frame or two.
const AT_ONCE: usize = 2 << 20;
/// Larger files are read into memory only when their tree is asked for.
const ASKED: u64 = 64 << 20;
/// Rows that are added at once.
const PORTION: u32 = 6000;
/// Below this size as much is unfolded from the start as can be seen at a glance.
const SMALL: usize = 8 << 10;
/// Rows that are looked through for the ones that are unfolded.
const LOOKED: u32 = 5000;

mod rows {
    use super::*;

    /// The parts inside of one. There may be millions, so each is made only when it is shown.
    #[derive(Default)]
    pub struct Rows {
        pub all: OnceCell<(Arc<Tree>, Arc<Kids>)>,
        pub shown: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Rows {
        const NAME: &'static str = "ObsidraOutlineRows";
        type Type = super::Rows;
        type Interfaces = (gio::ListModel,);
    }
    impl ObjectImpl for Rows {}
    impl ListModelImpl for Rows {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }
        fn n_items(&self) -> u32 {
            self.shown.get()
        }
        fn item(&self, at: u32) -> Option<glib::Object> {
            let (tree, kids) = self.all.get()?;
            tree.item(kids, at as usize).map(|i| glib::BoxedAnyObject::new(i).upcast())
        }
    }
}

glib::wrapper! {
    pub struct Rows(ObjectSubclass<rows::Rows>) @implements gio::ListModel;
}

impl Rows {
    fn fill(&self, tree: Arc<Tree>, kids: Arc<Kids>) {
        if self.imp().all.set((tree, kids)).is_ok() && self.more() {
            glib::timeout_add_local(Duration::from_millis(12), glib::clone!(#[weak(rename_to = rows)] self, #[upgrade_or] glib::ControlFlow::Break, move || {
                if rows.more() { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
            }));
        }
    }

    /// Shows a portion more, and says whether there are others. GTK takes microseconds for each row, seen or not:
    /// seconds for a million.
    fn more(&self) -> bool {
        let (count, shown) = (self.imp().all.get().map_or(0, |a| a.1.len() as u32), self.imp().shown.get());
        let step = (count - shown).min(PORTION);
        self.imp().shown.set(shown + step);
        if step > 0 {
            self.items_changed(shown, 0, step);
        }
        shown + step < count
    }
}

/// Where the text comes from.
pub enum Source {
    Here(Arc<[u8]>),
    /// A file and its size.
    File(Arc<std::fs::File>, u64),
}

pub struct Outline {
    me: Weak<Outline>,
    pub widget: adw::BreakpointBin,
    pub toggle: gtk::ToggleButton,
    /// Says what is wrong with the text, and leads there.
    pub flaw: gtk::Button,
    split: adw::OverlaySplitView,
    list: gtk::ListView,
    path: gtk::Label,
    /// What a setting means.
    means: gtk::Label,
    stage: gtk::Stack,
    said: gtk::Label,
    form: Form,
    hide: Hide,
    bare: Cell<bool>,
    now: RefCell<Option<Read>>,
    model: RefCell<Option<gtk::TreeListModel>>,
    /// What the thread has read already, by the part it is in.
    ready: RefCell<HashMap<u32, Arc<Kids>>>,
    source: RefCell<Option<Source>>,
    /// Which reading is the last one, and which place was asked for last.
    turn: Cell<u64>,
    asked: Cell<u64>,
    /// Chosen by us, not by the user.
    quiet: Cell<bool>,
    go: Box<dyn Fn(Range<usize>)>,
    copied: Box<dyn Fn(&str)>,
}

/// A tree, and the text it was read from.
type Read = (Arc<Tree>, Arc<[u8]>);

impl Outline {
    /// `go` shows a part of the text; `copied` says so.
    pub fn new(form: Form, hide: Hide, content: &impl IsA<gtk::Widget>, go: impl Fn(Range<usize>) + 'static, copied: impl Fn(&str) + 'static) -> Rc<Self> {
        let list = gtk::ListView::builder().single_click_activate(false).css_classes(["navigation-sidebar", "outline"]).build();
        list.update_property(&[gtk::accessible::Property::Label(t!("Structure"))]);
        let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).build();
        let said = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).css_classes(["soft"]).margin_start(18).margin_end(18).build();
        let stage = gtk::Stack::new();
        stage.add_named(&gtk::Spinner::builder().spinning(true).width_request(24).height_request(24).halign(gtk::Align::Center).valign(gtk::Align::Center).build(), Some("wait"));
        stage.add_named(&scroll, Some("tree"));
        stage.add_named(&said, Some("said"));
        let path = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Start).selectable(true).css_classes(["monospace", "caption"]).build();
        let foot = gtk::Box::builder().spacing(2).css_classes(["outline-foot"]).build();
        foot.append(&path);
        let copy_path = ui::icon_button("obsidra-copy-path-symbolic", t!("Copy the path"));
        let copy_value = ui::icon_button("edit-copy-symbolic", t!("Copy the value"));
        let fold = ui::icon_button("obsidra-fold-symbolic", t!("Fold all"));
        for b in [&copy_path, &copy_value, &fold] {
            b.set_focus_on_click(false);
            foot.append(b);
        }
        let side = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["outline-side"]).build();
        side.append(&stage);
        let means = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft", "caption", "outline-means"]).visible(false).build();
        side.append(&means);
        side.append(&foot);
        let split = adw::OverlaySplitView::builder().content(content).sidebar(&side).sidebar_position(gtk::PackType::End).min_sidebar_width(260.0).max_sidebar_width(560.0).sidebar_width_fraction(0.4).show_sidebar(false).css_classes(["kind-split"]).build();
        let widget = adw::BreakpointBin::builder().width_request(240).height_request(160).child(&split).hexpand(true).vexpand(true).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 700sp").expect("is well written"));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        widget.add_breakpoint(narrow);
        let toggle = gtk::ToggleButton::builder().focus_on_click(false).icon_name("obsidra-tree-symbolic").tooltip_text(t!("Structure")).css_classes(["flat"]).valign(gtk::Align::Center).build();
        toggle.update_property(&[gtk::accessible::Property::Label(t!("Structure"))]);
        let flaw = gtk::Button::builder().css_classes(["flat", "flaw"]).focus_on_click(false).visible(false).build();
        let outline = Rc::new_cyclic(|me| Outline {
            me: me.clone(),
            widget,
            toggle,
            flaw,
            split,
            list,
            path,
            means,
            stage,
            said,
            form,
            hide,
            bare: Cell::default(),
            now: RefCell::default(),
            model: RefCell::default(),
            ready: RefCell::default(),
            source: RefCell::default(),
            turn: Cell::default(),
            asked: Cell::default(),
            quiet: Cell::default(),
            go: Box::new(go),
            copied: Box::new(copied),
        });
        outline.list.set_factory(Some(&outline.factory()));
        outline.connect(&copy_path, &copy_value, &fold);
        outline
    }

    fn connect(self: &Rc<Self>, copy_path: &gtk::Button, copy_value: &gtk::Button, fold: &gtk::Button) {
        copy_path.connect_clicked(glib::clone!(#[weak(rename_to = o)] self, move |_| o.copy(false)));
        copy_value.connect_clicked(glib::clone!(#[weak(rename_to = o)] self, move |_| o.copy(true)));
        fold.connect_clicked(glib::clone!(#[weak(rename_to = o)] self, move |_| if let Some(model) = &*o.model.borrow() {
            o.quiet.set(true);
            // From the top: what is folded takes what is in it along.
            let mut at = 0;
            while let Some(row) = model.row(at) {
                row.set_expanded(false);
                at += 1;
            }
            o.quiet.set(false);
        }));
        for button in [copy_path, copy_value] {
            self.path.bind_property("label", button, "sensitive").transform_to(|_, path: &str| Some(!path.is_empty())).sync_create().build();
        }
        self.flaw.connect_clicked(glib::clone!(#[weak(rename_to = o)] self, move |_| {
            let at = o.now.borrow().as_ref().and_then(|(tree, _)| tree.flaw.as_ref().map(|f| f.at));
            if let Some(at) = at {
                (o.go)(at..at);
            }
        }));
        self.toggle.connect_toggled(glib::clone!(#[weak(rename_to = o)] self, move |b| {
            o.split.set_show_sidebar(b.is_active());
            if !o.quiet.get() {
                settings::update(|s| s.editor.outline = b.is_active());
            }
            if b.is_active() && o.now.borrow().is_none() {
                o.read(vec![]);
            }
        }));
        self.split.connect_show_sidebar_notify(glib::clone!(#[weak(rename_to = o)] self, move |s| if s.shows_sidebar() != o.toggle.is_active() {
            o.quiet.set(true);
            o.toggle.set_active(s.shows_sidebar());
            o.quiet.set(false);
        }));
        // In a narrow window it would lie over the text, which nobody has asked for.
        self.split.connect_collapsed_notify(glib::clone!(#[weak(rename_to = o)] self, move |s| {
            let large = matches!(&*o.source.borrow(), Some(Source::File(_, len)) if *len > ASKED);
            o.quiet.set(true);
            o.toggle.set_active(!s.is_collapsed() && !large && settings::get().editor.outline);
            o.quiet.set(false);
        }));
        adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak(rename_to = o)] self, move |_| o.list.set_factory(Some(&o.factory()))));
        self.list.connect_activate(glib::clone!(#[weak(rename_to = o)] self, move |_, at| if let Some(row) = o.model.borrow().as_ref().and_then(|m| m.row(at)) {
            row.set_expanded(!row.is_expanded());
        }));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = o)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            if key == gdk::Key::c && mods.contains(gdk::ModifierType::CONTROL_MASK) {
                o.copy(true);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }));
        self.list.add_controller(keys);
        ui::on_context(&self.list, glib::clone!(#[weak(rename_to = o)] self, move |at| {
            // The row under the pointer, which the click has not chosen yet.
            let under = at.and_then(|(x, y)| o.list.pick(x, y, gtk::PickFlags::DEFAULT)).and_then(|w| w.ancestor(gtk::TreeExpander::static_type()).or(w.first_child())).and_downcast::<gtk::TreeExpander>().and_then(|e| e.list_row());
            if let (Some(row), Some(pick)) = (under, o.list.model().and_downcast::<gtk::SingleSelection>()) {
                pick.set_selected(row.position());
            }
            let act = |value| -> Box<dyn Fn()> {
                let o = o.clone();
                Box::new(move || o.copy(value))
            };
            ui::popup(&o.list, at, vec![(t!("Copy the path"), act(false)), (t!("Copy the value"), act(true))]);
        }));
    }

    /// Takes up a text, or the same one after a change. What was unfolded stays so.
    pub fn show(&self, source: Source) {
        let large = matches!(source, Source::File(_, len) if len > ASKED);
        self.source.replace(Some(source));
        self.quiet.set(true);
        if self.now.borrow().is_none() {
            self.toggle.set_active(settings::get().editor.outline && !large && !self.split.is_collapsed());
        }
        self.quiet.set(false);
        // A large file is not read for the mistakes in it alone.
        if self.toggle.is_active() || !large {
            let open = self.unfolded();
            self.read(open);
        }
    }

    fn read(&self, open: Vec<Vec<Key>>) {
        let (Some(me), Some(source)) = (self.me.upgrade(), self.source.take()) else { return };
        let form = self.form;
        let size = match &source { Source::Here(t) => t.len() as u64, Source::File(_, len) => *len };
        if size > form.largest() {
            self.say(t!("This file is too large to show its structure"));
            return;
        }
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        glib::spawn_future_local(async move {
            let done = gio::spawn_blocking(move || {
                let text: Arc<[u8]> = match source {
                    Source::Here(text) => text,
                    Source::File(file, len) => super::pages::read(&file, 0, len as usize).into(),
                };
                let tree = Tree::read(text.clone(), form);
                let top = tree.kids(TOP);
                (Arc::new(tree), text, Arc::new(top))
            }).await;
            let Ok((tree, text, top)) = done else { return me.say(t!("Something went wrong.")) };
            if me.turn.get() != turn {
                return;
            }
            me.flaw.set_visible(tree.flaw.is_some());
            if let Some(flaw) = &tree.flaw {
                let (line, column) = flaw.place(&text);
                me.flaw.set_label(&t!("Mistake in line {line}", line));
                me.flaw.set_tooltip_text(Some(&t!("Line {line}, column {column}: {what}", line, column, what = flaw.what)));
            }
            // While something is typed the text is often broken for a moment; the tree of before says more then.
            if top.is_empty() && tree.flaw.is_some() && me.model.borrow().is_some() {
                return;
            }
            let small = me.model.borrow().is_none() && text.len() < SMALL;
            me.now.replace(Some((tree.clone(), text)));
            me.ready.borrow_mut().clear();
            let rows: Rows = glib::Object::new();
            rows.fill(tree, top.clone());
            let weak = me.me.clone();
            let model = gtk::TreeListModel::new(rows, false, false, move |item| {
                let part = item.downcast_ref::<glib::BoxedAnyObject>()?.borrow::<Item>().clone();
                weak.upgrade().filter(|_| part.folds).map(|o| o.inside(&part).upcast())
            });
            let pick = gtk::SingleSelection::builder().autoselect(false).can_unselect(true).model(&model).build();
            pick.connect_selected_item_notify(glib::clone!(#[weak(rename_to = o)] me, move |pick| o.picked(pick)));
            me.list.set_model(Some(&pick));
            me.model.replace(Some(model.clone()));
            me.path.set_label("");
            if top.is_empty() {
                me.say(t!("There is nothing in this file"));
            } else {
                me.stage.set_visible_child_name("tree");
            }
            open.iter().for_each(|keys| me.unfold(&model, keys));
            if let (1, Some(only)) = (top.len(), model.row(0)) {
                only.set_expanded(true);
            }
            if small {
                for depth in 0..4 {
                    if model.n_items() > 30 {
                        break;
                    }
                    (0..model.n_items()).rev().filter_map(|i| model.row(i)).filter(|r| r.depth() == depth && r.is_expandable()).for_each(|r| r.set_expanded(true));
                }
            }
        });
    }

    fn say(&self, text: &str) {
        self.said.set_label(text);
        self.stage.set_visible_child_name("said");
    }

    /// The parts inside of this one: at once when that is quick, else when a thread has read them.
    fn inside(&self, part: &Item) -> Rows {
        let rows: Rows = glib::Object::new();
        let Some((tree, _)) = self.now.borrow().clone() else { return rows };
        if let Some(kids) = self.ready.borrow_mut().remove(&part.id) {
            rows.fill(tree, kids);
        } else if part.at.len() < AT_ONCE || !matches!(self.form, Form::Json(_) | Form::Lines) {
            let kids = Arc::new(tree.kids(part.id));
            rows.fill(tree, kids);
        } else {
            let id = part.id;
            glib::spawn_future_local(glib::clone!(#[weak] rows, async move {
                let from = tree.clone();
                if let Ok(kids) = gio::spawn_blocking(move || Arc::new(from.kids(id))).await {
                    rows.fill(tree, kids);
                }
            }));
        }
        rows
    }

    /// The names of every part that is unfolded, from the outside in.
    fn unfolded(&self) -> Vec<Vec<Key>> {
        let Some(model) = self.model.borrow().clone() else { return vec![] };
        (0..model.n_items().min(LOOKED)).filter_map(|i| model.row(i)).filter(|r| r.is_expanded()).map(|r| chain(&r).into_iter().map(|i| i.key).collect()).collect()
    }

    fn unfold(&self, model: &gtk::TreeListModel, keys: &[Key]) {
        let mut row: Option<gtk::TreeListRow> = None;
        for key in keys {
            let next = |i: u32| match &row { Some(r) => r.child_row(i), None => model.child_row(i) };
            let named = |r: &gtk::TreeListRow| part(r).is_some_and(|p| p.key == *key);
            let found = match key {
                Key::Number(n) => next(*n as u32).filter(named),
                Key::Name(_) => None,
            };
            let Some(found) = found.or_else(|| (0..LOOKED).map_while(next).find(named)) else { return };
            found.set_expanded(true);
            row = Some(found);
        }
    }

    fn picked(&self, pick: &gtk::SingleSelection) {
        let Some(row) = pick.selected_item().and_downcast::<gtk::TreeListRow>() else { return };
        self.tell(&chain(&row));
        if !self.quiet.get() && let Some(part) = part(&row) {
            (self.go)(part.at);
        }
    }

    fn tell(&self, parts: &[Item]) {
        if let Some((tree, _)) = &*self.now.borrow() {
            let means = parts.last().filter(|_| self.form == Form::Ini).and_then(|p| if let Key::Name(name) = &p.key { ini::meaning(name) } else { None });
            self.means.set_visible(means.is_some());
            self.means.set_label(means.map_or("", tr));
            let path = tree.path(parts.iter());
            self.path.set_tooltip_text(Some(&path));
            self.path.set_label(&path);
        }
    }

    /// The path or the value of the row that is chosen.
    fn copy(&self, value: bool) {
        let row = self.list.model().and_downcast::<gtk::SingleSelection>().and_then(|p| p.selected_item()).and_downcast::<gtk::TreeListRow>();
        let (Some(row), Some((tree, text))) = (row, self.now.borrow().clone()) else { return };
        let Some(part) = part(&row) else { return };
        if value {
            self.list.clipboard().set_text(&tree.value(&part, &text));
            (self.copied)(t!("The value was copied"));
        } else {
            self.list.clipboard().set_text(&tree.path(chain(&row).iter()));
            (self.copied)(t!("The path was copied"));
        }
    }

    /// The cursor is at this byte of the text. Its part is shown in the tree.
    pub fn at(&self, place: usize) {
        let Some(me) = self.me.upgrade() else { return };
        let turn = self.asked.get() + 1;
        self.asked.set(turn);
        if !self.toggle.is_active() {
            return;
        }
        glib::timeout_add_local_once(Duration::from_millis(150), glib::clone!(#[weak(rename_to = o)] me, move || {
            let Some((tree, _)) = o.now.borrow().clone().filter(|_| o.asked.get() == turn) else { return };
            glib::spawn_future_local(async move {
                let from = tree.clone();
                let Ok((found, kids)) = gio::spawn_blocking(move || {
                    let found = from.at(place);
                    // What the rows on the way will ask for.
                    let kids: Vec<_> = found.iter().filter(|f| f.1.folds && f.1.at.len() >= AT_ONCE).map(|f| (f.1.id, Arc::new(from.kids(f.1.id)))).collect();
                    (found, kids)
                }).await else { return };
                let same = o.now.borrow().as_ref().is_some_and(|n| Arc::ptr_eq(&n.0, &tree));
                if o.asked.get() == turn && same {
                    o.ready.borrow_mut().extend(kids);
                    let there = o.reveal(&found);
                    o.ready.borrow_mut().clear();
                    if !there {
                        // Its rows are still being added.
                        o.at(place);
                    }
                }
            });
        }));
    }

    /// Whether the rows were there.
    fn reveal(&self, found: &[(usize, Item)]) -> bool {
        let Some(model) = self.model.borrow().clone() else { return true };
        let mut row: Option<gtk::TreeListRow> = None;
        for (i, _) in found {
            let next = match &row {
                Some(r) => {
                    r.set_expanded(true);
                    r.child_row(*i as u32)
                }
                None => model.child_row(*i as u32),
            };
            if next.is_none() {
                return false;
            }
            row = next;
        }
        let (Some(row), Some(pick)) = (row, self.list.model().and_downcast::<gtk::SingleSelection>()) else { return true };
        self.quiet.set(true);
        pick.set_selected(row.position());
        self.quiet.set(false);
        self.list.scroll_to(row.position(), gtk::ListScrollFlags::NONE, None);
        true
    }

    /// Whether values such as passwords are readable.
    pub fn show_all(&self, on: bool) {
        self.bare.set(on);
        // Every row is made anew.
        self.list.set_factory(Some(&self.factory()));
    }

    /// The text that the tree was made of.
    pub fn text(&self) -> Option<Arc<[u8]>> {
        self.now.borrow().as_ref().map(|n| n.1.clone())
    }

    fn masked(&self, part: &Item) -> String {
        const DOTS: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";
        if self.hide == Hide::Nothing || self.bare.get() {
            return part.text.clone();
        }
        if !part.folds && !part.text.is_empty() && matches!(&part.key, Key::Name(name) if is_secret(name)) {
            return DOTS.into();
        }
        let mut out = String::new();
        let mut at = 0;
        for secret in Finder::new(self.hide).next(&part.text) {
            out.extend([&part.text[at..secret.start], DOTS]);
            at = secret.end;
        }
        out + &part.text[at..]
    }

    fn factory(&self) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let label = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).single_line_mode(true).css_classes(["monospace"]).build();
            item.set_child(Some(&gtk::TreeExpander::builder().child(&label).build()));
        });
        let me = self.me.clone();
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let (Some(row), Some(expander), Some(o)) = (item.item().and_downcast::<gtk::TreeListRow>(), item.child().and_downcast::<gtk::TreeExpander>(), me.upgrade()) else { return };
            expander.set_list_row(Some(&row));
            let (Some(label), Some(part)) = (expander.child().and_downcast::<gtk::Label>(), part(&row)) else { return };
            let key = match &part.key {
                Key::Name(name) => name.clone(),
                Key::Number(n) => n.to_string(),
            };
            let value = o.masked(&part);
            let gap = if value.is_empty() { "" } else { "  " };
            label.set_label(&format!("{key}{gap}{value}"));
            let attrs = pango::AttrList::new();
            let colour = |from: usize, to: usize, kind: u8| {
                let (r, g, b) = syntax::colour(kind, adw::StyleManager::default().is_dark());
                let mut a = pango::AttrColor::new_foreground(u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257);
                a.set_start_index(from as u32);
                a.set_end_index(to as u32);
                attrs.insert(a);
            };
            match (&part.key, part.what) {
                (Key::Number(_), _) => colour(0, key.len(), syntax::COMMENT),
                (_, What::Side) => colour(0, key.len(), 7),
                _ => {}
            }
            colour(key.len(), key.len() + 2 + value.len(), match part.what {
                What::Text | What::Side => syntax::STRING,
                What::Number => 3,
                What::Word => 4,
                What::Object | What::List => syntax::COMMENT,
            });
            label.set_attributes(Some(&attrs));
            item.set_accessible_label(&format!("{key} {value}"));
        });
        factory
    }
}

fn part(row: &gtk::TreeListRow) -> Option<Item> {
    Some(row.item().and_downcast::<glib::BoxedAnyObject>()?.borrow::<Item>().clone())
}

/// A row and all that it is in, from the outside in.
fn chain(row: &gtk::TreeListRow) -> Vec<Item> {
    let mut all: Vec<Item> = std::iter::successors(Some(row.clone()), |r| r.parent()).filter_map(|r| part(&r)).collect();
    all.reverse();
    all
}
