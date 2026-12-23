//! Reads files made of pages: PDF, comics, DjVu, PostScript and XPS.

mod change;
mod faces;
mod marks;
mod print;
mod save;
mod seen;
mod side;
mod stage;

use obsidra_core::{lang::tr, mark, t};
use super::{Can, Done, Frame, Group, Kind, Reader, Zoom};
use crate::pages::layout::{FULL, Fit, Look};
use crate::pages::view::{Sheets, Told};
use crate::pages::{self, Answer, Ask, Book, More, Opened, Target};
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::Entry;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

pub const KINDS: &[Kind] = &[
    Kind { group: Group::Documents, ends: &["pdf"], mimes: &["application/pdf"], make },
    Kind { group: Group::Documents, ends: &["cbz", "cbr", "cb7", "cbt"], mimes: &["application/vnd.comicbook+zip", "application/vnd.comicbook-rar", "application/x-cbz", "application/x-cbr", "application/x-cb7", "application/x-cbt"], make },
    Kind { group: Group::Documents, ends: &["djvu", "djv", "ps", "eps", "ai", "xps", "oxps"], mimes: &["image/vnd.djvu", "application/postscript", "application/oxps", "application/vnd.ms-xpsdocument"], make },
];

/// Pages searched at a time.
const STRETCH: usize = 12;

struct Paged {
    frame: Weak<Frame>,
    me: OnceCell<Weak<Paged>>,
    kind: pages::Kind,
    all: gtk::Stack,
    split: adw::OverlaySplitView,
    view: Sheets,
    side: side::Side,
    /// In the foot: the page in front, and how many there are.
    page: gtk::Entry,
    count: gtk::Label,
    foot: gtk::Box,
    side_button: gtk::ToggleButton,
    menu: gtk::MenuButton,
    actions: gio::SimpleActionGroup,
    book: RefCell<Option<Rc<Book>>>,
    more: RefCell<More>,
    words: RefCell<String>,
    /// Counts searches and openings, so that an old one stops.
    search: Cell<u64>,
    opening: Cell<u64>,
    /// Pages searched so far, while that goes on.
    searched: Cell<Option<usize>>,
    /// Something else that takes time, in words.
    busy: RefCell<Option<String>>,
    /// Of the file that is open. It is only kept here.
    password: RefCell<String>,
    /// When the file that is open was written, and its size.
    stamp: Cell<Option<(std::time::SystemTime, u64)>>,
    change: RefCell<change::Change>,
    /// What the pages are called now.
    labels: RefCell<Vec<String>>,
    /// The next file that opens is what is on the screen already.
    adopt: Cell<bool>,
    marks: marks::Marks,
    /// Pages with what was done to them, and how often that was asked for.
    preview: RefCell<Option<change::Preview>>,
    previewing: Cell<u64>,
    undo: gtk::Button,
    redo: gtk::Button,
}

fn make(frame: &Rc<Frame>, entry: &Arc<Entry>) -> Rc<dyn Reader> {
    let kind = pages::Kind::of(&entry.display_name(), "").unwrap_or(pages::Kind::Pdf);
    let (view, small) = (Sheets::new(Look::default(), Fit::Auto), Sheets::new(Look { caption: 20.0, ..Look::default() }, Fit::Width));
    let side_button = gtk::ToggleButton::builder().icon_name("sidebar-show-symbolic").tooltip_text(t!("Pages and contents (F9)")).css_classes(["flat"]).valign(gtk::Align::Center).sensitive(false).build();
    side_button.update_property(&[gtk::accessible::Property::Label(t!("Pages and contents"))]);
    let menu = gtk::MenuButton::builder().icon_name("obsidra-book-symbolic").tooltip_text(t!("Page options")).css_classes(["flat"]).valign(gtk::Align::Center).sensitive(false).build();
    menu.update_property(&[gtk::accessible::Property::Label(t!("Page options"))]);
    let page = gtk::Entry::builder().width_chars(4).max_width_chars(6).xalign(1.0).tooltip_text(t!("Go to a page (Ctrl+G)")).css_classes(["page-entry"]).build();
    page.update_property(&[gtk::accessible::Property::Label(t!("Go to a page"))]);
    let count = gtk::Label::builder().css_classes(["soft", "caption", "numeric"]).build();
    let foot = gtk::Box::builder().spacing(6).visible(false).valign(gtk::Align::Center).build();
    foot.append(&page);
    foot.append(&count);
    let marks = marks::Marks::new(&gtk::ScrolledWindow::builder().child(&view).build());
    marks.button.set_visible(kind == pages::Kind::Pdf);
    let reader = Rc::new(Paged {
        marks,
        preview: RefCell::default(),
        previewing: Cell::default(),
        frame: Rc::downgrade(frame),
        me: OnceCell::new(),
        kind,
        all: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).hexpand(true).vexpand(true).focusable(true).build(),
        split: adw::OverlaySplitView::builder().show_sidebar(false).min_sidebar_width(170.0).max_sidebar_width(240.0).sidebar_width_fraction(0.22).build(),
        view,
        side: side::Side::new(small),
        page,
        count,
        foot,
        side_button,
        menu,
        actions: gio::SimpleActionGroup::new(),
        book: RefCell::default(),
        more: RefCell::default(),
        words: RefCell::default(),
        search: Cell::default(),
        opening: Cell::default(),
        searched: Cell::default(),
        busy: RefCell::default(),
        password: RefCell::default(),
        stamp: Cell::default(),
        change: RefCell::default(),
        labels: RefCell::default(),
        adopt: Cell::default(),
        undo: crate::ui::icon_button("edit-undo-symbolic", t!("Undo (Ctrl+Z)")),
        redo: crate::ui::icon_button("edit-redo-symbolic", t!("Redo (Ctrl+Shift+Z)")),
    });
    let _ = reader.me.set(Rc::downgrade(&reader));
    reader.build();
    #[cfg(debug_assertions)]
    LAST.set((Rc::downgrade(&reader), Some(std::time::Instant::now())));
    reader.open(String::new(), true);
    reader
}

