//! Marks on the pages of a PDF, and what is written in its form.

use super::change::State;
use super::{Paged, faces};
use crate::pages::notes::{Field, FieldKind, Seen};
use crate::pages::write::notes::{Edit, Kind, NOTE, Note, thick};
use crate::pages::{self, Answer, Ask, Rect, view::Tool};
use crate::ui;
use crate::viewer::picture::edit::{row, spot, toggle};
use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::{lang::tr, mark, t};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const TOOLS: [(Kind, &str, &str); 5] = [
    (Kind::Highlight, "obsidra-draw-marker-symbolic", mark!("Highlight words")),
    (Kind::Underline, "obsidra-underline-symbolic", mark!("Underline words")),
    (Kind::StrikeOut, "obsidra-strike-out-symbolic", mark!("Strike out words")),
    (Kind::Note, "obsidra-note-symbolic", mark!("Put a note on the page")),
    (Kind::Pen, "obsidra-draw-pen-symbolic", mark!("Draw with a pen")),
];

/// Light ones for paper that is painted, strong ones for lines. From the style.
const LIGHT: [(&str, &str); 5] = [("marker_yellow", mark!("Yellow")), ("marker_green", mark!("Green")), ("marker_blue", mark!("Blue")), ("marker_pink", mark!("Pink")), ("marker_orange", mark!("Orange"))];
const STRONG: [(&str, &str); 5] = [("ink_red", mark!("Red")), ("ink_blue", mark!("Blue")), ("ink_green", mark!("Green")), ("ink_purple", mark!("Purple")), ("ink_black", mark!("Black"))];
const WIDTHS: [(f32, f64, &str); 3] = [(1.2, 4.0, mark!("Thin")), (2.5, 8.0, mark!("Medium")), (5.0, 13.0, mark!("Thick"))];

/// A mark on the page at this place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Which {
    New(usize),
    /// Its place in the list of the file.
    Old(usize),
}

pub(super) type Pick = (usize, Which);

/// Changes what is on one page.
type Work = Box<dyn FnOnce(&mut Edit, &Paged)>;
type Known = HashMap<(usize, usize), Rc<Vec<Seen>>>;

/// The words of a note while they are read or written.
struct Talk {
    popover: gtk::Popover,
    text: gtk::TextBuffer,
    before: String,
}

pub struct Marks {
    /// In the header.
    pub button: gtk::ToggleButton,
    pub bar: adw::BreakpointBin,
    /// The pages, with what is typed on top.
    pub paper: gtk::Overlay,
    panel: gtk::Box,
    tools: Vec<gtk::ToggleButton>,
    colours: gtk::Box,
    light: Vec<(gtk::ToggleButton, [f32; 3])>,
    strong: Vec<(gtk::ToggleButton, [f32; 3])>,
    widths: Vec<gtk::ToggleButton>,
    hint: gtk::Label,
    delete: gtk::Button,
    tool: Cell<Option<Kind>>,
    colour: Cell<[usize; 2]>,
    width: Cell<usize>,
    picked: Cell<Option<Pick>>,
    /// What the files have, by file and page.
    seen: RefCell<Known>,
    /// Marks that are not drawn into their page yet, and the look the page has when they are.
    coming: RefCell<Vec<(usize, Note, u64)>>,
    talk: RefCell<Option<Talk>>,
    /// The field the keyboard is at.
    at: Cell<Option<usize>>,
    typing: Cell<Option<usize>>,
    words: gtk::TextView,
    words_look: gtk::CssProvider,
}

fn is_light(kind: Kind) -> bool {
    matches!(kind, Kind::Highlight | Kind::Note)
}

fn inside([x, y, w, h]: Rect, [px, py]: [f32; 2], more: f32) -> bool {
    px >= x - more && py >= y - more && px <= x + w + more && py <= y + h + more
}

/// How far a point is from a line that was drawn.
fn far(line: &[[f32; 2]], p: [f32; 2]) -> f32 {
    let to = |a: [f32; 2], b: [f32; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let long = dx * dx + dy * dy;
        let t = if long > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
        (a[0] + dx * t - p[0]).hypot(a[1] + dy * t - p[1])
    };
    match line {
        [one] => to(*one, *one),
        _ => line.windows(2).map(|two| to(two[0], two[1])).fold(f32::MAX, f32::min),
    }
}

/// Whether a click there means this mark.
fn hits(boxes: &[Rect], strokes: &[Vec<[f32; 2]>], width: f32, area: Option<Rect>, at: [f32; 2]) -> bool {
    match (boxes, strokes) {
        ([], []) => area.is_some_and(|a| inside(a, at, 1.0)),
        ([], _) => strokes.iter().any(|s| far(s, at) <= (width / 2.0 + 1.5).max(4.0)),
        _ => boxes.iter().any(|b| inside(*b, at, 1.0)),
    }
}

