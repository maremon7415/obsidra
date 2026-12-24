//! The editor: the page, its colours, what the keys do, finding, and above all saving.

use obsidra_core::{t, tn};
use super::paint::{self, Job, Painted, Said};
use super::outline::{Outline, Source};
use super::repo;
use super::sheet::{Numbers, Sheet};
use super::{said, Doc, LONG, Look, Text, Wish, coding_at, coding_menu, find, foot_button, is_json, line_asker, lines, number_action, number_item, unsaved_dir};
use crate::settings;
use crate::ui;
use crate::viewer::{Can, Done, Frame, Group, How, Reader, Way, Zoom, kinds, syntax};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::text::secret::{Hide, hides};
use obsidra_core::text::tree::Form;
use obsidra_core::text::{self, Coding, Ends, Indent, Refused, Stamp, json, keep};
use obsidra_core::ops;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// The first part is on the screen at once, the others follow while nothing else is to do.
const FIRST: usize = 256 << 10;
const NEXT: usize = 128 << 10;
/// How long the typing rests before a copy of it is kept.
const KEEP: Duration = Duration::from_secs(2);
/// How far to look for the other bracket.
const FAR: i32 = 50_000;

pub struct Editor {
    me: Weak<Editor>,
    text: Weak<Text>,
    frame: Weak<Frame>,
    page: gtk::ScrolledWindow,
    sheet: Sheet,
    numbers: Numbers,
    buffer: gtk::TextBuffer,
    name: String,
    coding: Cell<Coding>,
    ends: Cell<Ends>,
    indent: Cell<Indent>,
    seen: Cell<Option<Stamp>>,
    whole: bool,
    /// It was put on several lines before it came here, and is not saved that way yet.
    formatted: bool,
    /// The text is exchanged as a whole.
    whole_text: Cell<bool>,
    /// All of the text is in the page.
    ready: Cell<bool>,
    /// Something else than the text is to be written: another encoding, or the file itself, which is gone.
    other: Cell<bool>,
    saving: Cell<bool>,
    /// The user threw the changes away.
    forgotten: Cell<bool>,
    /// Counts the changes, for work that comes back late.
    edits: Cell<u64>,
    /// The edits that the tree beside the text knows of.
    structured: Cell<u64>,
    total: Cell<i32>,
    /// A copy is being written, or is about to be.
    keeping: Cell<bool>,
    /// The last copy could not be written, and the user knows.
    told: Cell<bool>,
    kept: RefCell<Option<(keep::Note, String)>>,
    jobs: Sender<Job>,
    language: Cell<Option<&'static str>>,
    tags: Vec<gtk::TextTag>,
    asked: Cell<bool>,
    painted: RefCell<(u64, Range<usize>)>,
    how: RefCell<How>,
    /// The step that the search on its way is for.
    finding: Cell<u64>,
    place: gtk::MenuButton,
    margin: gtk::MenuButton,
    letters: gtk::MenuButton,
    lines: gtk::MenuButton,
    kind: gtk::Label,
    values: gtk::ToggleButton,
    actions: gio::SimpleActionGroup,
    outline: Option<Rc<Outline>>,
    dark: RefCell<Option<glib::SignalHandlerId>>,
}