impl Paged {
    fn build(self: &Rc<Self>) {
        // Narrow windows lay the side over the pages.
        let hold = adw::BreakpointBin::builder().width_request(240).height_request(160).child(&self.split).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 620px").expect("a valid condition"));
        narrow.add_setter(&self.split, "collapsed", Some(&true.to_value()));
        hold.add_breakpoint(narrow);
        let pages = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        pages.append(&self.marks.bar);
        pages.append(&self.marks.paper);
        self.split.set_content(Some(&pages));
        self.build_marks();
        self.split.set_sidebar(Some(&self.side.widget));
        self.split.bind_property("show-sidebar", &self.side_button, "active").bidirectional().build();
        self.split.connect_show_sidebar_notify(glib::clone!(#[weak(rename_to = me)] self, move |s| if s.shows_sidebar() { me.side.follow(me.view.now()) }));
        self.all.add_named(&adw::Bin::new(), Some("empty"));
        self.all.add_named(&hold, Some("pages"));

        self.view.on_told(glib::clone!(#[weak(rename_to = me)] self, move |told| match told {
            Told::Moved => me.moved(),
            Told::Follow(to) => me.follow(to),
            Told::Words => me.mark_words(),
            Told::Point(page, at) => me.clicked(page, at),
            Told::Stroke(page, line) => me.mark_line(page, line),
            _ => {}
        }));
        self.side.on_pick(glib::clone!(#[weak(rename_to = me)] self, move |page, y| {
            me.view.go(page, y as f64, true);
            if me.split.is_collapsed() {
                me.split.set_show_sidebar(false);
            } else if me.side.small.has_focus() && me.kind == pages::Kind::Pdf {
                // Its own keys choose, move on and delete.
                return;
            }
            me.view.grab_focus();
        }));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            // What the small pages have no use for is for the large ones.
            if me.view.key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        }));
        self.side.small.add_controller(keys);
        self.side.on_told(glib::clone!(#[weak(rename_to = me)] self, move |told| match told {
            Told::Dropped(gap) => me.move_pages(gap),
            Told::Files(paths, gap) => _ = glib::spawn_future_local(me.insert(paths, gap)),
            Told::Menu(x, y) => me.page_menu(x, y),
            Told::Delete => me.delete_pages(),
            _ => {}
        }));
        if self.kind == pages::Kind::Pdf {
            self.side.small.set_movable();
        }
        self.undo.set_action_name(Some("pages.undo"));
        self.redo.set_action_name(Some("pages.redo"));
        self.page.connect_activate(glib::clone!(#[weak(rename_to = me)] self, move |e| me.go_to(&e.text())));
        let leave = gtk::EventControllerKey::new();
        leave.connect_key_pressed(glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            if key != gtk::gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            me.view.grab_focus();
            me.moved();
            glib::Propagation::Stop
        }));
        self.page.add_controller(leave);
        self.add_actions();
        self.menu.set_menu_model(Some(&self.menu_model()));
        // The buttons are in the header, away from the pages.
        for widget in [self.all.upcast_ref::<gtk::Widget>(), self.menu.upcast_ref(), self.undo.upcast_ref(), self.redo.upcast_ref()] {
            widget.insert_action_group("pages", Some(&self.actions));
        }
    }

    fn add_actions(self: &Rc<Self>) {
        let keys = gtk::ShortcutController::new();
        keys.set_scope(gtk::ShortcutScope::Global);
        let add = |name: &str, key: &str, run: fn(&Rc<Paged>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[weak(rename_to = me)] self, move |_, _| run(&me)));
            self.actions.add_action(&action);
            if !key.is_empty() {
                keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(gtk::NamedAction::new(&format!("pages.{name}")))));
            }
        };
        add("fit-width", "<Ctrl>2", |r| r.view.set_fit(Fit::Width));
        add("fit-page", "<Ctrl>1", |r| r.view.set_fit(Fit::Page));
        add("turn-right", "<Ctrl>r", |r| r.turn(1));
        add("turn-left", "<Ctrl><Shift>r", |r| r.turn(3));
        add("present", "F5", stage::open);
        add("side", "F9", |r| if r.side_button.is_sensitive() { r.split.set_show_sidebar(!r.split.shows_sidebar()) });
        add("go", "<Ctrl>g", |r| _ = r.page.grab_focus());
        add("before", "<Ctrl>Page_Up", |r| r.view.step(-1));
        add("after", "<Ctrl>Page_Down", |r| r.view.step(1));
        add("pictures", "", save::pictures);
        add("extract", "", save::extract);
        add("about", "<Alt>Return", |r| r.about());
        add("undo", "<Ctrl>z", |r| r.step(true));
        add("redo", "<Ctrl><Shift>z|<Ctrl>y", |r| r.step(false));
        add("page-left", "", |r| r.turn_pages(3));
        add("page-right", "", |r| r.turn_pages(1));
        add("page-delete", "", |r| r.delete_pages());
        add("page-take", "", Self::take_out);
        add("page-add", "", Self::ask_for_pages);
        self.all.add_controller(keys);
        for (name, get, set) in [
            ("two", (|l| l.two) as fn(Look) -> bool, (|l, v| l.two = v) as fn(&mut Look, bool)),
            ("cover", |l| l.cover, |l, v| l.cover = v),
            ("backwards", |l| l.backwards, |l, v| l.backwards = v),
        ] {
            let action = gio::SimpleAction::new_stateful(name, None, &get(self.view.look()).to_variant());
            action.connect_activate(glib::clone!(#[weak(rename_to = me)] self, move |action, _| {
                let mut look = me.view.look();
                let on = !get(look);
                set(&mut look, on);
                me.view.set_look(look);
                action.set_state(&on.to_variant());
                me.enable();
            }));
            self.actions.add_action(&action);
        }
        let dark = gio::SimpleAction::new_stateful("dark", None, &false.to_variant());
        dark.connect_activate(glib::clone!(#[weak(rename_to = me)] self, move |action, _| {
            let on = action.state().and_then(|s| s.get::<bool>()) != Some(true);
            action.set_state(&on.to_variant());
            me.view.set_dark(on);
            me.side.small.set_dark(on);
        }));
        self.actions.add_action(&dark);
        self.enable();
    }

    fn enable(&self) {
        let set = |name: &str, on: bool| if let Some(a) = self.actions.lookup_action(name).and_downcast::<gio::SimpleAction>() { a.set_enabled(on) };
        set("cover", self.view.look().two);
        let may = self.may_change();
        for name in ["extract", "page-left", "page-right", "page-delete", "page-take", "page-add"] {
            set(name, may);
        }
        self.marks.button.set_sensitive(self.may_mark());
        self.marks.button.set_tooltip_text(Some(if self.book.borrow().is_none() || self.may_mark() || self.more.borrow().fixed.is_none() { t!("Mark and write on the pages (M)") } else { t!("The owner of this document does not allow marks") }));
        if !self.may_mark() {
            self.marks.button.set_active(false);
        }
        let (undo, redo) = self.change.borrow().can_undo();
        set("undo", undo);
        set("redo", redo);
        self.undo.set_visible(undo || redo);
        self.redo.set_visible(undo || redo);
        self.side.set_change(self.kind == pages::Kind::Pdf && self.book.borrow().is_some(), self.more.borrow().fixed.as_deref());
    }

    fn is_dark(&self) -> bool {
        self.actions.action_state("dark").and_then(|s| s.get()) == Some(true)
    }

    fn menu_model(&self) -> gio::Menu {
        let comic = self.kind == pages::Kind::Comic;
        let menu = gio::Menu::new();
        let section = |items: &[(&str, &str)]| {
            let part = gio::Menu::new();
            items.iter().for_each(|(label, action)| part.append(Some(label), Some(&format!("pages.{action}"))));
            menu.append_section(None, &part);
        };
        section(&[(t!("Two pages side by side"), "two"), (t!("First page alone, as a cover"), "cover"), (t!("Read right to left"), "backwards")]);
        section(&[(t!("Fit the width"), "fit-width"), (t!("Fit the page"), "fit-page")]);
        // Drawings turned to their opposite are no use to anyone.
        section(&[(t!("Turn right"), "turn-right"), (t!("Turn left"), "turn-left"), (t!("Dark paper"), "dark")][..if comic { 2 } else { 3 }]);
        section(&[(t!("Present in full screen"), "present")]);
        let saves: &[(&str, &str)] = if self.kind == pages::Kind::Pdf { &[(t!("Save pages as pictures…"), "pictures"), (t!("Save some pages as a new PDF…"), "extract")] } else { &[(t!("Save pages as pictures…"), "pictures")] };
        section(saves);
        section(&[(if comic { t!("About this comic") } else { t!("About this document") }, "about")]);
        menu
    }

    // ---- opening

    /// `fresh` when the file was not on the screen before.
    fn open(self: &Rc<Self>, password: String, fresh: bool) {
        let Some(frame) = self.frame.upgrade() else { return };
        let path = frame.path();
        let round = self.opening.get() + 1;
        self.opening.set(round);
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = me)] self, async move {
            let looked = path.clone();
            me.stamp.set(gio::spawn_blocking(move || stamp(&looked)).await.ok().flatten());
            let book = Rc::new(Book::new(&path, me.kind, None));
            // A sign that something happens, only when it takes long enough to wonder.
            let sign = Rc::new(Cell::new(fresh));
            glib::timeout_add_local_once(Duration::from_millis(400), glib::clone!(#[weak] me, #[strong] sign, move || if sign.get() && me.opening.get() == round { me.wait_sign() }));
            let opened = book.open(&password).await;
            sign.set(false);
            let Some(frame) = me.frame.upgrade().filter(|_| me.opening.get() == round) else { return };
            match opened {
                Opened::Ready(sizes) => {
                    me.password.replace(password);
                    me.ready(book, sizes, fresh, &path);
                }
                Opened::Locked { wrong } => me.ask_password(wrong),
                // What is on the screen stays while another program is still writing the file.
                _ if !fresh => {}
                Opened::Missing(what) => frame.fail(t!("A program is missing"), tr(&what)),
                Opened::Broken => frame.fail(t!("This file can’t be opened"), t!("It may be damaged or incomplete, or not be what its name says.")),
            }
        }));
    }

    fn wait_sign(&self) {
        let sign = gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        self.put("wait", &sign);
    }

    fn put(&self, name: &str, page: &impl IsA<gtk::Widget>) {
        if let Some(old) = self.all.child_by_name(name) {
            self.all.remove(&old);
        }
        self.all.add_named(page, Some(name));
        self.all.set_visible_child_name(name);
    }

    fn ask_password(self: &Rc<Self>, wrong: bool) {
        let field = gtk::PasswordEntry::builder().show_peek_icon(true).placeholder_text(t!("Password")).width_request(260).build();
        let go = gtk::Button::builder().label(t!("Open")).css_classes(["suggested-action"]).build();
        let line = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
        line.append(&field);
        line.append(&go);
        let text = if wrong { t!("That password does not open this file. Try again.") } else { t!("Its owner has locked this file. The password is forgotten when the window closes.") };
        let page = adw::StatusPage::builder().icon_name("dialog-password-symbolic").title(t!("This file needs a password")).description(text).child(&line).build();
        let open = glib::clone!(#[weak(rename_to = me)] self, #[weak] field, #[weak] line, move || {
            if !field.text().is_empty() {
                line.set_sensitive(false);
                me.open(field.text().into(), true);
            }
        });
        field.connect_activate(glib::clone!(#[strong] open, move |_| open()));
        go.connect_clicked(move |_| open());
        self.put("password", &page);
        field.grab_focus();
    }

    fn ready(self: &Rc<Self>, book: Rc<Book>, sizes: Vec<[f32; 2]>, fresh: bool, path: &std::path::Path) {
        let place = if fresh { seen::find(path) } else { Some(self.place()) };
        self.search.set(self.search.get() + 1);
        self.searched.set(None);
        self.words.take();
        let count = sizes.len();
        let strip = sizes.first().is_some_and(|s| s[1] > s[0] * 2.5);
        for view in [&self.view, &self.side.small] {
            if self.adopt.get() && view.count() == count { view.adopt(&book, sizes.clone()) } else { view.show(&book, sizes.clone()) }
        }
        self.begin(&book, &sizes);
        self.book.replace(Some(book.clone()));
        match place.filter(|_| !self.adopt.replace(false)) {
            Some(place) => self.go_back(&place),
            // Strips are read by scrolling, not as whole pages.
            None if fresh && self.kind == pages::Kind::Comic && !strip => self.view.set_fit(Fit::Page),
            None => {}
        }
        let focused = self.all.visible_child_name().is_some_and(|n| n != "pages");
        self.all.set_visible_child_name("pages");
        if focused {
            self.view.grab_focus();
        }
        self.side_button.set_sensitive(count > 1);
        self.menu.set_sensitive(true);
        self.foot.set_visible(true);
        self.enable();
        self.moved();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = me)] self, async move {
            // The first page goes first.
            let more = book.more(8).await;
            if !me.book.borrow().as_ref().is_some_and(|b| Rc::ptr_eq(b, &book)) {
                return;
            }
            if !more.sizes.is_empty() {
                me.view.resize(more.sizes.clone());
                me.side.small.resize(more.sizes.clone());
            }
            me.more.replace(more);
            me.tell_more();
            me.enable();
            me.moved();
            me.read_form().await;
        }));
    }

    fn place(&self) -> seen::Place {
        let look = self.view.look();
        let fit = match self.view.fit() {
            Fit::Auto => "auto".to_owned(),
            Fit::Width => "width".into(),
            Fit::Page => "page".into(),
            Fit::Is(scale) => scale.to_string(),
        };
        seen::Place { path: Default::default(), page: self.view.now(), y: self.view.depth(), fit, two: look.two, cover: look.cover, backwards: look.backwards, dark: self.is_dark(), turn: self.view.turn() }
    }

    fn go_back(&self, to: &seen::Place) {
        let look = Look { two: to.two, cover: to.cover, backwards: to.backwards, ..Look::default() };
        for (name, on) in [("two", look.two), ("cover", look.cover), ("backwards", look.backwards), ("dark", to.dark)] {
            self.actions.change_action_state(name, &on.to_variant());
            if let Some(a) = self.actions.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_state(&on.to_variant());
            }
        }
        for view in [&self.view, &self.side.small] {
            view.set_dark(to.dark);
            view.set_turn(to.turn);
        }
        self.view.set_look(look);
        self.view.set_fit(match to.fit.as_str() {
            "auto" => Fit::Auto,
            "width" => Fit::Width,
            "page" => Fit::Page,
            number => number.parse().ok().filter(|n: &f64| n.is_finite()).map_or(Fit::Auto, Fit::Is),
        });
        self.view.go(to.page, if to.y > 4.0 { to.y } else { 0.0 }, false);
    }

    // ---- moving about

    fn label(&self, page: usize) -> String {
        self.labels.borrow().get(page).cloned().unwrap_or_else(|| (page + 1).to_string())
    }

    fn moved(&self) {
        let now = self.view.now();
        let all = self.view.count();
        if !self.page.has_focus() && !self.page.first_child().is_some_and(|t| t.has_focus()) {
            self.page.set_text(&self.label(now));
        }
        let plain = self.labels.borrow().is_empty();
        self.count.set_label(&if plain { t!("of {all}", all) } else { t!("({now} of {all})", now = now + 1, all) });
        if self.split.shows_sidebar() {
            self.side.follow(now);
        }
        self.refresh();
    }

    fn refresh(&self) {
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn go_to(&self, what: &str) {
        let what = what.trim();
        let named = self.labels.borrow().iter().position(|l| l.eq_ignore_ascii_case(what));
        match named.or_else(|| what.parse::<usize>().ok().filter(|n| (1..=self.view.count()).contains(n)).map(|n| n - 1)) {
            Some(page) => {
                self.view.grab_focus();
                self.view.go(page, 0.0, true);
                self.moved();
            }
            None => {
                if let Some(frame) = self.frame.upgrade() {
                    frame.toast(&t!("There is no page “{what}”", what));
                }
                self.page.select_region(0, -1);
            }
        }
    }

    fn follow(&self, to: Target) {
        match to {
            Target::Page { page, y } => self.view.go(page, y as f64, true),
            Target::Web(uri) => {
                let Some(frame) = self.frame.upgrade() else { return };
                if !["http://", "https://", "mailto:"].iter().any(|s| uri.to_lowercase().starts_with(s)) {
                    return frame.toast(t!("This link leads to something Obsidra does not open"));
                }
                let dialog = adw::AlertDialog::new(Some(t!("Open this link?")), Some(&uri));
                dialog.add_responses(&[("no", t!("Cancel")), ("yes", t!("Open"))]);
                dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some("no"));
                dialog.set_close_response("no");
                let window = frame.window.clone();
                dialog.choose(Some(&frame.window), gio::Cancellable::NONE, move |answer| if answer == "yes" {
                    glib::spawn_future_local(async move { crate::lang::browse(&window, &uri).await });
                });
            }
        }
    }

    fn turn(&self, by: u8) {
        let turn = self.view.turn() + by;
        self.view.set_turn(turn);
        self.side.small.set_turn(turn);
        // Matches lie elsewhere now.
        let words = self.words.take();
        if !words.is_empty() {
            self.look_for(&words);
        }
    }

    // ---- finding

    fn look_for(&self, words: &str) {
        let round = self.search.get() + 1;
        self.search.set(round);
        self.words.replace(words.into());
        self.view.clear_marks();
        self.searched.set(None);
        self.refresh();
        let Some(me) = self.me.get().and_then(Weak::upgrade) else { return };
        if words.trim().is_empty() {
            return;
        }
        let (words, all, now) = (words.to_owned(), self.view.count(), self.view.now());
        let view = self.view.clone();
        let me = Rc::downgrade(&me);
        glib::spawn_future_local(async move {
            // From the page in front to the end, then what is before it.
            let mut left: VecDeque<_> = view.runs(now..all, STRETCH).into_iter().chain(view.runs(0..now, STRETCH)).collect();
            drop(view);
            let mut asked = VecDeque::new();
            let mut done = 0;
            loop {
                while asked.len() < 3 && let Some((at, count, (book, from, turn))) = left.pop_front() {
                    asked.push_back((at, at + count, book.ask(40, Ask::Find { from, to: from + count, turn, words: words.clone() })));
                }
                let Some((from, to, job)) = asked.pop_front() else { break };
                let answer = job.answer().await.0;
                let Some(me) = me.upgrade().filter(|me| me.search.get() == round) else { return };
                done += to - from;
                if let Answer::Found(found) = answer {
                    let first = me.view.marked().1 == 0;
                    found.into_iter().enumerate().for_each(|(i, m)| me.view.set_marks(from + i, m));
                    if first {
                        me.view.next_mark(0);
                    }
                }
                me.searched.set((done < all).then_some(done));
                me.tell_found(done == all);
            }
        });
    }

    fn tell_found(&self, sure: bool) {
        let (now, all) = self.view.marked();
        if let Some(frame) = self.frame.upgrade() {
            if all > 0 || sure {
                frame.found(now, all);
            }
            frame.refresh();
        }
    }

    // ---- about

    fn about(&self) {
        let Some(frame) = self.frame.upgrade() else { return };
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let row = |name: &str, value: &str| {
            let row = adw::ActionRow::builder().title(name).subtitle(value).use_markup(false).subtitle_selectable(true).css_classes(["property"]).build();
            list.append(&row);
        };
        for (name, value) in &self.more.borrow().facts {
            row(name, value);
        }
        row(t!("Pages"), &self.view.count().to_string());
        if self.kind != pages::Kind::Comic && let Some(&size) = self.view.sizes().get(self.view.now()) {
            row(t!("Paper size"), &paper(size));
        }
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(520)
            .child(&adw::Clamp::builder().child(&list).margin_top(6).margin_bottom(24).margin_start(18).margin_end(18).build()).build();
        let page = adw::ToolbarView::builder().content(&scroll).build();
        page.add_top_bar(&adw::HeaderBar::new());
        let title = if self.kind == pages::Kind::Comic { t!("About this comic") } else { t!("About this document") };
        adw::Dialog::builder().title(title).content_width(440).child(&page).build().present(Some(&frame.window));
    }
}

