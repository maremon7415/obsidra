//! Files opened in Obsidra itself: a window around the reader that knows the kind.
//! A reader is one module with its `KINDS`; the window brings the header, finding, zooming, saving and the way out.

#![allow(dead_code)] // Until the readers of every kind are here.

mod glance;
pub mod pdf;

use crate::pane::{content_type, start_app};
use crate::settings;
use crate::ui;
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::Entry;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Documents,
    Text,
    Pictures,
    Media,
}

/// Which groups open here instead of in another app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Here {
    pub documents: bool,
    pub text: bool,
    pub pictures: bool,
    pub media: bool,
}

impl Default for Here {
    fn default() -> Self {
        Here { documents: true, text: true, pictures: true, media: true }
    }
}

impl Here {
    fn has(&self, group: Group) -> bool {
        match group {
            Group::Documents => self.documents,
            Group::Text => self.text,
            Group::Pictures => self.pictures,
            Group::Media => self.media,
        }
    }
}

/// One kind of file and what shows it. The first that fits wins.
pub struct Kind {
    pub group: Group,
    /// Endings in lower case, or whole names such as "makefile".
    pub ends: &'static [&'static str],
    /// "image/" stands for all pictures; "text/plain" for everything that is plain text underneath.
    pub mimes: &'static [&'static str],
    pub make: fn(&Rc<Frame>, &Arc<Entry>) -> Rc<dyn Reader>,
}

/// Every reader adds its table here.
fn kinds() -> impl Iterator<Item = &'static Kind> {
    let all: [&'static [Kind]; 1] = [pdf::KINDS];
    all.into_iter().flatten()
}

fn kind_of(name: &str, mime: &str) -> Option<&'static Kind> {
    let name = name.to_lowercase();
    let ending = name.rsplit_once('.').map_or("", |(_, e)| e);
    let by_name = |k: &&Kind| k.ends.iter().any(|e| *e == ending || *e == name);
    let by_mime = |k: &&Kind| k.mimes.iter().any(|m| if m.ends_with('/') { mime.starts_with(m) } else { gio::content_type_is_a(mime, m) });
    kinds().find(by_name).or_else(|| kinds().find(by_mime))
}

/// The group a file opens in here, when the user wants that.
pub fn opens(name: &str, mime: &str) -> Option<Group> {
    kind_of(name, mime).map(|k| k.group).filter(|g| settings::get().open_here.has(*g))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zoom {
    In,
    Out,
    /// The size a file opens in.
    Reset,
}

/// What a reader can do now. The window shows the buttons for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Can {
    pub find: bool,
    pub zoom: bool,
    pub save: bool,
    pub print: bool,
    /// Escape belongs to what is typed, so it does not close the window.
    pub type_in: bool,
}

/// Shows one file. It is made on the interface thread, returns at once and loads in the background;
/// `Frame::refresh` tells the window that something it asks here has changed, `Frame::fail` that there is nothing to show.
pub trait Reader {
    fn widget(&self) -> gtk::Widget;
    fn can(&self) -> Can {
        Can::default()
    }
    /// Its own buttons in the header.
    fn tools(&self) -> Vec<gtk::Widget> {
        vec![]
    }
    /// The line at the bottom: "Page 3 of 12".
    fn facts(&self) -> String {
        String::new()
    }
    /// Its own part of the line at the bottom, such as a field for the page.
    fn foot(&self) -> Vec<gtk::Widget> {
        vec![]
    }
    fn zoom(&self, _: Zoom) {}
    /// Goes to the first match for new words, and `step` matches on for the same ones. Answers through `Frame::found`.
    fn find(&self, _words: &str, _step: i32) {}
    fn unsaved(&self) -> bool {
        false
    }
    /// Saves and says whether that worked; it tells the user itself why not.
    fn save(&self, _done: Box<dyn FnOnce(bool)>) {}
    fn print(&self) {}
    /// The file changed on the disk.
    fn changed(&self) {}
    /// The window closes or shows another file: stop work and sound, let go of memory.
    fn leave(&self) {}
}