impl Editor {
    pub(super) fn new(text: &Rc<Text>, frame: &Rc<Frame>, name: &str, doc: Doc) -> Rc<Self> {
        let sheet = Sheet::new();
        let buffer = sheet.buffer();
        buffer.set_max_undo_levels(0);
        let numbers = Numbers::new(&sheet);
        let tags = (1..=syntax::KINDS).map(|_| gtk::TextTag::new(None)).collect::<Vec<_>>();
        tags.iter().for_each(|t| _ = buffer.tag_table().add(t));
        let (jobs, said) = paint::start(name.to_owned());
        let values = gtk::ToggleButton::builder().icon_name("view-reveal-symbolic").tooltip_text(t!("Show the hidden values")).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).visible(doc.secrets || hides(name) == Hide::Every).build();
        values.update_property(&[gtk::accessible::Property::Label(t!("Show the hidden values"))]);
        let page = gtk::ScrolledWindow::builder().child(&sheet).hexpand(true).vexpand(true).build();
        let editor = Rc::new_cyclic(|me: &Weak<Editor>| Editor {
            me: me.clone(),
            text: Rc::downgrade(text),
            frame: Rc::downgrade(frame),
            outline: Form::of(name).map(|form| {
                let (me, toast) = (me.clone(), Rc::downgrade(frame));
                Outline::new(form, hides(name), &page, move |at| if let Some(editor) = me.upgrade() { editor.go_to_bytes(at) }, move |said| if let Some(frame) = toast.upgrade() { frame.toast(said) })
            }),
            page,
            numbers,
            buffer,
            name: name.to_owned(),
            coding: Cell::new(doc.coding),
            ends: Cell::new(doc.ends),
            indent: Cell::new(doc.indent),
            seen: Cell::new(Some(doc.seen)),
            whole: doc.whole,
            formatted: doc.formatted,
            whole_text: Cell::default(),
            ready: Cell::default(),
            other: Cell::default(),
            saving: Cell::default(),
            forgotten: Cell::default(),
            edits: Cell::default(),
            structured: Cell::default(),
            total: Cell::new(1),
            keeping: Cell::default(),
            told: Cell::default(),
            kept: RefCell::new(doc.kept),
            jobs,
            language: Cell::default(),
            tags,
            asked: Cell::default(),
            painted: RefCell::default(),
            how: RefCell::default(),
            finding: Cell::default(),
            place: foot_button(t!("Go to line (Ctrl+G)")),
            margin: foot_button(t!("What the Tab key writes")),
            letters: foot_button(t!("Encoding")),
            lines: foot_button(t!("Line endings")),
            kind: gtk::Label::builder().css_classes(["soft", "caption"]).margin_start(6).margin_end(6).build(),
            values,
            actions: gio::SimpleActionGroup::new(),
            dark: RefCell::default(),
            sheet,
        });
        editor.sheet.set_editable(false);
        editor.sheet.set_hide(hides(name));
        editor.connect();
        editor.connect_keys();
        editor.connect_actions();
        editor.look(&settings::get().editor);
        editor.colour_tags();
        editor.listen(said);
        editor.fill(doc.text);
        if !doc.whole {
            frame.notice("bytes", &t!("Some of this file does not fit the encoding {name}, so it can only be read. Another encoding may fit.", name = doc.coding.name()), vec![]);
        } else if !doc.writable {
            frame.notice("read-only", t!("You may read this file, but not change it. You can save your changes under another name."), vec![(t!("Save as…"), Box::new(|f: &Rc<Frame>| f.save_as()))]);
        }
        editor
    }

    // ---- filling the page

    fn fill(self: &Rc<Self>, text: String) {
        let first = cut(&text, FIRST);
        self.buffer.begin_irreversible_action();
        self.buffer.insert(&mut self.buffer.end_iter(), &text[..first]);
        self.buffer.place_cursor(&self.buffer.start_iter());
        if first == text.len() {
            return self.filled();
        }
        let at = Cell::new(first);
        glib::idle_add_local(glib::clone!(#[weak(rename_to = editor)] self, #[upgrade_or] glib::ControlFlow::Break, move || {
            let end = at.get() + cut(&text[at.get()..], NEXT);
            editor.buffer.insert(&mut editor.buffer.end_iter(), &text[at.get()..end]);
            at.set(end);
            if end < text.len() {
                return glib::ControlFlow::Continue;
            }
            editor.filled();
            glib::ControlFlow::Break
        }));
    }

    fn filled(self: &Rc<Self>) {
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(false);
        self.ready.set(true);
        self.structure();
        self.other.set(self.formatted);
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
        // Until the user has decided about the copy, nothing may be typed that would take its place.
        let Some(when) = self.kept.borrow().as_ref().map(|k| k.0.when) else {
            self.sheet.set_editable(self.whole);
            return;
        };
        let changed = self.kept.borrow().as_ref().is_some_and(|k| k.0.seen != self.seen.get());
        let date = crate::lang::moment(when, t!("%-d %b, %H:%M"));
        let text = if changed {
            t!("There are changes from {date} that were not saved. The file itself has changed since then.", date)
        } else {
            t!("There are changes from {date} that were not saved.", date)
        };
        let weak = Rc::downgrade(self);
        let again = weak.clone();
        // The window is still putting this reader into its place.
        glib::idle_add_local_once(glib::clone!(#[weak(rename_to = editor)] self, move || if let Some(frame) = editor.frame.upgrade() {
            frame.notice("kept", &text, vec![
                (t!("Discard"), Box::new(move |f: &Rc<Frame>| {
                    f.unnotice("kept");
                    if let Some(editor) = weak.upgrade() {
                        editor.kept.take();
                        editor.drop_copy(f.path());
                        editor.sheet.set_editable(editor.whole);
                    }
                })),
                (t!("Restore"), Box::new(move |f: &Rc<Frame>| {
                    f.unnotice("kept");
                    if let Some(editor) = again.upgrade()
                        && let Some((_, text)) = editor.kept.take()
                    {
                        editor.sheet.set_editable(editor.whole);
                        editor.put_all(&text);
                        // Kept anew at once, with the file as it is now.
                        editor.keep();
                    }
                })),
            ]);
        }));
    }

    /// Exchanges the text and leaves alone what is the same at both ends, so the page does not jump.
    fn put_all(&self, new: &str) {
        let old = self.all();
        if old == new {
            return;
        }
        let same = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| a.zip(b).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).fold((0, 0), |(n, bytes), len| (n + 1, bytes + len));
        let (head, head_bytes) = same(&mut old.chars(), &mut new.chars());
        let (tail, tail_bytes) = same(&mut old[head_bytes..].chars().rev(), &mut new[head_bytes..].chars().rev());
        // The user did not type this, so nothing hidden is shown for it.
        self.whole_text.set(true);
        self.swap(head, self.buffer.char_count() - tail, &new[head_bytes..new.len() - tail_bytes]);
        self.whole_text.set(false);
    }

    /// Puts text in place of the characters from and to, as one step to undo.
    fn swap(&self, from: i32, to: i32, new: &str) {
        let (mut a, mut b) = (self.buffer.iter_at_offset(from), self.buffer.iter_at_offset(to));
        self.buffer.begin_user_action();
        self.buffer.delete(&mut a, &mut b);
        self.buffer.insert(&mut a, new);
        self.buffer.end_user_action();
    }

    fn all(&self) -> String {
        self.buffer.text(&self.buffer.start_iter(), &self.buffer.end_iter(), true).into()
    }

    // ---- what follows from a change

    fn connect(self: &Rc<Self>) {
        self.sheet.set_gutter(gtk::TextWindowType::Left, Some(&self.numbers));
        self.buffer.connect_local("insert-text", true, glib::clone!(#[weak(rename_to = editor)] self, #[upgrade_or_default] move |v| {
            let (Ok(end), Ok(text)) = (v[1].get::<gtk::TextIter>(), v[2].get::<&str>()) else { return None };
            let count = text.chars().count() as i32;
            editor.edited(end.offset() - count, 0, count);
            None
        }));
        let gone = Rc::new(Cell::new(0));
        self.buffer.connect_delete_range(glib::clone!(#[strong] gone, move |_, a, b| gone.set((b.offset() - a.offset()).abs())));
        self.buffer.connect_local("delete-range", true, glib::clone!(#[weak(rename_to = editor)] self, #[upgrade_or_default] move |v| {
            if let Ok(at) = v[1].get::<gtk::TextIter>() {
                editor.edited(at.offset(), gone.get(), 0);
            }
            None
        }));
        self.buffer.connect_modified_changed(glib::clone!(#[weak(rename_to = editor)] self, move |_| if let Some(frame) = editor.frame.upgrade().filter(|_| editor.ready.get()) {
            frame.refresh();
        }));
        self.buffer.connect_cursor_position_notify(glib::clone!(#[weak(rename_to = editor)] self, move |_| editor.moved()));
        self.buffer.connect_has_selection_notify(glib::clone!(#[weak(rename_to = editor)] self, move |_| editor.sheet.queue_draw()));
        let scroll = self.page.vadjustment();
        scroll.connect_value_changed(glib::clone!(#[weak(rename_to = editor)] self, move |_| editor.want()));
        scroll.connect_changed(glib::clone!(#[weak(rename_to = editor)] self, move |_| editor.want()));
        let dark = adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak(rename_to = editor)] self, move |_| editor.colour_tags()));
        self.dark.replace(Some(dark));
        self.values.connect_toggled(glib::clone!(#[weak(rename_to = editor)] self, move |b| {
            editor.sheet.show_all(b.is_active());
            if let Some(outline) = &editor.outline {
                outline.show_all(b.is_active());
            }
        }));

        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(glib::clone!(#[weak(rename_to = editor)] self, move |click, _, x, y| if let Some(cover) = editor.sheet.cover_at(x, y) {
            click.set_state(gtk::EventSequenceState::Claimed);
            editor.sheet.toggle_value(cover.line);
        }));
        self.sheet.add_controller(click);
        let hand = gtk::EventControllerMotion::new();
        hand.connect_motion(glib::clone!(#[weak(rename_to = editor)] self, move |_, x, y| {
            editor.sheet.set_cursor_from_name(Some(if editor.sheet.cover_at(x, y).is_some() { "pointer" } else { "text" }));
        }));
        self.sheet.add_controller(hand);
    }

    fn edited(self: &Rc<Self>, at: i32, gone: i32, new: i32) {
        self.edits.set(self.edits.get() + 1);
        // The matches move along; the ones that were touched are none any more.
        {
            let mut matches = self.sheet.matches();
            if !matches.is_empty() {
                let first = matches.partition_point(|m| m.1 <= at);
                let last = matches.partition_point(|m| m.0 < at + gone);
                matches.drain(first..last);
                matches[first..].iter_mut().filter(|m| m.0 >= at).for_each(|m| *m = (m.0 + new - gone, m.1 + new - gone));
            }
        }
        // One line more above, since "\r" and "\n" become one line end when they meet.
        let from = (self.buffer.iter_at_offset(at).line() - 1).max(0);
        let to = self.buffer.iter_at_offset(at + new).line();
        let start = self.buffer.iter_at_line(from).unwrap_or(self.buffer.start_iter());
        let mut end = self.buffer.iter_at_line(to).unwrap_or(self.buffer.end_iter());
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        let lines = paint::split(&start.text(&end));
        let total = self.buffer.line_count();
        let before = self.total.replace(total);
        let old = (lines.len() as i32 + before - total).max(0) as usize;
        let _ = self.jobs.send(Job::Edit { from: from as usize, gone: old, new: lines });
        self.numbers.count(total);
        self.want();
        if self.ready.get() {
            self.structure_soon();
            let place = self.buffer.iter_at_offset(at);
            if place.line() == to && !self.whole_text.get() {
                self.sheet.typed_in(to, place.line_offset());
            }
            self.keep_soon();
            if !self.how.borrow().words.is_empty() {
                let edits = self.edits.get();
                glib::timeout_add_local_once(Duration::from_millis(250), glib::clone!(#[weak(rename_to = editor)] self, move || if editor.edits.get() == edits {
                    editor.look_for(None);
                }));
            }
        }
    }

    fn moved(self: &Rc<Self>) {
        let at = self.buffer.iter_at_offset(self.buffer.cursor_position());
        self.place.set_label(&t!("Line {line}, column {column}", line = at.line() + 1, column = at.line_offset() + 1));
        self.sheet.set_pair(self.pair(at));
        self.sheet.queue_draw();
        self.numbers.queue_draw();
        if let Some(outline) = self.outline.as_ref().filter(|o| o.toggle.is_active() && self.structured.get() == self.edits.get()) {
            // From characters to bytes.
            let text = outline.text().unwrap_or_default();
            let place = std::str::from_utf8(&text).ok().and_then(|t| t.char_indices().nth(at.offset() as usize)).map_or(text.len(), |c| c.0);
            outline.at(place);
        }
    }

    /// Makes the tree beside the text anew.
    fn structure(&self) {
        if let Some(outline) = &self.outline {
            self.structured.set(self.edits.get());
            outline.show(Source::Here(self.all().into_bytes().into()));
        }
    }

    fn structure_soon(self: &Rc<Self>) {
        if self.outline.is_none() {
            return;
        }
        let edits = self.edits.get();
        glib::timeout_add_local_once(Duration::from_millis(400), glib::clone!(#[weak(rename_to = editor)] self, move || if editor.edits.get() == edits {
            editor.structure();
        }));
    }

    /// Selects a part of the text the tree was made of.
    fn go_to_bytes(&self, at: Range<usize>) {
        let Some(text) = self.outline.as_ref().and_then(|o| o.text()).filter(|_| self.structured.get() == self.edits.get()) else { return };
        let count = |to: usize| text[..to.min(text.len())].iter().filter(|b| **b & 0xc0 != 0x80).count() as i32;
        let (from, to) = (self.buffer.iter_at_offset(count(at.start)), self.buffer.iter_at_offset(count(at.end)));
        self.buffer.select_range(&from, &to);
        self.sheet.scroll_to_mark(&self.buffer.get_insert(), 0.0, true, 0.0, 0.3);
        if at.is_empty() {
            self.sheet.grab_focus();
        }
    }

    /// The bracket at the cursor and the one that belongs to it.
    fn pair(&self, cursor: gtk::TextIter) -> Option<(i32, i32)> {
        const ALL: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
        let mut before = cursor;
        let left = before.backward_char().then_some(before);
        [left, Some(cursor)].into_iter().flatten().find_map(|start| {
            let c = start.char();
            let (open, close) = ALL.into_iter().find(|(a, b)| *a == c || *b == c)?;
            // Brackets inside strings and comments belong to each other only.
            let quiet = |i: &gtk::TextIter| [syntax::COMMENT, syntax::STRING].iter().any(|k| i.has_tag(&self.tags[usize::from(*k) - 1]));
            let kind = quiet(&start);
            let (mut depth, mut at) = (1, start);
            for _ in 0..FAR {
                if !(if c == open { at.forward_char() } else { at.backward_char() }) || at.is_end() {
                    return None;
                }
                let now = at.char();
                if (now == open || now == close) && quiet(&at) == kind {
                    depth += if now == c { 1 } else { -1 };
                    if depth == 0 {
                        return Some((start.offset(), at.offset()));
                    }
                }
            }
            None
        })
    }

    // ---- colours

    fn colour_tags(&self) {
        let dark = adw::StyleManager::default().is_dark();
        for (kind, tag) in (1..).zip(&self.tags) {
            let (r, g, b) = syntax::colour(kind, dark);
            tag.set_foreground_rgba(Some(&gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)));
        }
        self.sheet.queue_draw();
        self.numbers.queue_draw();
    }

    /// Asks for the colours of what is on the screen, once the page has settled.
    fn want(self: &Rc<Self>) {
        self.numbers.queue_draw();
        if self.asked.replace(true) {
            return;
        }
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, glib::clone!(#[weak(rename_to = editor)] self, #[upgrade_or] glib::ControlFlow::Break, move || {
            editor.asked.set(false);
            let (first, last) = editor.sheet.lines_seen();
            let range = (first - 20).max(0) as usize..last as usize + 60;
            let done = editor.painted.borrow();
            let edits = editor.edits.get();
            if done.0 != edits || done.1.start > first as usize || done.1.end <= last as usize {
                let _ = editor.jobs.send(Job::Want(range));
            }
            glib::ControlFlow::Break
        }));
    }

    fn listen(self: &Rc<Self>, said: async_channel::Receiver<Said>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(said) = said.recv().await {
                let Some(editor) = weak.upgrade() else { return };
                match said {
                    Said::Language(language) => {
                        editor.language.set(language);
                        editor.kind.set_label(language.unwrap_or(t!("Plain text")));
                    }
                    Said::Painted(painted) if painted.version == editor.edits.get() => editor.paint(painted),
                    // An answer to a text that is no longer there.
                    Said::Painted(_) => {}
                }
            }
        });
    }

    fn paint(&self, painted: Painted) {
        let Some(start) = self.buffer.iter_at_line(painted.from as i32) else { return };
        let end = self.buffer.iter_at_line((painted.from + painted.lines.len()) as i32).unwrap_or(self.buffer.end_iter());
        self.tags.iter().for_each(|t| self.buffer.remove_tag(t, &start, &end));
        for (line, runs) in (painted.from as i32..).zip(&painted.lines) {
            for (from, to, kind) in runs {
                if let (Some(a), Some(b)) = (self.buffer.iter_at_line_offset(line, *from as i32), self.buffer.iter_at_line_offset(line, *to as i32)) {
                    self.buffer.apply_tag(&self.tags[usize::from(*kind) - 1], &a, &b);
                }
            }
        }
        self.painted.replace((painted.version, painted.from..painted.from + painted.lines.len()));
    }

    // ---- keys

    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = editor)] self, #[upgrade_or] glib::Propagation::Proceed, move |keys, key, _, mods| {
            let mods = mods & (gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK);
            let (ctrl, shift, alt) = (gdk::ModifierType::CONTROL_MASK, gdk::ModifierType::SHIFT_MASK, gdk::ModifierType::ALT_MASK);
            let plain = mods.is_empty();
            match key {
                gdk::Key::g if mods == ctrl => editor.place.popup(),
                gdk::Key::z if mods == alt => gio::prelude::ActionGroupExt::activate_action(&editor.actions, "wrap", None),
                _ if !editor.sheet.is_editable() => return glib::Propagation::Proceed,
                gdk::Key::Return | gdk::Key::KP_Enter if plain => {
                    // An input method may be using the key to finish a word.
                    if keys.current_event().is_some_and(|e| editor.sheet.im_context_filter_keypress(e)) {
                        return glib::Propagation::Stop;
                    }
                    editor.new_line();
                }
                gdk::Key::Tab if plain => editor.tab(),
                gdk::Key::ISO_Left_Tab => editor.each_line(lines::shallower),
                gdk::Key::BackSpace if plain => return editor.back(),
                gdk::Key::d if mods == ctrl => editor.duplicate(),
                gdk::Key::K | gdk::Key::k if mods == ctrl | shift => editor.delete_lines(),
                gdk::Key::slash if mods == ctrl => editor.comment(),
                gdk::Key::Up if mods == alt => editor.shift(-1),
                gdk::Key::Down if mods == alt => editor.shift(1),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        self.sheet.add_controller(keys);
    }

    fn before_cursor(&self) -> String {
        let at = self.buffer.iter_at_offset(self.buffer.cursor_position());
        let mut start = at;
        start.set_line_offset(0);
        start.text(&at).into()
    }

    /// Types something, over what is selected.
    fn type_in(&self, text: &str) {
        self.buffer.begin_user_action();
        self.buffer.delete_selection(true, true);
        self.buffer.insert_at_cursor(text);
        self.buffer.end_user_action();
        self.sheet.scroll_mark_onscreen(&self.buffer.get_insert());
    }

    fn new_line(&self) {
        let start = self.buffer.selection_bounds().map_or(self.buffer.iter_at_offset(self.buffer.cursor_position()), |(a, _)| a);
        let mut line = start;
        line.set_line_offset(0);
        let margin = lines::next_margin(&line.text(&start), self.indent.get());
        self.type_in(&format!("\n{margin}"));
    }

    fn tab(&self) {
        if self.buffer.selection_bounds().is_some_and(|(a, b)| a.line() != b.line()) {
            return self.each_line(lines::deeper);
        }
        match self.indent.get() {
            Indent::Tab => self.type_in("\t"),
            Indent::Spaces(width) => {
                let width = width.max(1);
                self.type_in(&" ".repeat(width - self.before_cursor().chars().count() % width));
            }
        }
    }

    fn back(&self) -> glib::Propagation {
        let count = lines::spaces_back(&self.before_cursor(), self.indent.get()) as i32;
        if self.buffer.has_selection() || count < 2 {
            return glib::Propagation::Proceed;
        }
        let at = self.buffer.cursor_position();
        self.buffer.begin_user_action();
        self.buffer.delete(&mut self.buffer.iter_at_offset(at - count), &mut self.buffer.iter_at_offset(at));
        self.buffer.end_user_action();
        glib::Propagation::Stop
    }

    /// The first and last line of the selection, or the line of the cursor.
    fn picked_lines(&self) -> (i32, i32) {
        match self.buffer.selection_bounds() {
            // The start of a line is not yet inside it.
            Some((a, b)) if b.starts_line() && b.line() > a.line() => (a.line(), b.line() - 1),
            Some((a, b)) => (a.line(), b.line()),
            None => {
                let line = self.buffer.iter_at_offset(self.buffer.cursor_position()).line();
                (line, line)
            }
        }
    }

    /// From the start of one line to the end of another, without its line end.
    fn span(&self, first: i32, last: i32) -> (gtk::TextIter, gtk::TextIter) {
        let start = self.buffer.iter_at_line(first).unwrap_or(self.buffer.start_iter());
        let mut end = self.buffer.iter_at_line(last).unwrap_or(self.buffer.end_iter());
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        (start, end)
    }

    fn put_lines(&self, first: i32, last: i32, new: &[String]) {
        let (a, b) = self.span(first, last);
        self.swap(a.offset(), b.offset(), &new.join("\n"));
    }

    fn select(&self, from: (i32, i32), to: (i32, i32)) {
        let place = |(line, column): (i32, i32)| {
            let line = line.clamp(0, self.buffer.line_count() - 1);
            let (start, end) = self.span(line, line);
            self.buffer.iter_at_offset((start.offset() + column).min(end.offset()))
        };
        self.buffer.select_range(&place(from), &place(to));
        self.sheet.scroll_mark_onscreen(&self.buffer.get_insert());
    }

    /// The cursor, and the other end of the selection.
    fn ends_of_selection(&self) -> ((i32, i32), (i32, i32)) {
        let place = |m: &gtk::TextMark| {
            let i = self.buffer.iter_at_mark(m);
            (i.line(), i.line_offset())
        };
        (place(&self.buffer.get_insert()), place(&self.buffer.selection_bound()))
    }

    fn each_line(&self, change: impl Fn(&[&str], Indent) -> Vec<String>) {
        let (first, last) = self.picked_lines();
        let (a, b) = self.span(first, last);
        let old = a.text(&b);
        let old: Vec<&str> = old.split('\n').collect();
        let new = change(&old, self.indent.get());
        if old == new {
            return;
        }
        let ((line, column), _) = self.ends_of_selection();
        let several = self.buffer.has_selection();
        let grown = |i: i32| new.get((i - first) as usize).map_or(0, |n| n.chars().count() as i32) - old.get((i - first) as usize).map_or(0, |o| o.chars().count() as i32);
        let column = (column + grown(line)).max(0);
        self.put_lines(first, last, &new);
        if several { self.select((last, i32::MAX / 2), (first, 0)) } else { self.select((line, column), (line, column)) }
    }

    fn comment(&self) {
        let Some(marks) = self.language.get().and_then(syntax::comment) else {
            if let Some(frame) = self.frame.upgrade() {
                frame.toast(t!("This kind of text has no comments"));
            }
            return;
        };
        self.each_line(|l, _| lines::comment(l, marks));
    }

    fn duplicate(&self) {
        let (first, last) = self.picked_lines();
        let (a, b) = self.span(first, last);
        let (cursor, other) = self.ends_of_selection();
        let by = last - first + 1;
        self.swap(b.offset(), b.offset(), &format!("\n{}", a.text(&b)));
        self.select((cursor.0 + by, cursor.1), (other.0 + by, other.1));
    }

    fn delete_lines(&self) {
        let (first, last) = self.picked_lines();
        let (mut a, mut b) = self.span(first, last);
        // The line end goes too: its own, or for the last line the one before.
        if !b.forward_line() {
            a.backward_char();
        }
        let ((_, column), _) = self.ends_of_selection();
        self.swap(a.offset(), b.offset(), "");
        self.select((first, column), (first, column));
    }

    /// Moves the lines one up or down.
    fn shift(&self, by: i32) {
        let (first, last) = self.picked_lines();
        let (from, to) = if by < 0 { (first - 1, last) } else { (first, last + 1) };
        if from < 0 || to >= self.buffer.line_count() {
            return;
        }
        let (cursor, other) = self.ends_of_selection();
        let (a, b) = self.span(from, to);
        let mut all: Vec<String> = a.text(&b).split('\n').map(Into::into).collect();
        if by < 0 { all.rotate_left(1) } else { all.rotate_right(1) }
        self.put_lines(from, to, &all);
        self.select((cursor.0 + by, cursor.1), (other.0 + by, other.1));
    }

    fn go_to(&self, line: i32) {
        self.select((line, 0), (line, 0));
        self.sheet.scroll_to_mark(&self.buffer.get_insert(), 0.0, true, 0.0, 0.3);
        self.sheet.grab_focus();
    }

    // ---- menus and buttons

    fn connect_actions(self: &Rc<Self>) {
        let look = settings::get().editor.clone();
        for (name, on) in [("wrap", look.wrap), ("numbers", look.numbers)] {
            let action = gio::SimpleAction::new_stateful(name, None, &on.to_variant());
            action.connect_activate(glib::clone!(#[weak(rename_to = editor)] self, move |action, _| {
                let on = !action.state().and_then(|s| s.get::<bool>()).unwrap_or_default();
                action.set_state(&on.to_variant());
                settings::update(|s| if action.name() == "wrap" { s.editor.wrap = on } else { s.editor.numbers = on });
                editor.look(&settings::get().editor);
            }));
            self.actions.add_action(&action);
        }
        let add = |name: &str, run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[weak(rename_to = editor)] self, move |_, _| run(&editor)));
            self.actions.add_action(&action);
        };
        add("line", |e| e.place.popup());
        add("comment", |e| if e.sheet.is_editable() { e.comment() });
        add("duplicate", |e| if e.sheet.is_editable() { e.duplicate() });
        add("format", |e| e.format(false));
        add("compact", |e| e.format(true));
        if let Some(frame) = self.frame.upgrade() {
            repo::commands(&self.actions, &frame, glib::clone!(#[weak(rename_to = editor)] self, #[upgrade_or] None, move || {
                Some(editor.buffer.iter_at_mark(&editor.buffer.get_insert()).line() as u64 + 1)
            }));
        }

        number_action(&self.actions, "read-as", glib::clone!(#[weak(rename_to = editor)] self, move |i| if let Some(text) = editor.text.upgrade() {
            // The mark at the start stays what it is when the letters are the same.
            let coding = coding_at(i);
            let coding = if coding.letters == editor.coding.get().letters { editor.coding.get() } else { coding };
            text.again(Wish { coding: Some(coding), ..Default::default() });
        }));
        number_action(&self.actions, "write-as", glib::clone!(#[weak(rename_to = editor)] self, move |i| if editor.sheet.is_editable() && editor.coding.get().letters != coding_at(i).letters {
            editor.coding.set(coding_at(i));
            editor.is_other();
        }));
        number_action(&self.actions, "ends", glib::clone!(#[weak(rename_to = editor)] self, move |i| {
            let ends = [Ends::Lf, Ends::Crlf, Ends::Cr][i.clamp(0, 2) as usize];
            if !editor.sheet.is_editable() || editor.ends.get() == ends {
                return;
            }
            if editor.ends.replace(ends) == Ends::Mixed {
                editor.put_all(&one_end(editor.all()));
            }
            editor.is_other();
        }));
        number_action(&self.actions, "indent", glib::clone!(#[weak(rename_to = editor)] self, move |i| {
            editor.indent.set(if i <= 0 { Indent::Tab } else { Indent::Spaces(i as usize) });
            editor.label();
        }));

        line_asker(&self.place, glib::clone!(#[weak(rename_to = editor)] self, move |line| editor.go_to((line - 1).min(i32::MAX as u64) as i32)));
        let margins = gio::Menu::new();
        number_item(&margins, t!("Tab"), "read.indent", 0);
        for width in [2, 3, 4, 8] {
            number_item(&margins, &tn!("{n} space", "{n} spaces", n = width), "read.indent", width);
        }
        self.margin.set_menu_model(Some(&margins));
        let letters = gio::Menu::new();
        letters.append_submenu(Some(t!("Read the file again as")), &coding_menu("read.read-as"));
        letters.append_submenu(Some(t!("Save the file as")), &coding_menu("read.write-as"));
        self.letters.set_menu_model(Some(&letters));
        let ends = gio::Menu::new();
        for (i, name) in ["LF (Linux, macOS)", "CRLF (Windows)", t!("CR (old Macs)")].into_iter().enumerate() {
            number_item(&ends, name, "read.ends", i);
        }
        self.lines.set_menu_model(Some(&ends));
        self.label();
        self.moved();
    }

    /// Something other than the text is to be saved.
    fn is_other(&self) {
        self.other.set(true);
        self.label();
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn label(&self) {
        self.margin.set_label(&match self.indent.get() {
            Indent::Tab => t!("Tabs").into(),
            Indent::Spaces(n) => tn!("{n} space", "{n} spaces", n = n),
        });
        let tab = if let Indent::Spaces(n) = self.indent.get() { n as i32 } else { 4 };
        // Tab stops are places in pixels: the width of a letter times the count.
        let wide = self.sheet.create_pango_layout(Some(&" ".repeat(tab as usize))).size().0;
        let mut stops = gtk::pango::TabArray::new(1, false);
        stops.set_tab(0, gtk::pango::TabAlign::Left, wide.max(1));
        self.sheet.set_tabs(&stops);
        self.letters.set_label(self.coding.get().name());
        self.lines.set_label(self.ends.get().name());
    }

    fn look(&self, look: &Look) {
        self.sheet.set_wrap_mode(if look.wrap { gtk::WrapMode::WordChar } else { gtk::WrapMode::None });
        self.numbers.set_visible(look.numbers);
        self.label();
    }

    fn format(self: &Rc<Self>, small: bool) {
        let Some(frame) = self.frame.upgrade() else { return };
        if !self.sheet.is_editable() {
            return;
        }
        let (text, step, edits) = (self.all(), self.indent.get().text(), self.edits.get());
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = editor)] self, async move {
            let loose = matches!(Form::of(&editor.name), Some(Form::Json(true)));
            let done = gio::spawn_blocking(move || json::format(&text, (!small).then_some(&step), loose).map_err(|f| said(&f, text.as_bytes()))).await;
            match done {
                Ok(Ok(_)) if editor.edits.get() != edits => {}
                Ok(Ok(new)) => {
                    editor.put_all(&new);
                    frame.toast(if small { t!("Made compact") } else { t!("Formatted") });
                }
                Ok(Err(why)) => frame.toast(&t!("This is not valid JSON. {why}", why)),
                Err(_) => frame.toast(t!("The text could not be formatted")),
            }
        }));
    }

    // ---- finding

    /// Looks through the text anew. With a step it also goes to a match.
    fn look_for(self: &Rc<Self>, step: Option<i32>) {
        let (how, text, edits) = (self.how.borrow().clone(), self.all(), self.edits.get());
        let turn = self.finding.get() + 1;
        self.finding.set(turn);
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = editor)] self, async move {
            let found = gio::spawn_blocking(move || find::all(&text, &how)).await;
            let Some(frame) = editor.frame.upgrade().filter(|_| editor.finding.get() == turn) else { return };
            match found {
                // Typed in the meantime: the change asks for a new search itself.
                Ok(Ok(_)) if editor.edits.get() != edits => {}
                Ok(Ok(all)) => {
                    editor.sheet.set_matches(all);
                    match step {
                        Some(step) => editor.step(&frame, step),
                        None => editor.count(&frame),
                    }
                }
                Ok(Err(why)) => {
                    editor.sheet.set_matches(vec![]);
                    frame.found_wrong(&why);
                }
                Err(_) => frame.found_wrong(t!("Something went wrong")),
            }
        }));
    }

    fn step(&self, frame: &Frame, step: i32) {
        let (all, from, to) = {
            let matches = self.sheet.matches();
            let (from, to) = self.buffer.selection_bounds().map_or((self.buffer.cursor_position(), self.buffer.cursor_position()), |(a, b)| (a.offset(), b.offset()));
            let on = matches.binary_search(&(from, to)).ok();
            let next = matches.partition_point(|m| m.0 < from);
            let all = matches.len();
            let now = match (on, step) {
                (Some(on), step) => (on as i64 + i64::from(step)).rem_euclid(all.max(1) as i64) as usize,
                (None, s) if s < 0 => next.checked_sub(1).unwrap_or(all.saturating_sub(1)),
                // Behind the last one it begins at the top again.
                (None, _) => if next < all { next } else { 0 },
            };
            (matches.get(now).copied().map(|m| (now, m)), from, to)
        };
        let Some((now, (a, b))) = all else {
            self.sheet.set_now(None);
            return frame.found(0, 0);
        };
        if (a, b) != (from, to) {
            self.buffer.select_range(&self.buffer.iter_at_offset(b), &self.buffer.iter_at_offset(a));
        }
        self.sheet.set_now(Some(now));
        self.sheet.scroll_to_mark(&self.buffer.get_insert(), 0.15, false, 0.0, 0.0);
        self.count(frame);
    }

    fn count(&self, frame: &Frame) {
        let all = self.sheet.matches().len();
        frame.found(self.sheet.now().map_or(0, |n| n + 1), all);
    }

    // ---- saving

    /// The bytes as they go into the file.
    fn written(&self) -> (String, Ends, Coding) {
        let text = self.all();
        // What was pasted may bring line ends of its own.
        (if self.ends.get() == Ends::Mixed { text } else { one_end(text) }, self.ends.get(), self.coding.get())
    }

    async fn write(self: &Rc<Self>, frame: &Rc<Frame>, to: PathBuf, seen: Option<Stamp>) -> bool {
        // One after the other.
        while self.saving.get() {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
        self.saving.set(true);
        let own = frame.path() == to;
        let edits = self.edits.get();
        let (text, ends, coding) = self.written();
        let (path, note) = (to.clone(), keep::Note::new(&frame.path(), self.seen.get(), glib::real_time() / 1_000_000));
        let kept_for = frame.path();
        let done = gio::spawn_blocking(move || {
            let dir = unsaved_dir(&kept_for);
            let copy = || keep::write(&dir, &note, &text);
            let bytes = match text::encode(&ends.written(text.clone()), coding) {
                Ok(bytes) => bytes,
                Err(letter) => return Err(Problem::Letter(letter)),
            };
            text::save(&path, &bytes, seen, &copy).map_err(|e| match e {
                Refused::Changed => Problem::Changed,
                Refused::Failed(e) => {
                    // Best to have it somewhere now; it may be another drive.
                    Problem::Failed(e, copy().is_ok())
                }
            })
        }).await;
        self.saving.set(false);
        let name = ops::name_of(&to).to_string_lossy().into_owned();
        let problem = match done {
            Ok(Ok(stamp)) => {
                if own {
                    self.seen.set(Some(stamp));
                    // Typed while it was written: that part is still to be saved.
                    if self.edits.get() == edits && self.ends.get() == ends && self.coding.get() == coding {
                        self.other.set(false);
                        self.buffer.set_modified(false);
                        self.drop_copy(to);
                    }
                    frame.unnotice("changed");
                    frame.unnotice("gone");
                    frame.unnotice("keep");
                    frame.refresh();
                }
                return true;
            }
            Ok(Err(problem)) => problem,
            Err(_) => Problem::Failed(std::io::Error::other(t!("Something went wrong.")), false),
        };
        match problem {
            Problem::Changed => {
                let dialog = adw::AlertDialog::new(Some(&t!("“{name}” has changed on the disk", name)), Some(t!("Another program wrote to it since you opened it. Saving replaces what it wrote.")));
                dialog.add_responses(&[("cancel", t!("Cancel")), ("as", t!("Save as…")), ("over", t!("Replace"))]);
                dialog.set_response_appearance("over", adw::ResponseAppearance::Destructive);
                dialog.set_close_response("cancel");
                match dialog.choose_future(Some(&frame.window)).await.as_str() {
                    "over" => return Box::pin(self.write(frame, to, None)).await,
                    "as" => frame.save_as(),
                    _ => {}
                }
            }
            Problem::Letter(letter) => {
                let dialog = adw::AlertDialog::new(Some(&t!("“{letter}” can’t be written in the encoding {name}", letter, name = coding.name())), Some(t!("Save the file in UTF-8 instead? It has room for every letter.")));
                dialog.add_responses(&[("cancel", t!("Cancel")), ("utf8", t!("Save in UTF-8"))]);
                dialog.set_response_appearance("utf8", adw::ResponseAppearance::Suggested);
                dialog.set_close_response("cancel");
                if dialog.choose_future(Some(&frame.window)).await == "utf8" {
                    self.coding.set(Coding::default());
                    self.label();
                    return Box::pin(self.write(frame, to, seen)).await;
                }
            }
            Problem::Failed(e, kept) => {
                let safe = if kept { t!("Your text is still here, and a copy of it is kept.") } else { t!("Your text is still here. Don’t close this window before it is saved.") };
                let dialog = adw::AlertDialog::new(Some(&t!("“{name}” was not saved", name)), Some(&format!("{} {safe}", ops::explain(&e))));
                dialog.add_responses(&[("close", t!("Close")), ("as", t!("Save as…"))]);
                dialog.set_response_appearance("as", adw::ResponseAppearance::Suggested);
                dialog.set_close_response("close");
                if dialog.choose_future(Some(&frame.window)).await == "as" {
                    frame.save_as();
                }
            }
        }
        false
    }

    /// Keeps a copy of what is not saved, a moment after the last change.
    fn keep_soon(self: &Rc<Self>) {
        if self.keeping.replace(true) {
            return;
        }
        glib::timeout_add_local_once(KEEP, glib::clone!(#[weak(rename_to = editor)] self, move || {
            editor.keeping.set(false);
            editor.keep();
        }));
    }

    fn keep(self: &Rc<Self>) {
        let Some(frame) = self.frame.upgrade() else { return };
        if self.forgotten.get() || self.kept.borrow().is_some() || !self.unsaved() {
            // Undone back to what is in the file: the copy would only ask again.
            if self.kept.borrow().is_none() && !self.unsaved() {
                self.drop_copy(frame.path());
            }
            return;
        }
        let path = frame.path();
        let note = keep::Note::new(&path, self.seen.get(), glib::real_time() / 1_000_000);
        let text = self.all();
        let dir = unsaved_dir(&path);
        // While this one is written no other begins.
        self.keeping.set(true);
        let edits = self.edits.get();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = editor)] self, async move {
            let done = gio::spawn_blocking(move || keep::write(&dir, &note, &text)).await;
            editor.keeping.set(false);
            // Saved or thrown away in the meantime.
            if editor.forgotten.get() || !editor.unsaved() {
                editor.drop_copy(path);
            } else if editor.edits.get() != edits {
                editor.keep_soon();
            }
            match done {
                Ok(Ok(())) => {
                    editor.told.set(false);
                    frame.unnotice("keep");
                }
                Ok(Err(e)) if !editor.told.replace(true) => frame.notice("keep", &t!("No copy of your unsaved changes can be kept. {why}", why = ops::explain(&e)), vec![]),
                _ => {}
            }
        }));
    }

    fn drop_copy(&self, path: PathBuf) {
        gio::spawn_blocking(move || keep::drop(&unsaved_dir(&path), &path));
    }

    /// Takes the text from the disk.
    fn reload(self: &Rc<Self>) {
        let Some(frame) = self.frame.upgrade() else { return };
        frame.unnotice("changed");
        let (path, coding) = (frame.path(), self.coding.get());
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = editor)] self, async move {
            let from = path.clone();
            let read = gio::spawn_blocking(move || text::read(&from, super::EDIT).ok().map(|(bytes, seen)| {
                let (text, whole) = text::decode(&bytes, coding);
                let ends = Ends::of(&text);
                let plain = whole && !text.contains('\0') && !text.split(['\n', '\r']).any(|l| l.len() > LONG);
                plain.then(|| (ends.plain(text), ends, seen))
            })).await.ok().flatten().flatten();
            match read {
                Some((text, ends, seen)) => {
                    editor.put_all(&text);
                    editor.ends.set(ends);
                    editor.seen.set(Some(seen));
                    editor.other.set(false);
                    editor.buffer.set_modified(false);
                    editor.drop_copy(path);
                    editor.label();
                    frame.refresh();
                }
                // It is another kind of file now.
                None => {
                    editor.forgotten.set(true);
                    if let Some(text) = editor.text.upgrade() {
                        text.again(Wish::default());
                    }
                }
            }
        }));
    }
}