fn stamp(path: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// "A4, 210 × 297 mm".
fn paper([w, h]: [f32; 2]) -> String {
    const KNOWN: [(&str, f32, f32); 7] = [("A3", 842.0, 1191.0), ("A4", 595.0, 842.0), ("A5", 420.0, 595.0), ("A6", 298.0, 420.0), (mark!("Letter"), 612.0, 792.0), (mark!("Legal"), 612.0, 1008.0), (mark!("Tabloid"), 792.0, 1224.0)];
    let mm = |n: f32| (n * 25.4 / 72.0).round();
    let size = t!("{width} × {height} mm", width = mm(w), height = mm(h));
    match KNOWN.iter().find(|(_, a, b)| (a - w.min(h)).abs() < 3.0 && (b - w.max(h)).abs() < 3.0) {
        Some((name, ..)) if w > h => t!("{name}, turned, {size}", name = tr(name), size),
        Some((name, ..)) => format!("{}, {size}", tr(name)),
        None => size,
    }
}

impl Reader for Paged {
    fn widget(&self) -> gtk::Widget {
        self.all.clone().upcast()
    }

    fn can(&self) -> Can {
        let open = self.book.borrow().is_some();
        Can { find: open && self.more.borrow().text, zoom: open, print: open, save: self.may_change() || self.may_mark() || self.has_fields(), ..Can::default() }
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.undo.clone().upcast(), self.redo.clone().upcast(), self.marks.button.clone().upcast(), self.side_button.clone().upcast(), self.menu.clone().upcast()]
    }

    fn unsaved(&self) -> bool {
        self.change.borrow().is_unsaved() || self.marks.unsaved() || self.is_typing()
    }

    fn save(&self, done: Done) {
        match self.me.get().and_then(Weak::upgrade) {
            Some(me) => me.save_change(None, done),
            None => done(false),
        }
    }

    fn save_to(&self, to: std::path::PathBuf, done: Done) -> Option<Done> {
        // Without a change it is copied as it is.
        let Some(me) = self.me.get().and_then(Weak::upgrade).filter(|_| self.unsaved()) else { return Some(done) };
        me.save_change(Some(to), done);
        None
    }

    fn forget(&self) {
        let change = &mut *self.change.borrow_mut();
        change.forget();
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        vec![self.foot.clone().upcast()]
    }

    fn facts(&self) -> String {
        if let Some(busy) = &*self.busy.borrow() {
            return busy.clone();
        }
        match self.searched.get() {
            Some(done) => t!("Searching: {done} of {count} pages", done, count = self.view.count()),
            None if self.book.borrow().is_none() || self.kind == pages::Kind::Comic => String::new(),
            None => format!("{} %", (self.view.scale() / FULL * 100.0).round()),
        }
    }

    fn zoom(&self, how: Zoom) {
        match how {
            Zoom::In => self.view.zoom_by(1.2),
            Zoom::Out => self.view.zoom_by(1.0 / 1.2),
            Zoom::Reset => self.view.set_fit(if self.kind == pages::Kind::Comic { Fit::Page } else { Fit::Auto }),
        }
        self.refresh();
    }

    fn find(&self, words: &str, step: i32) {
        if *self.words.borrow() == words {
            self.view.next_mark(step);
            return self.tell_found(self.searched.get().is_none() && !words.is_empty());
        }
        self.look_for(words);
    }

    fn print(&self) {
        if let Some(me) = self.me.get().and_then(Weak::upgrade) {
            print::run(&me);
        }
    }

    fn changed(&self) {
        let Some(me) = self.me.get().and_then(Weak::upgrade) else { return };
        // A file that is written in steps says so many times.
        let round = self.opening.get() + 1;
        self.opening.set(round);
        glib::timeout_add_local_once(Duration::from_millis(350), move || _ = glib::spawn_future_local(async move {
            let Some(frame) = me.frame.upgrade().filter(|_| me.opening.get() == round) else { return };
            let path = frame.path();
            let now = gio::spawn_blocking(move || stamp(&path)).await.ok().flatten();
            if me.opening.get() != round || (now.is_some() && now == me.stamp.get()) {
                return;
            }
            let again = glib::clone!(#[weak] me, move || me.open(me.password.borrow().clone(), me.book.borrow().is_none()));
            if !me.unsaved() {
                return again();
            }
            frame.notice("changed", t!("Another program changed this file. If you save, its version goes to the trash."), vec![(t!("Show the new version"), Box::new(move |_: &Rc<Frame>| again()))]);
        }));
    }

    fn leave(&self) {
        self.opening.set(self.opening.get() + 1);
        self.search.set(self.search.get() + 1);
        if self.book.borrow().is_some() && let Some(frame) = self.frame.upgrade() {
            seen::keep(seen::Place { path: frame.path(), ..self.place() });
        }
        self.view.stop();
        self.side.small.stop();
        self.book.take();
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static LAST: RefCell<(Weak<Paged>, Option<std::time::Instant>)> = const { RefCell::new((Weak::new(), None)) };
}

/// For the test script.
#[cfg(debug_assertions)]
pub async fn drive(what: &str) {
    let (me, since) = LAST.with_borrow(|(me, since)| (me.upgrade(), *since));
    let Some(me) = me else { return eprintln!("script: no pages are open") };
    let (verb, rest) = what.split_once(' ').unwrap_or((what, ""));
    let view = &me.view;
    match verb {
        "ready" => {
            let start = std::time::Instant::now();
            while !view.done() && start.elapsed() < Duration::from_secs(20) {
                glib::timeout_future(Duration::from_millis(2)).await;
            }
            println!("ready {:?} after now, {:?} after opening", start.elapsed(), since.map(|s| s.elapsed()).unwrap_or_default());
        }
        "say" => {
            let (pieces, bytes) = view.held();
            println!("page {} of {}, {:.3} pixels to a point, {pieces} pieces of {} MB, {:?} marked, facts {:?}, {}", view.now() + 1, view.count(), view.scale(), bytes >> 20, view.marked(), me.facts(), if view.done() { "sharp" } else { "not sharp yet" });
        }
        "print" => print::start(&me, gtk::PrintOperationAction::Export, Some(rest.as_ref())),
        "extract" if !rest.is_empty() => {
            let (numbers, file) = rest.split_once(' ').expect("NUMBERS FILE");
            let pages = pages::layout::ranges(numbers, view.count()).expect("pages");
            let plan = me.change.borrow().plan(Some(me.change.borrow().leaves(&pages)));
            let file = file.to_owned();
            println!("{:?}", gio::spawn_blocking(move || plan.save(Some(file.as_ref()), &Default::default())).await);
        }
        "pictures" if !rest.is_empty() => {
            let (numbers, folder) = rest.split_once(' ').expect("NUMBERS FOLDER");
            save::save_pictures(&me, pages::layout::ranges(numbers, view.count()).expect("pages"), folder.into()).await;
        }
        // Everything, as with Ctrl+A and Ctrl+C.
        "copy" => {
            view.pick_all();
            view.copy(&view.clipboard());
            glib::timeout_future(Duration::from_millis(1500)).await;
            let text = view.clipboard().read_text_future().await.ok().flatten().unwrap_or_default();
            println!("copied {} characters, {} lines: {:?}", text.chars().count(), text.lines().count(), text.chars().take(60).collect::<String>());
        }
        // At a point, by a factor.
        "zoom" => {
            let at: Vec<f64> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
            view.zoom_at(view.scale() * at[2], (at[0], at[1]));
        }
        // Goes over the whole file by so many pixels a frame.
        "scroll" => {
            let step: f64 = rest.parse().expect("pixels");
            let (mut frames, start) = (vec![], std::time::Instant::now());
            let clock = view.frame_clock().expect("shown");
            let work = Rc::new(Cell::new(None::<std::time::Instant>));
            let spent = Rc::new(Cell::new(Duration::ZERO));
            let begin = clock.connect_before_paint(glib::clone!(#[strong] work, move |_| work.set(Some(std::time::Instant::now()))));
            let end = clock.connect_after_paint(glib::clone!(#[strong] work, #[strong] spent, move |_| if let Some(t) = work.take() { spent.set(t.elapsed()) }));
            let bar = view.vadjustment().expect("in a scroller");
            let mut most = 0;
            while bar.value() < bar.upper() - bar.page_size() - 1.0 && start.elapsed() < Duration::from_secs(25) {
                let t = std::time::Instant::now();
                bar.set_value(bar.value() + step);
                let moved = t.elapsed();
                glib::timeout_future(Duration::from_millis(16)).await;
                frames.push(moved + spent.get());
                most = most.max(view.held().1);
            }
            clock.disconnect(begin);
            clock.disconnect(end);
            frames.sort();
            println!("{} frames to page {}: middle {:?}, 99 of 100 {:?}, slowest {:?}; at most {} MB drawn", frames.len(), view.now() + 1, frames[frames.len() / 2], frames[frames.len() * 99 / 100], frames[frames.len() - 1], most >> 20);
        }
        action => me.actions.activate_action(action, None),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_of_paper() {
        assert_eq!(super::paper([595.3, 841.9]), "A4, 210 × 297 mm");
        assert_eq!(super::paper([792.0, 612.0]), "Letter, turned, 279 × 216 mm");
        assert_eq!(super::paper([100.0, 100.0]), "35 × 35 mm");
    }
}