pub struct Frame {
    pub window: adw::ApplicationWindow,
    entry: RefCell<Arc<Entry>>,
    /// The files that "next" and "previous" lead to.
    beside: Vec<Arc<Entry>>,
    reader: RefCell<Option<Rc<dyn Reader>>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    title: adw::WindowTitle,
    stage: gtk::Stack,
    tools: gtk::Box,
    foot: gtk::Box,
    before: gtk::Button,
    after: gtk::Button,
    find: gtk::ToggleButton,
    save: gtk::Button,
    print: gtk::Button,
    zooms: gtk::Box,
    bar: gtk::SearchBar,
    words: gtk::SearchEntry,
    count: gtk::Label,
    facts: gtk::Label,
    toasts: adw::ToastOverlay,
    /// The user has said to close although something is not saved.
    closing: Cell<bool>,
}

thread_local! {
    static OPEN: RefCell<Vec<Rc<Frame>>> = const { RefCell::new(vec![]) };
}

/// The window opened last. For the test script.
#[cfg(debug_assertions)]
pub fn last() -> Option<Rc<Frame>> {
    OPEN.with_borrow(|all| all.last().cloned())
}

/// Opens a file, or brings its window to the front. `beside` are the files "next" leads to, itself among them.
pub fn open(app: &gtk::Application, entry: Arc<Entry>, beside: Vec<Arc<Entry>>) {
    if let Some(open) = OPEN.with_borrow(|all| all.iter().find(|f| f.entry.borrow().path() == entry.path()).cloned()) {
        return open.window.present();
    }
    let frame = Frame::new(app, entry.clone(), beside);
    OPEN.with_borrow_mut(|all| all.push(frame.clone()));
    frame.show(entry);
    frame.window.present();
}