enum Problem {
    Changed,
    Letter(char),
    Failed(std::io::Error, bool),
}

fn one_end(text: String) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text }
}

/// How much of the text to put into the page next: whole lines, so that no line end is cut in half.
fn cut(text: &str, most: usize) -> usize {
    if text.len() <= most {
        return text.len();
    }
    text.as_bytes()[most..].iter().position(|b| *b == b'\n').map_or(text.len(), |i| most + i + 1)
}

impl Reader for Editor {
    fn widget(&self) -> gtk::Widget {
        if let Some(outline) = &self.outline {
            return outline.widget.clone().upcast();
        }
        self.page.clone().upcast()
    }

    fn can(&self) -> Can {
        Can { find: true, zoom: true, save: self.whole, print: self.whole, type_in: true }
    }

    fn print(&self) {
        if let Some(frame) = self.frame.upgrade() {
            let (start, end) = self.buffer.bounds();
            crate::viewer::print::text(&frame, self.buffer.text(&start, &end, true).into());
        }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        let mut out: Vec<gtk::Widget> = vec![self.values.clone().upcast()];
        out.extend(self.outline.iter().map(|o| o.toggle.clone().upcast()));
        // The editor shows the source of what another reader shows as a page.
        if let Some(frame) = self.frame.upgrade() {
            let mime = frame.mime.borrow().clone();
            let name = self.name.to_lowercase();
            let ending = name.rsplit_once('.').map_or("", |(_, e)| e);
            if let Some(kind) = kinds().find(|k| k.group != Group::Text && (k.ends.contains(&ending) || k.mimes.contains(&mime.as_str()))) {
                let button = ui::icon_button("view-paged-symbolic", t!("Show as a page"));
                let make = kind.make;
                button.connect_clicked(glib::clone!(#[weak] frame, move |_| if frame.reader().is_some_and(|r| r.unsaved()) {
                    frame.ask_to_leave(move |f| f.show_as(make));
                } else {
                    frame.show_as(make);
                }));
                out.insert(0, button.upcast());
            }
        }
        if is_json(&self.name) && self.whole {
            let button = gtk::Button::builder().label(t!("Format")).tooltip_text(t!("Put every value on a line of its own")).action_name("read.format").css_classes(["flat"]).valign(gtk::Align::Center).build();
            out.insert(0, button.upcast());
        }
        out
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        let mut out = self.outline.iter().map(|o| o.flaw.clone().upcast()).collect::<Vec<_>>();
        out.extend([self.kind.clone().upcast(), self.place.clone().upcast(), self.margin.clone().upcast(), self.letters.clone().upcast(), self.lines.clone().upcast()]);
        out
    }

    fn way(&self) -> Way {
        Way::Text
    }

    fn facts(&self) -> String {
        if !self.ready.get() {
            return t!("Loading…").into();
        }
        // What comes behind the last line end is no line to a reader.
        let empty = self.buffer.line_count() > 1 && self.buffer.end_iter().starts_line();
        tn!("{n} line", "{n} lines", n = self.buffer.line_count() as usize - usize::from(empty))
    }

    fn zoom(&self, _: Zoom) {
        self.label();
        self.numbers.queue_resize();
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        let menu = gio::Menu::new();
        menu.append(Some(t!("Wrap long lines")), Some("read.wrap"));
        menu.append(Some(t!("Line numbers")), Some("read.numbers"));
        menu.append(Some(t!("Go to line…")), Some("read.line"));
        let lines = gio::Menu::new();
        lines.append(Some(t!("Comment lines on or off")), Some("read.comment"));
        lines.append(Some(t!("Duplicate lines")), Some("read.duplicate"));
        if is_json(&self.name) {
            lines.append(Some(t!("Put every value on a line of its own")), Some("read.format"));
            lines.append(Some(t!("Put everything on one line")), Some("read.compact"));
        }
        let all = gio::Menu::new();
        all.append_section(None, &menu);
        all.append_section(None, &lines);
        repo::menu(&all);
        Some((all, self.actions.clone()))
    }

    fn picked(&self) -> Option<String> {
        self.buffer.selection_bounds().map(|(a, b)| a.text(&b).into())
    }

    fn find_as(&self, how: &How, step: i32) {
        let Some(editor) = self.me() else { return };
        let Some(frame) = self.frame.upgrade() else { return };
        if how.words.is_empty() {
            self.how.take();
            self.finding.set(self.finding.get() + 1);
            return self.sheet.set_matches(vec![]);
        }
        if *self.how.borrow() == *how && step != 0 {
            return self.step(&frame, step);
        }
        self.how.replace(how.clone());
        editor.look_for(Some(0));
    }

    fn replace(&self, how: &How, with: &str, all: bool) {
        let (Some(editor), Some(frame)) = (self.me(), self.frame.upgrade()) else { return };
        if !self.sheet.is_editable() {
            return frame.toast(t!("This text can’t be changed"));
        }
        let picked = self.buffer.selection_bounds().map(|(a, b)| (a.offset(), b.offset()));
        let on = picked.filter(|p| self.sheet.matches().binary_search(p).is_ok());
        // The first press goes to a match, so that nothing changes that was not seen.
        if !all && on.is_none() {
            return self.find_as(how, 1);
        }
        let (text, how, with, edits) = (self.all(), how.clone(), with.to_owned(), self.edits.get());
        glib::spawn_future_local(async move {
            let done = gio::spawn_blocking(move || find::swap(&text, &how, &with, if all { None } else { on.map(|o| o.0) })).await;
            match done {
                Ok(Ok(Some(swap))) if editor.edits.get() == edits => {
                    editor.swap(swap.from, swap.to, &swap.text);
                    if all {
                        frame.toast(&tn!("{n} place replaced", "{n} places replaced", n = swap.count));
                    } else {
                        editor.buffer.place_cursor(&editor.buffer.iter_at_offset(swap.from + swap.text.chars().count() as i32));
                        editor.look_for(Some(1));
                    }
                }
                Ok(Err(why)) => frame.found_wrong(&why),
                _ => {}
            }
        });
    }

    fn save_to(&self, path: PathBuf, done: Done) -> Option<Done> {
        // A file that is as it was, or that can't be written back letter by letter, is copied byte by byte.
        if !self.unsaved() || !self.whole {
            return Some(done);
        }
        let (Some(editor), Some(frame)) = (self.me(), self.frame.upgrade()) else { return Some(done) };
        glib::spawn_future_local(async move { done(editor.write(&frame, path, None).await) });
        None
    }

    fn unsaved(&self) -> bool {
        !self.forgotten.get() && self.ready.get() && (self.buffer.is_modified() || self.other.get())
    }

    fn save(&self, done: Done) {
        let (Some(editor), Some(frame)) = (self.me(), self.frame.upgrade()) else { return done(false) };
        if !self.unsaved() {
            return done(true);
        }
        let seen = self.seen.get();
        glib::spawn_future_local(async move { done(editor.write(&frame, frame.path(), seen).await) });
    }

    fn changed(&self) {
        let (Some(editor), Some(frame)) = (self.me(), self.frame.upgrade()) else { return };
        glib::spawn_future_local(async move {
            while editor.saving.get() || !editor.ready.get() {
                glib::timeout_future(Duration::from_millis(50)).await;
            }
            let path = frame.path();
            let now = gio::spawn_blocking(move || Stamp::of(&path)).await.ok().flatten();
            // Our own writing, or only its date was looked at.
            if now.is_none() || now == editor.seen.get() {
                return;
            }
            if !editor.unsaved() {
                return editor.reload();
            }
            let (again, mine) = (Rc::downgrade(&editor), Rc::downgrade(&editor));
            frame.notice("changed", t!("Another program changed this file. You have changes here that are not saved."), vec![
                (t!("Keep mine"), Box::new(move |f: &Rc<Frame>| {
                    f.unnotice("changed");
                    // The next saving replaces what is there now, and nothing newer.
                    if let Some(editor) = mine.upgrade() {
                        editor.seen.set(now);
                    }
                })),
                (t!("Load the new one"), Box::new(move |_: &Rc<Frame>| if let Some(editor) = again.upgrade() {
                    editor.reload();
                })),
            ]);
        });
    }

    fn gone(&self) {
        // The only copy is the one on the screen.
        if self.whole {
            self.is_other();
            if let Some(editor) = self.me() {
                editor.keep_soon();
            }
        }
    }

    fn renamed(&self, old: &Path) {
        self.drop_copy(old.to_path_buf());
        if let Some(editor) = self.me() {
            editor.keep();
        }
    }

    fn forget(&self) {
        self.forgotten.set(true);
        // The copy from last time stays until the user has decided about it.
        if let Some(frame) = self.frame.upgrade().filter(|_| self.kept.borrow().is_none()) {
            self.drop_copy(frame.path());
        }
    }

    fn leave(&self) {
        if let Some(id) = self.dark.take() {
            adw::StyleManager::default().disconnect(id);
        }
        self.finding.set(self.finding.get() + 1);
    }
}

impl Editor {
    fn me(&self) -> Option<Rc<Self>> {
        self.me.upgrade()
    }
}