/// Around all of it.
fn around(boxes: &[Rect], strokes: &[Vec<[f32; 2]>], width: f32) -> Option<Rect> {
    let dots = strokes.iter().flatten().map(|p| [p[0] - width / 2.0, p[1] - width / 2.0, width, width]);
    boxes.iter().copied().chain(dots).reduce(|a, b| {
        let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
        [x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
    })
}

impl Marks {
    pub fn new(pages: &gtk::ScrolledWindow) -> Self {
        let bar = adw::BreakpointBin::builder().width_request(240).height_request(40).visible(false).css_classes(["marks-bar"]).build();
        // Named colours are known without a window.
        let colour = |name: &str| {
            #[allow(deprecated)] // They have no other reader before GTK 4.16's variables.
            let c = bar.style_context().lookup_color(name).unwrap_or(gdk::RGBA::RED);
            [c.red(), c.green(), c.blue()]
        };
        let round = |size: f64, colour: Option<[f32; 3]>, name: &str| {
            let button = gtk::ToggleButton::builder().child(&spot(size, colour.map(|c| c.map(f64::from)))).tooltip_text(name).css_classes(["flat", "spot"]).valign(gtk::Align::Center).focus_on_click(false).build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            button
        };
        let set = |of: [(&str, &str); 5]| of.iter().map(|(ink, name)| (round(16.0, Some(colour(ink)), tr(name)), colour(ink))).collect();
        let button = toggle("obsidra-marks-symbolic", t!("Mark and write on the pages (M)"));
        button.set_sensitive(false);
        Marks {
            button,
            paper: gtk::Overlay::builder().child(pages).vexpand(true).build(),
            panel: row(16),
            tools: TOOLS.iter().map(|(_, icon, name)| toggle(icon, tr(name))).collect(),
            colours: row(0),
            light: set(LIGHT),
            strong: set(STRONG),
            widths: WIDTHS.iter().map(|(_, size, name)| round(*size, None, tr(name))).collect(),
            hint: gtk::Label::builder().css_classes(["soft"]).wrap(true).natural_wrap_mode(gtk::NaturalWrapMode::None).xalign(0.0).build(),
            delete: ui::icon_button("edit-delete-symbolic", t!("Delete the mark (Delete)")),
            bar,
            tool: Cell::default(),
            colour: Cell::default(),
            width: Cell::new(1),
            picked: Cell::default(),
            seen: RefCell::default(),
            coming: RefCell::default(),
            talk: RefCell::default(),
            at: Cell::default(),
            typing: Cell::default(),
            words: gtk::TextView::builder().css_classes(["typing", "field"]).accepts_tab(false).visible(false).build(),
            words_look: gtk::CssProvider::new(),
        }
    }

    /// Another file is on the screen, or the same one was written.
    pub fn forget(&self) {
        self.picked.set(None);
        self.seen.borrow_mut().clear();
        self.coming.borrow_mut().clear();
        self.at.set(None);
        self.typing.set(None);
        self.words.set_visible(false);
    }

    pub fn picked_none(&self) {
        self.picked.set(None);
    }

    /// Something is written that no page has yet.
    pub fn unsaved(&self) -> bool {
        let text = |b: &gtk::TextBuffer| b.text(&b.start_iter(), &b.end_iter(), true);
        self.talk.borrow().as_ref().is_some_and(|t| text(&t.text) != t.before)
    }
}

impl Paged {
    pub(super) fn build_marks(self: &Rc<Self>) {
        let marks = &self.marks;
        let tools = row(0);
        for ((kind, ..), button) in TOOLS.iter().zip(&marks.tools) {
            button.connect_clicked(glib::clone!(#[weak(rename_to = me)] self, move |b| me.pick_tool(b.is_active().then_some(*kind))));
            tools.append(button);
        }
        for (i, (b, _)) in marks.light.iter().chain(&marks.strong).enumerate() {
            b.connect_clicked(glib::clone!(#[weak(rename_to = me)] self, move |_| me.pick_colour(i / LIGHT.len(), i % LIGHT.len())));
            marks.colours.append(b);
        }
        for (i, b) in marks.widths.iter().enumerate() {
            b.connect_clicked(glib::clone!(#[weak(rename_to = me)] self, move |_| { me.marks.width.set(i); me.show_tools(); }));
            marks.colours.append(b);
        }
        marks.widths[0].set_margin_start(14);
        marks.delete.connect_clicked(glib::clone!(#[weak(rename_to = me)] self, move |_| me.delete_mark()));
        // The tools stay where they are, whatever comes next to them.
        let more = gtk::Box::builder().spacing(6).width_request(330).build();
        more.append(&marks.colours);
        more.append(&marks.hint);
        more.append(&marks.delete);
        marks.panel.add_css_class("edit-panel");
        marks.panel.append(&tools);
        marks.panel.append(&more);
        marks.bar.set_child(Some(&marks.panel));
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 620px").expect("a valid condition"));
        narrow.add_setter(&marks.panel, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
        narrow.add_setter(&marks.panel, "spacing", Some(&4i32.to_value()));
        marks.bar.add_breakpoint(narrow);
        marks.button.connect_toggled(glib::clone!(#[weak(rename_to = me)] self, move |b| me.set_marking(b.is_active())));

        #[allow(deprecated)] // One look for each window, which changes with the zoom.
        for widget in [Some(marks.words.clone().upcast::<gtk::Widget>()), None].into_iter().flatten() {
            widget.style_context().add_provider(&marks.words_look, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        }
        marks.paper.add_overlay(&marks.words);
        marks.paper.set_clip_overlay(&marks.words, true);
        marks.paper.connect_get_child_position(glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] None, move |_, child| {
            let field = me.field(me.marks.typing.get()?)?;
            let area = me.field_on_screen(&field)?;
            let (_, w, ..) = child.measure(gtk::Orientation::Horizontal, -1);
            let wide = if field.lines { area.width() as i32 } else { w.max(area.width() as i32) };
            let (_, h, ..) = child.measure(gtk::Orientation::Vertical, wide);
            Some(gdk::Rectangle::new(area.x().round() as i32, area.y().round() as i32, wide.max(16), h.max(area.height() as i32)))
        }));
        let place = glib::clone!(#[weak(rename_to = me)] self, move || if me.marks.typing.get().is_some() { me.style_words(); me.marks.paper.queue_allocate() });
        for bar in [self.view.vadjustment(), self.view.hadjustment()].into_iter().flatten() {
            bar.connect_value_changed(glib::clone!(#[strong] place, move |_| place()));
            bar.connect_changed(glib::clone!(#[strong] place, move |_| place()));
        }
        let leave = gtk::EventControllerFocus::new();
        leave.connect_leave(glib::clone!(#[weak(rename_to = me)] self, move |_| me.stop_typing(true)));
        marks.words.add_controller(leave);
        marks.words.buffer().connect_changed(glib::clone!(#[weak(rename_to = me)] self, move |b| {
            let most = me.marks.typing.get().and_then(|at| me.field(at)).map_or(0, |f| f.most);
            if most > 0 && b.char_count() as usize > most {
                b.delete(&mut b.iter_at_offset(most as i32), &mut b.end_iter());
            }
            me.refresh();
        }));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            let lines = me.marks.typing.get().and_then(|at| me.field(at)).is_some_and(|f| f.lines);
            match key {
                gdk::Key::Escape => me.stop_typing(false),
                gdk::Key::Tab => me.next_field(1),
                gdk::Key::ISO_Left_Tab => me.next_field(-1),
                gdk::Key::Return | gdk::Key::KP_Enter if !lines || mods.contains(gdk::ModifierType::CONTROL_MASK) => me.stop_typing(true),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        marks.words.add_controller(keys);

        // What is typed elsewhere never gets here.
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| if me.mark_key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }));
        self.view.add_controller(keys);

        let me = Rc::downgrade(self);
        self.view.on_paint(move |snapshot, page, on| if let Some(me) = me.upgrade() { me.paint_marks(snapshot, page, on) });
        let me = Rc::downgrade(self);
        self.view.on_hint(move |page, at| me.upgrade()?.hint(page, at));
        self.show_tools();
    }

    fn mark_key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let field = self.marks.at.get();
        if mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
            return false;
        }
        match key {
            gdk::Key::m if self.marks.button.is_sensitive() => self.marks.button.set_active(!self.marks.button.is_active()),
            gdk::Key::Delete | gdk::Key::BackSpace if self.marks.picked.get().is_some() => self.delete_mark(),
            gdk::Key::Tab if self.has_fields() => self.next_field(1),
            gdk::Key::ISO_Left_Tab if field.is_some() => self.next_field(-1),
            gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter if field.is_some() => self.use_field(field.unwrap_or_default()),
            gdk::Key::Escape if field.is_some() => { self.marks.at.set(None); self.view.queue_draw(); }
            gdk::Key::Escape if self.marks.picked.get().is_some() => self.pick(None),
            gdk::Key::Escape if self.marks.tool.get().is_some() => self.pick_tool(None),
            gdk::Key::Escape if self.marks.button.is_active() => self.marks.button.set_active(false),
            _ => return false,
        }
        true
    }

    pub(super) fn may_mark(&self) -> bool {
        self.kind == pages::Kind::Pdf && self.book.borrow().is_some() && self.more.borrow().marks
    }

    // ---- the bar

    fn set_marking(&self, on: bool) {
        self.marks.bar.set_visible(on);
        self.pick(None);
        self.pick_tool(None);
        self.view.grab_focus();
    }

    fn pick_tool(&self, tool: Option<Kind>) {
        self.marks.tool.set(tool);
        self.marks.picked.set(None);
        self.view.set_tool(match tool {
            None => Tool::Read,
            Some(Kind::Pen) => Tool::Pen,
            Some(Kind::Note) => Tool::Point,
            Some(_) => Tool::Words,
        });
        self.show_tools();
        self.view.queue_draw();
        // Words that are picked already are what is meant.
        if self.view.has_picked() {
            self.mark_words();
        }
    }

    fn pick_colour(&self, set: usize, colour: usize) {
        let mut all = self.marks.colour.get();
        all[set] = colour;
        self.marks.colour.set(all);
        if let Some((page, Which::New(at))) = self.marks.picked.get() {
            self.change_marks(vec![(page, Box::new(move |e, me| if let Some(n) = e.new.get_mut(at) { n.colour = me.ink(n.kind) }))]);
            self.pick(Some((page, Which::New(at))));
        }
        self.show_tools();
    }

    fn ink(&self, kind: Kind) -> [f32; 3] {
        let [light, strong] = self.marks.colour.get();
        if is_light(kind) { self.marks.light[light].1 } else { self.marks.strong[strong].1 }
    }

    fn show_tools(&self) {
        let marks = &self.marks;
        let tool = marks.tool.get();
        let new = marks.picked.get().and_then(|(page, which)| match which {
            Which::New(at) => self.change.borrow().edit_of(page)?.new.get(at).map(|n| n.kind),
            Which::Old(_) => None,
        });
        let about = tool.or(new);
        TOOLS.iter().zip(&marks.tools).for_each(|((kind, ..), b)| b.set_active(tool == Some(*kind)));
        let [light, strong] = marks.colour.get();
        for (set, now, on) in [(&marks.light, light, about.is_some_and(is_light)), (&marks.strong, strong, about.is_some_and(|k| !is_light(k)))] {
            for (i, (b, _)) in set.iter().enumerate() {
                b.set_visible(on);
                b.set_active(i == now);
            }
        }
        for (i, b) in marks.widths.iter().enumerate() {
            b.set_visible(tool == Some(Kind::Pen));
            b.set_active(i == marks.width.get());
        }
        marks.colours.set_visible(about.is_some());
        marks.delete.set_visible(marks.picked.get().is_some());
        marks.hint.set_visible(about.is_none() && marks.picked.get().is_none());
        marks.hint.set_label(t!("Choose what to do, or click a mark to delete it"));
    }

    pub(super) fn pick(&self, what: Option<Pick>) {
        self.marks.picked.set(what);
        self.show_tools();
        self.view.queue_draw();
    }

    // ---- changing them

    /// Every page once.
    fn change_marks(&self, pages: Vec<(usize, Work)>) {
        let state = {
            let mut state: State = self.change.borrow().now.clone();
            for (page, how) in pages {
                let mut edit = self.change.borrow().edit_of(page).cloned().unwrap_or_default();
                how(&mut edit, self);
                let Some(leaf) = state.leaves.get_mut(page) else { continue };
                let edits = &mut self.change.borrow_mut().edits;
                leaf.edit = (edit != Edit::default()).then_some(edits.len());
                edits.push(edit);
            }
            state
        };
        self.put_state(state);
    }

    fn add_marks(&self, new: Vec<(usize, Note)>) {
        let coming = new.clone();
        self.change_marks(new.into_iter().map(|(page, note)| (page, Box::new(move |e: &mut Edit, _: &Self| e.new.push(note)) as Work)).collect());
        let change = self.change.borrow();
        self.marks.coming.borrow_mut().extend(coming.into_iter().filter_map(|(page, note)| Some((page, note, change.look(page)?))));
        self.view.queue_draw();
    }

    fn new_note(&self, kind: Kind) -> Note {
        let made = glib::DateTime::now_local().and_then(|d| d.format("D:%Y%m%d%H%M%S")).map(Into::into).unwrap_or_default();
        Note { kind, colour: self.ink(kind), width: WIDTHS[self.marks.width.get()].0, boxes: vec![], strokes: vec![], text: String::new(), made }
    }

    pub(super) fn mark_words(&self) {
        let (Some(kind), Some(me)) = (self.marks.tool.get().filter(|k| !matches!(k, Kind::Pen | Kind::Note)), self.me.get().and_then(std::rc::Weak::upgrade)) else { return };
        glib::spawn_future_local(async move {
            let picked = me.view.picked_boxes().await;
            let new: Vec<_> = picked.into_iter().map(|(page, boxes)| {
                let boxes = boxes.into_iter().map(|b| me.view.box_to_file(page, b)).collect();
                (page, Note { boxes, ..me.new_note(kind) })
            }).collect();
            if !new.is_empty() {
                me.view.pick_none();
                me.add_marks(new);
            }
        });
    }

    pub(super) fn mark_line(&self, page: usize, line: Vec<[f32; 2]>) {
        let mut line: Vec<_> = line.into_iter().map(|p| self.view.to_file(page, p)).collect();
        if let [dot] = line[..] {
            line.push([dot[0] + 0.1, dot[1]]);
        }
        self.add_marks(vec![(page, Note { strokes: vec![line], ..self.new_note(Kind::Pen) })]);
    }

    fn delete_mark(&self) {
        let Some((page, which)) = self.marks.picked.take() else { return };
        self.change_marks(vec![(page, Box::new(move |e, _| match which {
            Which::New(at) => if at < e.new.len() { e.new.remove(at); },
            Which::Old(at) => e.gone.push(at),
        }))]);
        self.pick(None);
        self.view.grab_focus();
    }

    // ---- finding them

    /// The marks that a page has in its file.
    async fn seen(&self, page: usize) -> Rc<Vec<Seen>> {
        let Some(leaf) = self.change.borrow().now.leaves.get(page).copied() else { return Rc::default() };
        let key = (leaf.file, leaf.page);
        let known = self.marks.seen.borrow().get(&key).cloned();
        if let Some(known) = known {
            return known;
        }
        let Some((book, at, _)) = self.view.leaf(page) else { return Rc::default() };
        let Answer::Notes(notes) = book.ask(2, Ask::Notes { page: at }).answer().await.0 else { return Rc::default() };
        let notes = Rc::new(notes);
        // Meanwhile it can be another file.
        if self.view.leaf(page).is_some_and(|l| Rc::ptr_eq(&l.0, &book)) {
            self.marks.seen.borrow_mut().insert(key, notes.clone());
        }
        notes
    }

    /// The topmost at a point of the file's page.
    fn mark_at(&self, page: usize, at: [f32; 2], seen: &[Seen]) -> Option<Which> {
        let change = self.change.borrow();
        let edit = change.edit_of(page);
        let new = edit.and_then(|e| e.new.iter().rposition(|n| hits(&n.boxes, &n.strokes, n.width, None, at)));
        let there = |s: &&Seen| edit.is_none_or(|e| !e.gone.contains(&s.at));
        new.map(Which::New).or_else(|| seen.iter().rev().filter(there).find(|s| hits(&s.boxes, &s.strokes, s.width, Some(s.area), at)).map(|s| Which::Old(s.at)))
    }

    pub(super) fn clicked(self: &Rc<Self>, page: usize, at: [f32; 2]) {
        let at = self.view.to_file(page, at);
        self.marks.at.set(None);
        if self.marks.tool.get().is_none() && let Some(field) = self.field_at(page, at) {
            return self.use_field(field);
        }
        self.view.queue_draw();
        if self.kind != pages::Kind::Pdf {
            return;
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            let seen = me.seen(page).await;
            let found = me.mark_at(page, at, &seen);
            let marking = me.marks.button.is_active();
            if marking {
                me.pick(found.map(|f| (page, f)));
            }
            match found {
                Some(which) => me.read_note(page, which, &seen, marking),
                None if me.marks.tool.get() == Some(Kind::Note) => {
                    // Inside the page, with its corner where the click was.
                    let [w, h] = me.view.paper(page).unwrap_or([600.0; 2]);
                    let [w, h] = if me.view.leaf(page).is_some_and(|l| l.2 % 2 == 1) { [h, w] } else { [w, h] };
                    let area = [at[0].min(w - NOTE).max(0.0), (at[1] - NOTE).clamp(0.0, (h - NOTE).max(0.0)), NOTE, NOTE];
                    me.talk(page, area, "", "", true, move |me, text| if !text.trim().is_empty() {
                        me.add_marks(vec![(page, Note { boxes: vec![area], text, ..me.new_note(Kind::Note) })]);
                    });
                }
                None => {}
            }
        });
    }

    /// Shows what is written about a mark. Notes can be written anew, unless they are from somebody else.
    fn read_note(self: &Rc<Self>, page: usize, which: Which, seen: &[Seen], marking: bool) {
        match which {
            Which::New(at) => {
                let Some(note) = self.change.borrow().edit_of(page).and_then(|e| e.new.get(at).cloned()) else { return };
                if let (Kind::Note, Some(&area)) = (note.kind, note.boxes.first()) {
                    self.talk(page, area, &note.text, "", true, move |me, text| me.change_marks(vec![(page, Box::new(move |e, _| if let Some(n) = e.new.get_mut(at) { n.text = text }))]));
                }
            }
            Which::Old(at) => {
                let Some(old) = seen.iter().find(|s| s.at == at) else { return };
                let mine = old.kind == "Text" && old.by.is_empty() && marking;
                if old.text.trim().is_empty() && !mine {
                    return;
                }
                let area = old.area;
                let (colour, made) = (old.colour, self.new_note(Kind::Note));
                self.talk(page, area, &old.text, &old.by, mine, move |me, text| me.change_marks(vec![(page, Box::new(move |e, _| {
                    e.gone.push(at);
                    e.new.push(Note { boxes: vec![[area[0], area[1], NOTE, NOTE]], text, colour, ..made });
                }))]));
            }
        }
    }

    /// `done` gets the words when they were changed.
    fn talk(self: &Rc<Self>, page: usize, area: Rect, text: &str, by: &str, open: bool, done: impl FnOnce(&Rc<Self>, String) + 'static) {
        let Some(on) = self.view.over(page, self.view.box_on_screen(page, area)) else { return };
        let words = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).editable(open).cursor_visible(open).accepts_tab(false).top_margin(8).bottom_margin(8).left_margin(10).right_margin(10).css_classes(["note-words"]).build();
        words.update_property(&[gtk::accessible::Property::Label(t!("Note"))]);
        words.buffer().set_text(text);
        let hold = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        if !by.is_empty() {
            hold.append(&gtk::Label::builder().label(by).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(30).css_classes(["heading"]).build());
        }
        hold.append(&gtk::ScrolledWindow::builder().child(&words).hscrollbar_policy(gtk::PolicyType::Never).width_request(260).min_content_height(96).max_content_height(260).propagate_natural_height(true).build());
        if open {
            hold.append(&gtk::Label::builder().label(t!("Click outside when you are done")).xalign(0.0).css_classes(["soft", "caption"]).build());
        }
        let popover = gtk::Popover::builder().child(&hold).pointing_to(&gdk::Rectangle::new(on.x() as i32, on.y() as i32, on.width().max(1.0) as i32, on.height().max(1.0) as i32)).css_classes(["note-popover"]).build();
        popover.set_parent(&self.marks.paper);
        let done = Cell::new(Some(done));
        popover.connect_closed(glib::clone!(#[weak(rename_to = me)] self, move |p| {
            let talk = me.marks.talk.take();
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
            if let (Some(talk), Some(done)) = (talk, done.take()) {
                let text = talk.text.text(&talk.text.start_iter(), &talk.text.end_iter(), true).to_string();
                if open && text != talk.before {
                    done(&me, text);
                }
            }
            me.view.grab_focus();
        }));
        self.marks.talk.replace(Some(Talk { popover: popover.clone(), text: words.buffer(), before: words.buffer().text(&words.buffer().start_iter(), &words.buffer().end_iter(), true).into() }));
        popover.popup();
        words.grab_focus();
    }

    /// Puts what is being written where it belongs.
    pub(super) fn finish_writing(&self) {
        let open = self.marks.talk.borrow().as_ref().map(|t| t.popover.clone());
        if let Some(popover) = open {
            popover.popdown();
        }
        self.stop_typing(true);
    }

    // ---- the form

    pub(super) fn has_fields(&self) -> bool {
        !self.change.borrow().fields.is_empty()
    }

    fn field(&self, at: usize) -> Option<Field> {
        self.change.borrow().fields.get(at).cloned()
    }

    /// Where a page of the open file is now.
    fn page_of(&self, field: &Field) -> Option<usize> {
        self.change.borrow().now.leaves.iter().position(|l| (l.file, l.page) == (0, field.page))
    }

    fn field_on_screen(&self, field: &Field) -> Option<graphene::Rect> {
        let page = self.page_of(field)?;
        self.view.over(page, self.view.box_on_screen(page, field.area))
    }

    fn field_at(&self, page: usize, at: [f32; 2]) -> Option<usize> {
        let change = self.change.borrow();
        let leaf = change.now.leaves.get(page).filter(|l| l.file == 0)?;
        change.fields.iter().rposition(|f| f.page == leaf.page && inside(f.area, at, 0.5))
    }

    fn set_field(&self, field: &Field, value: String) {
        let mut state = self.change.borrow().now.clone();
        if value == field.value { state.fills.remove(&field.id) } else { state.fills.insert(field.id, value) };
        self.put_state(state);
    }

    fn use_field(self: &Rc<Self>, at: usize) {
        let Some(field) = self.field(at) else { return };
        self.marks.at.set(Some(at));
        let value = self.change.borrow().value(&field);
        match field.kind {
            FieldKind::Text => self.type_in(at),
            FieldKind::Check if value != field.on => self.set_field(&field, field.on.clone()),
            FieldKind::Check if field.radio => {}
            FieldKind::Check => self.set_field(&field, String::new()),
            FieldKind::Choice => self.choose_in(&field, &value),
        }
        self.view.queue_draw();
    }

    /// On to the next field, whatever page it is on. After the last one the keyboard goes on as everywhere.
    fn next_field(self: &Rc<Self>, by: isize) {
        self.stop_typing(true);
        let next = {
            let change = self.change.borrow();
            let page = |f: &Field| change.now.leaves.iter().position(|l| (l.file, l.page) == (0, f.page));
            let mut order: Vec<_> = change.fields.iter().enumerate().filter_map(|(i, f)| Some((page(f)?, i))).collect();
            order.sort();
            let now = self.marks.at.get().and_then(|at| order.iter().position(|o| o.1 == at));
            let next = match now {
                Some(now) => now.checked_add_signed(by),
                None => order.iter().position(|o| o.0 >= self.view.now()),
            };
            next.and_then(|n| order.get(n).copied())
        };
        self.marks.at.set(next.map(|n| n.1));
        self.view.queue_draw();
        let Some((page, at)) = next else {
            self.view.grab_focus();
            self.all.child_focus(if by > 0 { gtk::DirectionType::TabForward } else { gtk::DirectionType::TabBackward });
            return;
        };
        self.view.grab_focus();
        let Some(field) = self.field(at) else { return };
        let area = self.view.box_on_screen(page, field.area);
        let seen = self.view.over(page, area).is_some_and(|a| a.y() > 0.0 && a.y() + a.height() < self.view.height() as f32);
        if !seen {
            self.view.go(page, f64::from((area[1] - 60.0).max(0.0)), false);
        }
        if field.kind == FieldKind::Text {
            self.type_in(at);
        }
        self.marks.words.announce(&field.name, gtk::AccessibleAnnouncementPriority::Medium);
    }

    fn type_in(&self, at: usize) {
        let Some(field) = self.field(at) else { return };
        let words = &self.marks.words;
        words.buffer().set_text(&self.change.borrow().value(&field));
        self.marks.typing.set(Some(at));
        words.set_wrap_mode(if field.lines { gtk::WrapMode::WordChar } else { gtk::WrapMode::None });
        words.set_justification([gtk::Justification::Left, gtk::Justification::Center, gtk::Justification::Right][usize::from(field.align.min(2))]);
        words.update_property(&[gtk::accessible::Property::Label(if field.name.is_empty() { t!("Field") } else { &field.name })]);
        self.style_words();
        words.set_visible(true);
        words.grab_focus();
        words.buffer().select_range(&words.buffer().start_iter(), &words.buffer().end_iter());
    }

    /// The words that are typed look like the ones that will be there.
    fn style_words(&self) {
        let Some(field) = self.marks.typing.get().and_then(|at| self.field(at)) else { return };
        let (scale, words) = (self.view.scale(), &self.marks.words);
        let points = faces::points(&field);
        let font = faces::font(&field, points);
        let css = |c: [f32; 3]| { let [r, g, b] = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round()); format!("rgb({r}, {g}, {b})") };
        let families: Vec<String> = font.family().unwrap_or_default().split(',').map(|f| format!("\"{f}\"")).collect();
        let (ink, paper) = (css(field.ink), css(field.back.unwrap_or([1.0; 3])));
        self.marks.words_look.load_from_string(&format!(".typing.field, .typing.field > text {{ font-family: {}; font-size: {:.2}px; font-weight: {}; color: {ink}; caret-color: {ink}; background-color: {paper}; }}", families.join(", "), points * scale, if font.weight() == gtk::pango::Weight::Bold { 700 } else { 400 }));
        let inset = ((faces::inset(&field) * scale) as i32 - 3).max(0);
        words.set_left_margin(inset);
        words.set_right_margin(inset);
        words.set_top_margin(if field.lines { inset } else { (((f64::from(field.size[1]) - points * 1.17) * scale / 2.0) as i32 - 3).max(0) });
    }

    pub(super) fn is_typing(&self) -> bool {
        let Some(field) = self.marks.typing.get().and_then(|at| self.field(at)) else { return false };
        self.typed() != self.change.borrow().value(&field)
    }

    fn typed(&self) -> String {
        let buffer = self.marks.words.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).into()
    }

    fn stop_typing(&self, keep: bool) {
        // Hiding it takes the keyboard from it, which leads here again.
        let Some(field) = self.marks.typing.take().and_then(|at| self.field(at)) else { return };
        let typed = self.typed();
        let had = self.marks.words.has_focus();
        self.marks.words.set_visible(false);
        if had {
            self.view.grab_focus();
        }
        if keep && typed != self.change.borrow().value(&field) {
            self.set_field(&field, typed);
        }
    }

    fn choose_in(self: &Rc<Self>, field: &Field, value: &str) {
        let Some(on) = self.field_on_screen(field) else { return };
        let popover = gtk::Popover::builder().has_arrow(false).position(gtk::PositionType::Bottom).pointing_to(&gdk::Rectangle::new(on.x() as i32, on.y() as i32, on.width() as i32, on.height() as i32)).css_classes(["menu"]).build();
        let list = gtk::ListBox::builder().css_classes(["choices"]).width_request(on.width().clamp(120.0, 420.0) as i32).build();
        for (key, name) in &field.choices {
            let row = gtk::ListBoxRow::builder().child(&gtk::Label::builder().label(name).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(60).build()).build();
            list.append(&row);
            if key == value {
                list.select_row(Some(&row));
            }
        }
        let set = glib::clone!(#[weak(rename_to = me)] self, #[strong] field, #[weak] popover, move |value: String| {
            popover.popdown();
            me.set_field(&field, value);
        });
        list.connect_row_activated(glib::clone!(#[strong] set, #[strong] field, move |_, row| if let Some((key, _)) = field.choices.get(row.index() as usize) { set(key.clone()) }));
        let hold = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        if field.own_words {
            let entry = gtk::Entry::builder().text(faces::shown(field, value)).placeholder_text(t!("Something else")).build();
            entry.connect_activate(move |e| set(e.text().into()));
            hold.append(&entry);
        }
        hold.append(&gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).max_content_height(320).propagate_natural_height(true).propagate_natural_width(true).build());
        popover.set_child(Some(&hold));
        popover.set_parent(&self.marks.paper);
        popover.connect_closed(glib::clone!(#[weak(rename_to = me)] self, move |p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
            me.view.grab_focus();
        }));
        popover.popup();
        if let Some(row) = list.selected_row().or_else(|| list.row_at_index(0)) {
            row.grab_focus();
        }
    }

    // ---- on the pages

    fn hint(&self, page: usize, at: [f32; 2]) -> Option<&'static str> {
        let at = self.view.to_file(page, at);
        let tool = self.marks.tool.get();
        if tool.is_none() && let Some(field) = self.field_at(page, at) {
            return Some(if self.change.borrow().fields[field].kind == FieldKind::Text { "text" } else { "pointer" });
        }
        let seen = { let change = self.change.borrow(); let leaf = change.now.leaves.get(page)?; self.marks.seen.borrow().get(&(leaf.file, leaf.page)).cloned() };
        if self.marks.button.is_active() && self.mark_at(page, at, seen.as_deref().map_or(&[], |s| s)).is_some() {
            return Some("pointer");
        }
        (tool == Some(Kind::Note)).then_some("crosshair")
    }

    fn paint_marks(&self, snapshot: &gtk::Snapshot, page: usize, on: &dyn Fn(&Rect) -> graphene::Rect) {
        let place = |area: Rect| on(&self.view.box_on_screen(page, area));
        #[allow(deprecated)]
        let accent = self.view.style_context().lookup_color("accent_bg_color").unwrap_or(gdk::RGBA::BLUE);
        let Ok(change) = self.change.try_borrow() else { return };
        let Some(leaf) = change.now.leaves.get(page) else { return };
        let frame = |area: &graphene::Rect| {
            let round = gsk::RoundedRect::from_rect(area.inset_r(-3.0, -3.0), 4.0);
            snapshot.append_border(&round, &[2.0; 4], &[accent; 4]);
        };
        if leaf.file == 0 {
            for (i, field) in change.fields.iter().enumerate().filter(|(_, f)| f.page == leaf.page) {
                let area = place(field.area);
                snapshot.append_color(&accent.with_alpha(0.09), &area);
                if self.marks.at.get() == Some(i) && self.marks.typing.get().is_none() {
                    frame(&area);
                }
            }
        }
        let colour = |[r, g, b]: [f32; 3], a: f32| gdk::RGBA::new(r, g, b, a);
        let line = |stroke: &[[f32; 2]], width: f32, ink: [f32; 3], turned: bool| {
            let path = gsk::PathBuilder::new();
            for (i, p) in stroke.iter().enumerate() {
                let dot = [p[0], p[1], 0.0, 0.0];
                let at = if turned { place(dot) } else { on(&dot) };
                if i == 0 { path.move_to(at.x(), at.y()) } else { path.line_to(at.x(), at.y()) }
            }
            let stroke = gsk::Stroke::builder(width * self.view.scale() as f32).line_cap(gsk::LineCap::Round).line_join(gsk::LineJoin::Round).build();
            snapshot.append_stroke(&path.to_path(), &stroke, &colour(ink, 1.0));
        };
        for (_, note, look) in self.marks.coming.borrow().iter().filter(|c| c.0 == page) {
            if self.view.has_look(page, *look) {
                continue;
            }
            note.strokes.iter().for_each(|s| line(s, note.width, note.colour, true));
            for &[x, y, w, h] in &note.boxes {
                let thick = thick(h);
                let (area, a) = match note.kind {
                    Kind::Highlight => ([x, y, w, h], 0.5),
                    Kind::Underline => ([x, y + h * 0.93, w, thick], 1.0),
                    Kind::StrikeOut => ([x, y + h * 0.56, w, thick], 1.0),
                    _ => ([x, y, w, h], 1.0),
                };
                snapshot.append_color(&colour(note.colour, a), &place(area));
            }
        }
        if let Some((_, stroke)) = self.view.line().filter(|l| l.0 == page) {
            line(&stroke, WIDTHS[self.marks.width.get()].0, self.ink(Kind::Pen), false);
        }
        if let Some((_, which)) = self.marks.picked.get().filter(|p| p.0 == page) {
            let area = match which {
                Which::New(at) => change.edit_of(page).and_then(|e| e.new.get(at)).and_then(|n| around(&n.boxes, &n.strokes, n.width)),
                Which::Old(at) => self.marks.seen.borrow().get(&(leaf.file, leaf.page)).and_then(|s| s.iter().find(|s| s.at == at)).map(|s| s.area),
            };
            if let Some(area) = area {
                frame(&place(area));
            }
        }
    }

    /// The pages look as they should, so nothing has to be drawn on top any more.
    pub(super) fn marks_shown(&self) {
        self.marks.coming.borrow_mut().retain(|(page, _, look)| self.change.borrow().look(*page) == Some(*look));
    }

    pub(super) async fn read_form(&self) {
        let Some(book) = self.book.borrow().clone().filter(|_| self.more.borrow().form) else { return };
        let Answer::Fields(fields) = book.ask(9, Ask::Fields).answer().await.0 else { return };
        if self.book.borrow().as_ref().is_some_and(|b| Rc::ptr_eq(b, &book)) {
            self.change.borrow_mut().fields = Rc::new(fields);
            self.view.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_click_means() {
        let line = vec![vec![[0.0, 0.0], [100.0, 0.0]]];
        assert!(hits(&[], &line, 2.0, None, [50.0, 3.0]) && !hits(&[], &line, 2.0, None, [50.0, 9.0]));
        assert!(!hits(&[[10.0, 10.0, 5.0, 5.0]], &[], 1.0, Some([0.0, 0.0, 100.0, 100.0]), [50.0, 50.0]), "the words, not all of the room around them");
        assert!(hits(&[], &[], 1.0, Some([0.0, 0.0, 20.0, 20.0]), [5.0, 5.0]));
        assert_eq!(around(&[[0.0, 0.0, 10.0, 10.0], [5.0, 20.0, 10.0, 10.0]], &[], 0.0), Some([0.0, 0.0, 15.0, 30.0]));
        assert_eq!(around(&[], &line, 2.0), Some([-1.0, -1.0, 102.0, 2.0]));
    }
}