impl Frame {
    fn new(app: &gtk::Application, entry: Arc<Entry>, beside: Vec<Arc<Entry>>) -> Rc<Self> {
        let button = |icon: &str, name: &str, action: &str| {
            let button = ui::icon_button(icon, name);
            button.set_action_name(Some(action));
            button
        };
        let find = gtk::ToggleButton::builder().icon_name("edit-find-symbolic").tooltip_text("Find (Ctrl+F)").css_classes(["flat"]).valign(gtk::Align::Center).build();
        find.update_property(&[gtk::accessible::Property::Label("Find")]);
        let count = gtk::Label::builder().css_classes(["soft", "caption"]).build();
        let words = gtk::SearchEntry::builder().placeholder_text("Find in this file").width_request(280).build();
        let frame = Rc::new(Frame {
            window: adw::ApplicationWindow::builder().application(app).default_width(980).default_height(760).width_request(360).height_request(300).build(),
            entry: RefCell::new(entry),
            beside,
            reader: RefCell::default(),
            monitor: RefCell::default(),
            title: adw::WindowTitle::new("", ""),
            stage: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).hexpand(true).vexpand(true).build(),
            tools: gtk::Box::builder().spacing(2).build(),
            foot: gtk::Box::builder().spacing(8).build(),
            before: button("go-previous-symbolic", "Previous file (Alt+Left)", "view.before"),
            after: button("go-next-symbolic", "Next file (Alt+Right)", "view.after"),
            find,
            save: button("document-save-symbolic", "Save (Ctrl+S)", "view.save"),
            print: button("document-print-symbolic", "Print (Ctrl+P)", "view.print"),
            zooms: gtk::Box::builder().spacing(2).build(),
            bar: gtk::SearchBar::builder().build(),
            words,
            count,
            facts: gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).xalign(0.0).hexpand(true).css_classes(["soft", "caption"]).build(),
            toasts: adw::ToastOverlay::new(),
            closing: Cell::new(false),
        });
        // Not through the builder: that would take away the classes the window has from GTK.
        frame.window.add_css_class("viewer-window");
        frame.build(&button);
        frame.connect();
        frame
    }

    fn build(&self, button: &dyn Fn(&str, &str, &str) -> gtk::Button) {
        let header = adw::HeaderBar::builder().title_widget(&self.title).build();
        if self.beside.len() > 1 {
            header.pack_start(&self.before);
            header.pack_start(&self.after);
        }
        header.pack_end(&button("document-open-symbolic", "Open in another app (Ctrl+O)", "view.outside"));
        header.pack_end(&self.print);
        header.pack_end(&self.find);
        header.pack_end(&self.save);
        header.pack_end(&self.tools);

        let line = gtk::Box::builder().spacing(6).build();
        line.append(&self.words);
        line.append(&button("go-up-symbolic", "Previous match (Shift+Enter)", "view.match-before"));
        line.append(&button("go-down-symbolic", "Next match (Enter)", "view.match-after"));
        line.append(&self.count);
        self.bar.set_child(Some(&line));
        self.bar.connect_entry(&self.words);

        self.zooms.append(&button("zoom-out-symbolic", "Smaller (Ctrl+-)", "view.zoom-out"));
        self.zooms.append(&button("zoom-original-symbolic", "Original size (Ctrl+0)", "view.zoom-reset"));
        self.zooms.append(&button("zoom-in-symbolic", "Larger (Ctrl++)", "view.zoom-in"));
        let foot = gtk::Box::builder().spacing(8).css_classes(["viewer-foot"]).build();
        foot.append(&self.facts);
        foot.append(&self.foot);
        foot.append(&self.zooms);

        let slab = gtk::Box::builder().orientation(gtk::Orientation::Vertical).overflow(gtk::Overflow::Hidden).css_classes(["slab"]).build();
        slab.append(&self.bar);
        slab.append(&self.stage);
        let page = adw::ToolbarView::builder().content(&slab).build();
        page.add_top_bar(&header);
        page.add_bottom_bar(&foot);
        self.toasts.set_child(Some(&page));
        self.window.set_content(Some(&self.toasts));
    }

    fn connect(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        let keys = gtk::ShortcutController::new();
        keys.set_scope(gtk::ShortcutScope::Global);
        let add = |name: &str, key: &str, run: fn(&Rc<Frame>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[weak(rename_to = frame)] self, move |_, _| run(&frame)));
            actions.add_action(&action);
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(gtk::NamedAction::new(&format!("view.{name}")))));
        };
        add("before", "<Alt>Left", |f| f.step(-1));
        add("after", "<Alt>Right", |f| f.step(1));
        add("find", "<Ctrl>f", |f| if f.can().find { f.find.set_active(true); _ = f.words.grab_focus(); });
        add("match-before", "<Shift>F3", |f| f.look(-1));
        add("match-after", "F3", |f| f.look(1));
        add("zoom-in", "<Ctrl>plus|<Ctrl>equal|<Ctrl>KP_Add", |f| f.zoom(Zoom::In));
        add("zoom-out", "<Ctrl>minus|<Ctrl>KP_Subtract", |f| f.zoom(Zoom::Out));
        add("zoom-reset", "<Ctrl>0|<Ctrl>KP_0", |f| f.zoom(Zoom::Reset));
        add("save", "<Ctrl>s", |f| if let Some(r) = f.reader().filter(|r| r.can().save) { r.save(Box::new(|_| {})) });
        add("print", "<Ctrl>p", |f| if let Some(r) = f.reader().filter(|r| r.can().print) { r.print() });
        add("outside", "<Ctrl>o", Frame::outside);
        add("fullscreen", "F11", |f| f.window.set_fullscreened(!f.window.is_fullscreen()));
        add("close", "<Ctrl>w", |f| f.window.close());
        self.window.insert_action_group("view", Some(&actions));
        self.window.add_controller(keys);

        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed(glib::clone!(#[weak(rename_to = frame)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            if key != gdk::Key::Escape || frame.can().type_in {
                return glib::Propagation::Proceed;
            }
            if frame.window.is_fullscreen() { frame.window.set_fullscreened(false) } else { frame.window.close() }
            glib::Propagation::Stop
        }));
        self.window.add_controller(escape);

        self.find.bind_property("active", &self.bar, "search-mode-enabled").bidirectional().build();
        self.words.connect_search_changed(glib::clone!(#[weak(rename_to = frame)] self, move |_| frame.look(0)));
        self.words.connect_activate(glib::clone!(#[weak(rename_to = frame)] self, move |_| frame.look(1)));
        self.bar.connect_search_mode_enabled_notify(glib::clone!(#[weak(rename_to = frame)] self, move |bar| if !bar.is_search_mode() {
            frame.words.set_text("");
            if let Some(reader) = frame.reader() {
                reader.widget().grab_focus();
            }
        }));
        self.window.connect_close_request(glib::clone!(#[weak(rename_to = frame)] self, #[upgrade_or] glib::Propagation::Proceed, move |_| {
            if !frame.closing.get() && frame.reader().is_some_and(|r| r.unsaved()) {
                frame.ask_to_leave(|f| {
                    f.closing.set(true);
                    f.window.close();
                });
                return glib::Propagation::Stop;
            }
            frame.drop_reader();
            OPEN.with_borrow_mut(|all| all.retain(|f| !Rc::ptr_eq(f, &frame)));
            glib::Propagation::Proceed
        }));
    }

    fn reader(&self) -> Option<Rc<dyn Reader>> {
        self.reader.borrow().clone()
    }

    fn can(&self) -> Can {
        self.reader().map(|r| r.can()).unwrap_or_default()
    }

    fn drop_reader(&self) {
        self.monitor.take();
        if let Some(old) = self.reader.take() {
            old.leave();
        }
        for part in [&self.tools, &self.foot] {
            while let Some(tool) = part.first_child() {
                part.remove(&tool);
            }
        }
        while let Some(page) = self.stage.first_child() {
            self.stage.remove(&page);
        }
    }

    fn show(self: &Rc<Self>, entry: Arc<Entry>) {
        self.drop_reader();
        self.bar.set_search_mode(false);
        self.entry.replace(entry.clone());
        self.title.set_title(&entry.display_name());
        self.title.set_subtitle(&crate::places::short(&entry.dir));
        self.window.set_title(Some(&entry.display_name()));
        let at = self.at();
        self.before.set_sensitive(at.is_some_and(|at| at > 0));
        self.after.set_sensitive(at.is_some_and(|at| at + 1 < self.beside.len()));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let mime = content_type(entry.path()).await;
            // Another file was asked for in the meantime.
            if *frame.entry.borrow() != entry {
                return;
            }
            let make = kind_of(&entry.display_name(), &mime).map_or(glance::make as fn(&Rc<Frame>, &Arc<Entry>) -> _, |k| k.make);
            let reader = make(&frame, &entry);
            let widget = reader.widget();
            frame.stage.add_child(&widget);
            frame.stage.set_visible_child(&widget);
            reader.tools().iter().for_each(|t| frame.tools.append(t));
            reader.foot().iter().for_each(|t| frame.foot.append(t));
            frame.reader.replace(Some(reader));
            frame.refresh();
            frame.watch(&entry);
            widget.grab_focus();
        }));
    }

    fn watch(self: &Rc<Self>, entry: &Entry) {
        let Ok(monitor) = gio::File::for_path(entry.path()).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else { return };
        monitor.connect_changed(glib::clone!(#[weak(rename_to = frame)] self, move |_, _, _, event| {
            if matches!(event, gio::FileMonitorEvent::ChangesDoneHint | gio::FileMonitorEvent::MovedIn | gio::FileMonitorEvent::Renamed)
                && let Some(reader) = frame.reader()
            {
                reader.changed();
            }
        }));
        self.monitor.replace(Some(monitor));
    }

    fn at(&self) -> Option<usize> {
        self.beside.iter().position(|e| *e == *self.entry.borrow())
    }

    fn step(self: &Rc<Self>, by: isize) {
        let Some(next) = self.at().and_then(|at| at.checked_add_signed(by)).and_then(|at| self.beside.get(at)).cloned() else { return };
        if self.reader().is_some_and(|r| r.unsaved()) {
            self.ask_to_leave(move |f| f.show(next));
        } else {
            self.show(next);
        }
    }

    fn zoom(&self, how: Zoom) {
        if let Some(reader) = self.reader().filter(|r| r.can().zoom) {
            reader.zoom(how);
        }
    }

    fn look(&self, step: i32) {
        if let Some(reader) = self.reader() {
            let words = self.words.text();
            if words.is_empty() {
                self.count.set_label("");
            }
            reader.find(&words, step);
        }
    }

    fn ask_to_leave(self: &Rc<Self>, then: impl FnOnce(&Rc<Frame>) + 'static) {
        let heading = format!("Save the changes to “{}”?", self.entry.borrow().display_name());
        let dialog = adw::AlertDialog::new(Some(&heading), Some("What you changed is lost if you don’t save it."));
        dialog.add_responses(&[("cancel", "Cancel"), ("drop", "Don’t save"), ("save", "Save")]);
        dialog.set_response_appearance("drop", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        dialog.choose(Some(&self.window), gio::Cancellable::NONE, glib::clone!(#[weak(rename_to = frame)] self, move |answer| match answer.as_str() {
            "drop" => then(&frame),
            "save" => if let Some(reader) = frame.reader() {
                reader.save(Box::new(move |done| if done { then(&frame) }));
            },
            _ => {}
        }));
    }

    /// Hands the file to the app that would open it without us.
    fn outside(self: &Rc<Self>) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let path = frame.entry.borrow().path();
            let mime = content_type(path.clone()).await;
            let ours = |app: &gio::AppInfo| app.id().is_some_and(|id| id.starts_with(crate::APP_ID));
            let Some(app) = gio::AppInfo::default_for_type(&mime, false).into_iter().chain(gio::AppInfo::recommended_for_type(&mime)).find(|a| !ours(a)) else {
                return frame.toast("No other app is installed for this kind of file");
            };
            if let Err(why) = start_app(&frame.window, &app, vec![path]).await {
                frame.toast(&why);
            }
        }));
    }

    // ---- for readers

    pub fn path(&self) -> PathBuf {
        self.entry.borrow().path()
    }

    /// Something the window asks its reader about has changed.
    pub fn refresh(&self) {
        let Some(reader) = self.reader() else { return };
        let can = reader.can();
        self.find.set_visible(can.find);
        self.save.set_visible(can.save);
        self.save.set_sensitive(reader.unsaved());
        self.print.set_visible(can.print);
        self.zooms.set_visible(can.zoom);
        self.facts.set_label(&reader.facts());
        let name = self.entry.borrow().display_name().into_owned();
        self.title.set_title(&if reader.unsaved() { format!("• {name}") } else { name });
    }

    /// Which match is on the screen, counted from 1, and how many there are.
    pub fn found(&self, now: usize, all: usize) {
        self.count.set_label(&match (self.words.text().is_empty(), all) {
            (true, _) => String::new(),
            (_, 0) => "Nothing found".into(),
            _ => format!("{now} of {all}"),
        });
    }

    /// Puts a message in place of the file.
    pub fn fail(&self, title: &str, why: &str) {
        let page = adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title(title).description(glib::markup_escape_text(why)).build();
        let other = gtk::Button::builder().label("Open in another app").action_name("view.outside").halign(gtk::Align::Center).css_classes(["pill"]).build();
        page.set_child(Some(&other));
        self.stage.add_child(&page);
        self.stage.set_visible_child(&page);
    }

    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        self.toasts.add_toast(toast);
    }
}
