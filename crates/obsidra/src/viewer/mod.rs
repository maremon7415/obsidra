//! Files opened in Obsidra itself: a window around the reader that knows the kind.
//! A reader is one module with its `KINDS`; the window brings the header, finding, zooming, saving and the way out.

mod commands;
mod glance;
pub mod kinds;
pub mod media;
pub mod office;
pub mod pdf;
pub mod picture;
mod print;
mod small;
pub mod syntax;
pub mod text;

use obsidra_core::t;
use crate::pane::content_type;
use crate::settings;
use crate::{ui, watch};
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use obsidra_core::Entry;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    #[allow(dead_code)] // For the readers of documents.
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
    /// Content types that open here, or in another app, whatever the group says.
    pub inside: Vec<String>,
    pub outside: Vec<String>,
}

impl Default for Here {
    fn default() -> Self {
        Here { documents: true, text: true, pictures: true, media: true, inside: vec![], outside: vec![] }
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

/// Keys go to the reader, whatever boxes it is wrapped in. A scrolled window would keep the focus for itself.
pub fn focus_in(widget: &gtk::Widget) -> bool {
    let own = widget.is_focusable() && !widget.is::<gtk::ScrolledWindow>() && widget.grab_focus();
    own || std::iter::successors(widget.first_child(), |w| w.next_sibling()).any(|w| w.is_visible() && focus_in(&w))
}

/// What a notice offers to do.
pub type Button<'a> = (&'a str, Box<dyn Fn(&Rc<Frame>)>);

/// One kind of file and what shows it. The first that fits wins.
pub struct Kind {
    pub group: Group,
    /// Endings in lower case, or whole names such as "makefile".
    pub ends: &'static [&'static str],
    /// "image/" stands for all pictures; "text/plain" for everything that is plain text underneath,
    /// and "=" for this type alone.
    pub mimes: &'static [&'static str],
    pub make: fn(&Rc<Frame>, &Arc<Entry>) -> Rc<dyn Reader>,
}

/// Every reader adds its table here. Text comes last: by type it takes everything that is plain text underneath.
fn kinds() -> impl Iterator<Item = &'static Kind> {
    let all: [&'static [Kind]; 7] = [pdf::KINDS, picture::KINDS, media::KINDS, kinds::KINDS, kinds::FONTS, office::KINDS, text::KINDS];
    all.into_iter().flatten()
}

fn kind_of(name: &str, mime: &str) -> Option<&'static Kind> {
    let name = name.to_lowercase();
    let ending = if obsidra_core::kinds::package::is_arch(&name) { "pkg.tar" } else { name.rsplit_once('.').map_or("", |(_, e)| e) };
    if obsidra_core::text::log::is_log(&name) {
        return text::KINDS.first();
    }
    let by_name = |k: &&Kind| k.ends.iter().any(|e| *e == ending || *e == name);
    let by_mime = |k: &&Kind| k.mimes.iter().any(|m| if let Some(only) = m.strip_prefix('=') { mime == only } else if m.ends_with('/') { mime.starts_with(m) } else { gio::content_type_is_a(mime, m) });
    kinds().find(by_name).or_else(|| kinds().find(by_mime))
}

/// The group a file opens in here, when the user wants that.
pub fn opens(name: &str, mime: &str) -> Option<Group> {
    let settings = settings::get();
    let here = &settings.open_here;
    let said = |list: &[String]| list.iter().any(|m| m == mime);
    kind_of(name, mime).map(|k| k.group).filter(|g| !said(&here.outside) && (here.has(*g) || said(&here.inside)))
}

/// The same for many files: those with the same ending are asked about once.
pub fn opens_each() -> impl FnMut(&Entry) -> Option<Group> {
    let mut known = std::collections::HashMap::new();
    move |e| {
        let (name, mime) = (e.display_name(), crate::icons::mime(e));
        // What has no ending goes by its whole name, and some packages by two of them.
        let ending = if obsidra_core::kinds::package::is_arch(&name.to_lowercase()) { "pkg.tar" } else { name.rsplit_once('.').map_or(&*name, |(_, e)| e) };
        *known.entry((ending.to_lowercase(), mime)).or_insert_with_key(|(_, mime)| opens(&name, mime))
    }
}

/// Whether there is a reader for it, whatever the user chose.
pub fn knows(name: &str, mime: &str) -> bool {
    kind_of(name, mime).is_some()
}

/// Whether this is Obsidra, which the lists of apps name themselves.
pub fn ours(app: &gio::AppInfo) -> bool {
    app.id().is_some_and(|id| id.starts_with(crate::APP_ID))
}

/// From now on files of this type open here, or in the app.
pub fn always(mime: &str, app: Option<&gio::AppInfo>) -> Result<(), glib::Error> {
    if let Some(app) = app {
        app.set_as_default_for_type(mime)?;
        crate::apps::forget();
    }
    settings::update(|s| {
        let here = &mut s.open_here;
        here.inside.retain(|m| m != mime);
        here.outside.retain(|m| m != mime);
        if app.is_some() { &mut here.outside } else { &mut here.inside }.push(mime.to_owned());
    });
    Ok(())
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

/// What to look for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct How {
    pub words: String,
    pub case: bool,
    pub whole: bool,
    pub regex: bool,
}

/// In which form a file is on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Way {
    /// As what it is.
    #[default]
    Usual,
    Text,
    Bytes,
}

pub type Done = Box<dyn FnOnce(bool)>;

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
    fn way(&self) -> Way {
        Way::Usual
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
    /// Knows upper and lower case, whole words, regular expressions, and how to replace what it found.
    fn finds_more(&self) -> bool {
        false
    }
    fn find_as(&self, how: &How, step: i32) {
        self.find(&how.words, step);
    }
    fn replace(&self, _: &How, _with: &str, _all: bool) {}
    /// What is selected, to look for it.
    fn picked(&self) -> Option<String> {
        None
    }
    /// Entries for the window's menu, and the actions behind them, which are called "read.…".
    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        None
    }
    /// Saves what is on the screen under another name. A reader that can't change anything hands `done` back,
    /// and the window copies the file.
    fn save_to(&self, _: PathBuf, done: Done) -> Option<Done> {
        Some(done)
    }
    /// The name "Save as" begins with, when that is not the name of the file.
    fn copy_name(&self) -> Option<std::ffi::OsString> {
        None
    }
    fn unsaved(&self) -> bool {
        false
    }
    /// Saves and says whether that worked; it tells the user itself why not.
    fn save(&self, _done: Done) {}
    fn print(&self) {}
    /// The file changed on the disk.
    fn changed(&self) {}
    /// It was deleted or moved away.
    fn gone(&self) {}
    /// Goes on with this file in the same page. False when it needs a page of its own.
    fn go_on(&self, _: &Arc<Entry>) -> bool {
        false
    }
    /// The file has a new name, and what is not saved belongs to that one now.
    fn renamed(&self, _old: &Path) {}
    /// Goes on by so many letters, contacts or tables: the arrow keys of the quick look.
    fn turn(&self, _by: i32) {}
    /// Whether it says itself what its window is like.
    fn dresses(&self) -> bool {
        false
    }
    /// Files were dropped on it. False when they are none of its business, and open in windows of their own.
    fn takes(&self, _: &[PathBuf]) -> bool {
        false
    }
    /// The files around this one changed.
    fn neighbours(&self) {}
    /// The user does not want the changes: no copy of them is kept.
    fn forget(&self) {}
    /// The window closes or shows another file: stop work and sound, let go of memory.
    fn leave(&self) {}
}

pub struct Frame {
    pub window: adw::ApplicationWindow,
    entry: RefCell<Arc<Entry>>,
    mime: RefCell<glib::GString>,
    /// The files that "next" and "previous" lead to.
    beside: RefCell<Vec<Arc<Entry>>>,
    /// Where the file was among them, for when it is gone.
    place: Cell<usize>,
    /// New files of the folder join them.
    grows: bool,
    reader: RefCell<Option<Rc<dyn Reader>>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    folder: RefCell<Option<gio::FileMonitor>>,
    /// Told more than once within a moment.
    looking: Cell<bool>,
    listing: Cell<bool>,
    title: adw::WindowTitle,
    header: adw::HeaderBar,
    dress: Cell<small::Dress>,
    /// The size a small window was given by us.
    asked: Cell<(i32, i32)>,
    /// The height it has beyond that for the list below its player.
    below: Cell<i32>,
    page: adw::ToolbarView,
    slab: gtk::Box,
    stage: gtk::Stack,
    notices: gtk::Box,
    tools: gtk::Box,
    foot: gtk::Box,
    before: gtk::Button,
    after: gtk::Button,
    find: gtk::ToggleButton,
    save: gtk::Button,
    print: gtk::Button,
    menu: gtk::MenuButton,
    zooms: gtk::Box,
    bar: gtk::SearchBar,
    words: gtk::SearchEntry,
    count: gtk::Label,
    /// Case, whole words, regular expression.
    ways: [gtk::ToggleButton; 3],
    replacing: gtk::Revealer,
    replace: gtk::ToggleButton,
    with: gtk::Entry,
    facts: gtk::Label,
    toasts: adw::ToastOverlay,
    toast: glib::WeakRef<adw::Toast>,
    /// The user has said to close although something is not saved.
    closing: Cell<bool>,
    /// What keeps the screen on, or 0.
    awake: Cell<u32>,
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
    open_some(app, entry, beside, true);
}

/// The same for files that were picked one by one: others of their folder do not belong to them.
pub fn open_some(app: &gtk::Application, entry: Arc<Entry>, beside: Vec<Arc<Entry>>, grows: bool) {
    if let Some(open) = OPEN.with_borrow(|all| all.iter().find(|f| f.entry.borrow().path() == entry.path()).cloned()) {
        return open.window.present();
    }
    let mime = crate::icons::mime(&entry);
    let song = mime.starts_with("audio/");
    // Two songs at once are no use to anyone.
    if song && let Some(open) = OPEN.with_borrow(|all| all.iter().find(|f| f.dress.get() == small::Dress::Song).cloned()) {
        open.beside.replace(beside);
        open.folder.take();
        open.go(entry);
        open.follow_folder();
        return open.window.present();
    }
    let frame = Frame::new(app, entry.clone(), beside, grows);
    if kind_of(&entry.display_name(), &mime).is_some_and(|k| k.group == Group::Media) {
        // So that the window has its own size from the first moment.
        let film = obsidra_core::meta::known(&entry, obsidra_core::meta::Need::NOTHING).and_then(|m| m.pixels).map(|(w, h)| (w as i32, h as i32));
        frame.window.set_maximized(false);
        frame.dress(if song { small::Dress::Song } else { small::Dress::Film }, film);
    }
    OPEN.with_borrow_mut(|all| all.push(frame.clone()));
    frame.show(entry);
    frame.window.present();
}

/// Opens files by their paths, for other apps and the command line. What is no file opens in the file manager.
pub fn open_paths(app: &adw::Application, paths: Vec<PathBuf>) {
    let app = app.clone();
    // Without a window the app would end before the first step below is run.
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        for path in paths {
            let looked = path.clone();
            match gio::spawn_blocking(move || obsidra_core::list::entry_for(&looked)).await.ok().flatten() {
                Some(entry) if entry.kind == obsidra_core::Kind::File && !entry.broken => open(app.upcast_ref(), Arc::new(entry), vec![]),
                _ => crate::show(&app, vec![path], false),
            }
        }
    });
}

/// Asks about everything that is not saved. False when the app must not quit.
pub async fn may_quit() -> bool {
    for frame in OPEN.with_borrow(Clone::clone) {
        if frame.reader().is_some_and(|r| r.unsaved()) {
            frame.window.present();
            let (tell, told) = async_channel::bounded(1);
            frame.ask_to_leave(move |_| _ = tell.try_send(()));
            // Cancelled: the dialog drops the sender.
            if told.recv().await.is_err() {
                return false;
            }
        }
    }
    for frame in OPEN.take() {
        frame.drop_reader();
    }
    true
}

/// The window of a file that is open here, to ask or tell something about it.
pub fn window_of(path: &Path) -> Option<gtk::Window> {
    OPEN.with_borrow(|all| all.iter().find(|f| f.entry.borrow().path() == path).map(|f| f.window.clone().upcast()))
}

/// Tells something in the window it is about, a file manager's or a file's.
pub fn tell(window: &gtk::Window, text: &str) {
    if let Some(window) = window.downcast_ref::<crate::window::Window>() {
        window.toast(text);
    } else if let Some(frame) = OPEN.with_borrow(|all| all.iter().find(|f| f.window.upcast_ref::<gtk::Window>() == window).cloned()) {
        frame.toast(text);
    }
}

fn group_of(entry: &Entry) -> Option<Group> {
    let mime = gio::content_type_guess(Some(&entry.name), None::<&[u8]>).0;
    kind_of(&entry.display_name(), &mime).map(|k| k.group)
}

impl Frame {
    fn new(app: &gtk::Application, entry: Arc<Entry>, beside: Vec<Arc<Entry>>, grows: bool) -> Rc<Self> {
        let button = |icon: &str, name: &str, action: &str| {
            let button = ui::icon_button(icon, name);
            button.set_action_name(Some(action));
            button
        };
        let toggle = |label: &str, name: &str| {
            let button = gtk::ToggleButton::builder().label(label).tooltip_text(name).css_classes(["flat", "find-way"]).valign(gtk::Align::Center).focus_on_click(false).build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            button
        };
        let find = gtk::ToggleButton::builder().icon_name("edit-find-symbolic").tooltip_text(t!("Find (Ctrl+F)")).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).build();
        find.update_property(&[gtk::accessible::Property::Label(t!("Find"))]);
        let replace = gtk::ToggleButton::builder().icon_name("edit-find-replace-symbolic").tooltip_text(t!("Replace (Ctrl+H)")).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).build();
        replace.update_property(&[gtk::accessible::Property::Label(t!("Replace"))]);
        let menu = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t!("More (F10)")).primary(true).css_classes(["flat"]).valign(gtk::Align::Center).build();
        menu.update_property(&[gtk::accessible::Property::Label(t!("More"))]);
        let look = settings::get();
        let (wide, high) = look.viewer_size;
        let frame = Rc::new(Frame {
            window: adw::ApplicationWindow::builder().application(app).default_width(wide).default_height(high).maximized(look.viewer_maximized).width_request(360).height_request(300).icon_name(crate::APP_ID).build(),
            entry: RefCell::new(entry),
            mime: RefCell::default(),
            beside: RefCell::new(beside),
            place: Cell::default(),
            grows,
            reader: RefCell::default(),
            monitor: RefCell::default(),
            folder: RefCell::default(),
            looking: Cell::default(),
            listing: Cell::default(),
            title: adw::WindowTitle::new("", ""),
            header: adw::HeaderBar::new(),
            dress: Cell::default(),
            asked: Cell::default(),
            below: Cell::default(),
            page: adw::ToolbarView::new(),
            slab: gtk::Box::builder().orientation(gtk::Orientation::Vertical).overflow(gtk::Overflow::Hidden).css_classes(["slab"]).build(),
            stage: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).hexpand(true).vexpand(true).build(),
            notices: gtk::Box::builder().orientation(gtk::Orientation::Vertical).build(),
            tools: gtk::Box::builder().spacing(2).build(),
            foot: gtk::Box::builder().spacing(8).build(),
            before: button("go-previous-symbolic", t!("Previous file (Alt+Left)"), "view.before"),
            after: button("go-next-symbolic", t!("Next file (Alt+Right)"), "view.after"),
            find,
            save: button("document-save-symbolic", t!("Save (Ctrl+S)"), "view.save"),
            print: button("document-print-symbolic", t!("Print (Ctrl+P)"), "view.print"),
            menu,
            zooms: gtk::Box::builder().spacing(2).build(),
            bar: gtk::SearchBar::builder().build(),
            words: gtk::SearchEntry::builder().placeholder_text(t!("Find in this file")).hexpand(true).search_delay(120).build(),
            count: gtk::Label::builder().css_classes(["soft", "caption"]).width_chars(12).xalign(0.0).build(),
            ways: [toggle("Aa", t!("Upper and lower case matter")), toggle("“W”", t!("Whole words only")), toggle(".*", t!("Regular expression"))],
            replacing: gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideDown).transition_duration(150).build(),
            replace,
            with: gtk::Entry::builder().placeholder_text(t!("Replace with")).hexpand(true).build(),
            facts: gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).xalign(0.0).hexpand(true).css_classes(["soft", "caption"]).build(),
            toasts: adw::ToastOverlay::new(),
            toast: glib::WeakRef::new(),
            closing: Cell::new(false),
            awake: Cell::default(),
        });
        // Not through the builder: that would take away the classes the window has from GTK.
        frame.window.add_css_class("viewer-window");
        frame.build(&button);
        frame.connect();
        frame
    }

    fn build(&self, button: &dyn Fn(&str, &str, &str) -> gtk::Button) {
        let header = &self.header;
        header.set_title_widget(Some(&self.title));
        header.pack_start(&self.before);
        header.pack_start(&self.after);
        header.pack_end(&self.menu);
        let tools = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
        tools.append(&self.tools);
        tools.append(&self.save);
        tools.append(&self.find);
        tools.append(&self.print);
        header.pack_end(&tools);
        // In a narrow window they have a line of their own, or the window's buttons would be pushed out.
        let second_line = adw::Bin::builder().css_classes(["viewer-tools"]).visible(false).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 600px").expect("a valid condition"));
        narrow.connect_apply(glib::clone!(#[weak] header, #[weak] tools, #[weak] second_line, move |_| {
            header.remove(&tools);
            second_line.set_child(Some(&tools));
            second_line.set_visible(true);
        }));
        narrow.connect_unapply(glib::clone!(#[weak] header, #[weak] tools, #[weak] second_line, move |_| {
            second_line.set_visible(false);
            second_line.set_child(None::<&gtk::Widget>);
            header.pack_end(&tools);
        }));
        self.window.add_breakpoint(narrow);

        let line = gtk::Box::builder().spacing(4).build();
        line.append(&self.words);
        self.ways.iter().for_each(|w| line.append(w));
        line.append(&button("go-up-symbolic", t!("Previous match (Shift+Enter)"), "view.match-before"));
        line.append(&button("go-down-symbolic", t!("Next match (Enter)"), "view.match-after"));
        line.append(&self.replace);
        line.append(&self.count);
        let second = gtk::Box::builder().spacing(4).css_classes(["find-replace"]).build();
        second.append(&self.with);
        for (label, action) in [(t!("Replace"), "view.replace-one"), (t!("Replace all"), "view.replace-all")] {
            second.append(&gtk::Button::builder().label(label).action_name(action).build());
        }
        self.replacing.set_child(Some(&second));
        self.replace.bind_property("active", &self.replacing, "reveal-child").build();
        let both = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        both.append(&line);
        both.append(&self.replacing);
        self.bar.set_child(Some(&adw::Clamp::builder().maximum_size(640).child(&both).build()));
        self.bar.connect_entry(&self.words);

        self.zooms.append(&button("zoom-out-symbolic", t!("Smaller (Ctrl+-)"), "view.zoom-out"));
        self.zooms.append(&button("zoom-original-symbolic", t!("Original size (Ctrl+0)"), "view.zoom-reset"));
        self.zooms.append(&button("zoom-in-symbolic", t!("Larger (Ctrl++)"), "view.zoom-in"));
        let foot = gtk::Box::builder().spacing(8).css_classes(["viewer-foot"]).build();
        foot.append(&self.facts);
        foot.append(&self.foot);
        foot.append(&self.zooms);

        self.slab.append(&self.bar);
        self.slab.append(&self.notices);
        self.slab.append(&self.stage);
        self.page.set_content(Some(&self.slab));
        self.page.add_top_bar(header);
        self.page.add_top_bar(&second_line);
        self.page.add_bottom_bar(&foot);
        self.toasts.set_child(Some(&self.page));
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
            if !key.is_empty() {
                keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(gtk::NamedAction::new(&format!("view.{name}")))));
            }
        };
        add("before", "<Alt>Left", |f| f.step(-1));
        add("after", "<Alt>Right", |f| f.step(1));
        add("find", "<Ctrl>f", |f| f.look_for(false));
        add("replace", "<Ctrl>h", |f| f.look_for(true));
        add("match-before", "<Shift>F3|<Ctrl><Shift>g", |f| f.look(-1));
        add("match-after", "F3", |f| f.look(1));
        add("replace-one", "", |f| f.put(false));
        add("replace-all", "", |f| f.put(true));
        add("zoom-in", "<Ctrl>plus|<Ctrl>equal|<Ctrl>KP_Add", |f| f.zoom(Zoom::In));
        add("zoom-out", "<Ctrl>minus|<Ctrl>KP_Subtract", |f| f.zoom(Zoom::Out));
        add("zoom-reset", "<Ctrl>0|<Ctrl>KP_0", |f| f.zoom(Zoom::Reset));
        add("save", "<Ctrl>s", |f| if let Some(r) = f.reader().filter(|r| r.can().save || r.unsaved()) { r.save(Box::new(|_| {})) });
        add("print", "<Ctrl>p", |f| if let Some(r) = f.reader().filter(|r| r.can().print) { r.print() });
        add("fullscreen", "F11", |f| f.window.set_fullscreened(!f.window.is_fullscreen()));
        add("close", "<Ctrl>w", |f| f.window.close());
        self.window.insert_action_group("view", Some(&actions));
        self.window.add_controller(keys);
        self.connect_commands(&actions);

        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed(glib::clone!(#[weak(rename_to = frame)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if frame.window.is_fullscreen() {
                frame.window.set_fullscreened(false);
            } else if frame.can().type_in {
                return glib::Propagation::Proceed;
            } else {
                frame.window.close();
            }
            glib::Propagation::Stop
        }));
        self.window.add_controller(escape);
        self.connect_fullscreen();

        // A file that is dropped opens, also over the editor, which would write its name into the text.
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.set_propagation_phase(gtk::PropagationPhase::Capture);
        drop.connect_drop(glib::clone!(#[weak(rename_to = frame)] self, #[upgrade_or] false, move |_, value, _, _| {
            let paths: Vec<PathBuf> = value.get::<gdk::FileList>().map(|l| l.files().iter().filter_map(|f| f.path()).collect()).unwrap_or_default();
            if frame.reader().is_some_and(|r| r.takes(&paths)) {
                return true;
            }
            let app = frame.window.application().and_downcast::<adw::Application>();
            app.map(|app| open_paths(&app, paths)).is_some()
        }));
        self.window.add_controller(drop);

        self.find.bind_property("active", &self.bar, "search-mode-enabled").bidirectional().build();
        self.words.connect_search_changed(glib::clone!(#[weak(rename_to = frame)] self, move |_| frame.look(0)));
        self.words.connect_activate(glib::clone!(#[weak(rename_to = frame)] self, move |_| frame.look(1)));
        let back = gtk::EventControllerKey::new();
        back.set_propagation_phase(gtk::PropagationPhase::Capture);
        back.connect_key_pressed(glib::clone!(#[weak(rename_to = frame)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && mods.contains(gdk::ModifierType::SHIFT_MASK) {
                frame.look(-1);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }));
        self.words.add_controller(back);
        self.with.connect_activate(glib::clone!(#[weak(rename_to = frame)] self, move |_| frame.put(false)));
        for way in &self.ways {
            way.connect_toggled(glib::clone!(#[weak(rename_to = frame)] self, move |_| frame.look(0)));
        }
        self.bar.connect_search_mode_enabled_notify(glib::clone!(#[weak(rename_to = frame)] self, move |bar| if !bar.is_search_mode() {
            frame.words.set_text("");
            frame.replace.set_active(false);
            if let Some(reader) = frame.reader() {
                reader.find_as(&How::default(), 0);
                focus_in(&reader.widget());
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
            frame.keep_size();
            frame.drop_reader();
            frame.folder.take();
            OPEN.with_borrow_mut(|all| all.retain(|f| !Rc::ptr_eq(f, &frame)));
            give_back();
            glib::Propagation::Proceed
        }));
    }

    /// In full screen the bars are gone until the pointer goes to their edge.
    fn connect_fullscreen(self: &Rc<Self>) {
        self.window.connect_fullscreened_notify(glib::clone!(#[weak(rename_to = frame)] self, move |window| {
            let full = window.is_fullscreen();
            frame.set_bars();
            if full { frame.window.add_css_class("whole-screen") } else { frame.window.remove_css_class("whole-screen") }
        }));
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        motion.connect_motion(glib::clone!(#[weak(rename_to = frame)] self, move |_, _, y| if frame.window.is_fullscreen() && frame.dress.get() == small::Dress::Usual {
            let (top, bottom) = (frame.page.top_bar_height() as f64, frame.page.bottom_bar_height() as f64);
            let below = frame.window.height() as f64 - y;
            frame.page.set_reveal_top_bars(y < if frame.page.reveals_top_bars() { top + 24.0 } else { 3.0 } || frame.menu.is_active());
            frame.page.set_reveal_bottom_bars(below < if frame.page.reveals_bottom_bars() { bottom + 24.0 } else { 3.0 });
        }));
        self.window.add_controller(motion);
    }

    /// Whether the reader has something to say about its file. For the test script.
    #[cfg(debug_assertions)]
    pub fn has_contents(&self) -> bool {
        !self.facts.label().is_empty()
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
        self.stay_awake(false);
        for all in [&self.tools, &self.foot, &self.notices] {
            while let Some(one) = all.first_child() {
                all.remove(&one);
            }
        }
        self.window.insert_action_group("read", None::<&gio::ActionGroup>);
    }

    fn show(self: &Rc<Self>, entry: Arc<Entry>) {
        self.entry.replace(entry.clone());
        self.title.set_subtitle(&crate::places::short(&entry.dir));
        self.window.set_title(Some(&entry.display_name()));
        self.title.set_title(&entry.display_name());
        self.follow_folder();
        self.show_neighbours();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let mime = content_type(entry.path()).await;
            // Another file was asked for in the meantime.
            if *frame.entry.borrow() != entry {
                return;
            }
            frame.mime.replace(mime.clone());
            frame.show_as(frame.usual());
        }));
    }

    /// The reader for this kind of file.
    fn usual(&self) -> fn(&Rc<Frame>, &Arc<Entry>) -> Rc<dyn Reader> {
        let (name, mime) = (self.entry.borrow().display_name().into_owned(), self.mime.borrow());
        // Whatever has neither a reader nor a preview is text, or bytes.
        let other = if crate::preview::knows(&name, &mime) { glance::make as fn(&Rc<Frame>, &Arc<Entry>) -> _ } else { text::make };
        kind_of(&name, &mime).map_or(other, |k| k.make)
    }

    /// Shows the file as text, as bytes, or as what it is, once nothing is lost by it.
    fn show_way(self: &Rc<Self>, way: Way) {
        let make = match way {
            Way::Usual => self.usual(),
            Way::Text => text::make_text,
            Way::Bytes => text::make_bytes,
        };
        if self.reader().is_some_and(|r| r.unsaved()) {
            return self.ask_to_leave(move |f| f.show_as(make));
        }
        self.show_as(make);
    }

    /// Shows the file with this reader: "Edit the source" and back.
    pub fn show_as(self: &Rc<Self>, make: fn(&Rc<Frame>, &Arc<Entry>) -> Rc<dyn Reader>) {
        let entry = self.entry.borrow().clone();
        self.bar.set_search_mode(false);
        self.drop_reader();
        let reader = make(self, &entry);
        if !reader.dresses() {
            self.dress(small::Dress::Usual, None);
        }
        let widget = reader.widget();
        self.put_page(&widget);
        reader.tools().iter().for_each(|t| self.tools.append(t));
        reader.foot().iter().for_each(|t| self.foot.append(t));
        self.reader.replace(Some(reader));
        self.refresh();
        self.make_menu();
        self.watch(&entry);
        focus_in(&widget);
    }

    /// The page before stays below until the new one has faded in.
    fn put_page(&self, page: &impl IsA<gtk::Widget>) {
        let old: Vec<_> = std::iter::successors(self.stage.first_child(), |w| w.next_sibling()).collect();
        self.stage.add_child(page);
        self.stage.set_visible_child(page);
        let stage = self.stage.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(140), move || if let Some(stage) = stage.upgrade() {
            old.iter().filter(|w| w.parent().as_ref() == Some(stage.upcast_ref())).for_each(|w| stage.remove(w));
        });
    }

    fn watch(self: &Rc<Self>, entry: &Entry) {
        let path = entry.path();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            if let Some(monitor) = watch::file(path.clone()).await && frame.path() == path {
                frame.follow_file(monitor);
            }
        }));
    }

    fn follow_file(self: &Rc<Self>, monitor: gio::FileMonitor) {
        monitor.connect_changed(glib::clone!(#[weak(rename_to = frame)] self, move |_, _, _, event| {
            // Programs save in several steps, and some take the file away for a moment.
            if matches!(event, gio::FileMonitorEvent::AttributeChanged | gio::FileMonitorEvent::PreUnmount) || frame.looking.replace(true) {
                return;
            }
            glib::spawn_future_local(async move {
                let mut there = false;
                for wait in [180, 700] {
                    glib::timeout_future(std::time::Duration::from_millis(wait)).await;
                    let path = frame.path();
                    there = gio::spawn_blocking(move || path.exists()).await.unwrap_or_default();
                    if there {
                        break;
                    }
                }
                frame.looking.set(false);
                let Some(reader) = frame.reader() else { return };
                if there {
                    frame.unnotice("gone");
                    reader.changed();
                } else {
                    reader.gone();
                    frame.unnotice("changed");
                    frame.notice("gone", t!("This file was deleted or moved away."), vec![(t!("Save as…"), Box::new(|f: &Rc<Frame>| f.save_as()))]);
                }
            });
        }));
        self.monitor.replace(Some(monitor));
    }

    /// Keeps the neighbours up to date while the folder changes.
    fn follow_folder(self: &Rc<Self>) {
        let entry = self.entry.borrow().clone();
        if self.folder.borrow().is_some() || !self.grows {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let Some(monitor) = watch::folder(entry.dir.to_path_buf()).await else { return };
            monitor.connect_changed(glib::clone!(#[weak] frame, move |_, file, other, event| {
                use gio::FileMonitorEvent::*;
                if matches!(event, Created | Deleted | Renamed | MovedIn | MovedOut) && [Some(file), other].into_iter().flatten().filter_map(|f| f.path()).any(|p| frame.could_be_beside(&p)) {
                    frame.read_folder(500);
                }
            }));
            frame.folder.replace(Some(monitor));
        }));
        if self.beside.borrow().is_empty() {
            self.read_folder(0);
        }
    }

    /// Whether a file belongs to the neighbours, by its name.
    fn could_be_beside(&self, path: &Path) -> bool {
        let group = |p: &Path| p.file_name().and_then(|n| kind_of(&n.to_string_lossy(), &gio::content_type_guess(Some(n), None::<&[u8]>).0)).map(|k| k.group);
        // What the open file is was seen from its contents, so a name without a group says nothing against it.
        let ours = group(&self.path());
        ours.is_none() || group(path) == ours || self.beside.borrow().iter().any(|e| e.path() == path)
    }

    fn read_folder(self: &Rc<Self>, wait: u64) {
        if self.listing.replace(true) {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            glib::timeout_future(std::time::Duration::from_millis(wait)).await;
            frame.listing.set(false);
            let entry = frame.entry.borrow().clone();
            let Some(group) = group_of(&entry).or_else(|| kind_of(&entry.display_name(), &frame.mime.borrow()).map(|k| k.group)) else { return };
            let dir = entry.dir.clone();
            let hidden = entry.is_hidden() || settings::get().show_hidden;
            let sort = settings::get().sort;
            let Ok(Ok(all)) = gio::spawn_blocking(move || {
                obsidra_core::list::list_dir(&dir).map(|mut all| {
                    all.retain(|e| e.kind == obsidra_core::Kind::File && !e.broken && (hidden || !e.is_hidden()) && group_of(e) == Some(group));
                    all.sort_by(|a, b| obsidra_core::sort::compare(a, b, sort));
                    all
                })
            }).await else { return };
            let all: Vec<Arc<Entry>> = all.into_iter().map(Arc::new).collect();
            let mut beside = frame.beside.borrow_mut();
            if beside.is_empty() {
                *beside = all;
            } else {
                // The order the user came with stays; new files go to where their name belongs.
                let there: std::collections::HashSet<_> = all.iter().map(|e| e.path()).collect();
                let now = entry.path();
                beside.retain(|e| e.path() == now || there.contains(&e.path()));
                let known: std::collections::HashSet<_> = beside.iter().map(|e| e.path()).collect();
                for new in all.into_iter().filter(|e| !known.contains(&e.path())) {
                    let at = beside.iter().position(|e| obsidra_core::sort::compare(&new, e, sort).is_lt()).unwrap_or(beside.len());
                    beside.insert(at, new);
                }
            }
            drop(beside);
            frame.show_neighbours();
        }));
    }

    fn show_neighbours(&self) {
        let path = self.path();
        let beside = self.beside.borrow();
        if let Some(at) = beside.iter().position(|e| e.path() == path) {
            self.place.set(at);
        }
        for button in [&self.before, &self.after] {
            button.set_visible(beside.len() > 1);
        }
        self.before.set_sensitive(self.place.get() > 0);
        self.after.set_sensitive(self.place.get() + 1 < beside.len());
        drop(beside);
        if let Some(reader) = self.reader() {
            reader.neighbours();
        }
    }

    /// The files around this one, and which of them it is.
    pub fn neighbours(&self) -> (Vec<Arc<Entry>>, usize) {
        (self.beside.borrow().clone(), self.place.get())
    }

    fn step(self: &Rc<Self>, by: isize) {
        self.go_to(self.place.get().checked_add_signed(by));
    }

    /// Goes to one of the neighbours by its place.
    pub fn go_to(self: &Rc<Self>, at: Option<usize>) {
        let Some(next) = at.and_then(|at| self.beside.borrow().get(at).cloned()) else { return };
        if self.reader().is_some_and(|r| r.unsaved()) {
            return self.ask_to_leave(move |f| f.show(next));
        }
        self.go(next);
    }

    fn go(self: &Rc<Self>, next: Arc<Entry>) {
        // The same reader may go on with the next file, without a gap in between.
        if let Some(reader) = self.reader()
            && reader.go_on(&next)
        {
            self.notices_away();
            self.entry.replace(next.clone());
            self.mime.replace(gio::content_type_guess(Some(&next.name), None::<&[u8]>).0);
            self.title.set_subtitle(&crate::places::short(&next.dir));
            self.window.set_title(Some(&next.display_name()));
            self.watch(&next);
            self.refresh();
            self.make_menu();
            return self.show_neighbours();
        }
        self.show(next);
    }

    fn notices_away(&self) {
        while let Some(one) = self.notices.first_child() {
            self.notices.remove(&one);
        }
    }

    fn zoom(&self, how: Zoom) {
        if let Some(reader) = self.reader().filter(|r| r.can().zoom) {
            reader.zoom(how);
        }
    }

    fn look_for(&self, replace: bool) {
        let Some(reader) = self.reader().filter(|r| r.can().find) else { return };
        // A line at most: more is what to look in, not what to look for.
        if let Some(words) = reader.picked().filter(|w| !w.is_empty() && !w.contains('\n') && w.len() < 200) {
            self.words.set_text(&words);
        }
        self.find.set_active(true);
        if replace && self.replace.is_visible() {
            self.replace.set_active(true);
        }
        self.words.grab_focus();
        self.words.select_region(0, -1);
    }

    fn how(&self) -> How {
        let [case, whole, regex] = self.ways.each_ref().map(|w| w.is_visible() && w.is_active());
        How { words: self.words.text().into(), case, whole, regex }
    }

    fn look(&self, step: i32) {
        if let Some(reader) = self.reader() {
            let how = self.how();
            self.words.remove_css_class("error");
            if how.words.is_empty() {
                self.count.set_label("");
            }
            reader.find_as(&how, step);
        }
    }

    fn put(&self, all: bool) {
        let how = self.how();
        if let Some(reader) = self.reader().filter(|r| r.finds_more() && !how.words.is_empty()) {
            reader.replace(&how, &self.with.text(), all);
        }
    }

    fn ask_to_leave(self: &Rc<Self>, then: impl FnOnce(&Rc<Frame>) + 'static) {
        let heading = t!("Save the changes to “{name}”?", name = self.entry.borrow().display_name());
        let dialog = adw::AlertDialog::new(Some(&heading), Some(t!("What you changed is lost if you don’t save it.")));
        dialog.add_responses(&[("cancel", t!("Cancel")), ("drop", t!("Don’t save")), ("save", t!("Save"))]);
        dialog.set_response_appearance("drop", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        dialog.choose(Some(&self.window), gio::Cancellable::NONE, glib::clone!(#[weak(rename_to = frame)] self, move |answer| match answer.as_str() {
            "drop" => {
                if let Some(reader) = frame.reader() {
                    reader.forget();
                }
                then(&frame);
            }
            "save" => if let Some(reader) = frame.reader() {
                reader.save(Box::new(move |done| if done { then(&frame) }));
            },
            _ => {}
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
        let more = reader.finds_more();
        self.ways.iter().for_each(|w| w.set_visible(more));
        self.replace.set_visible(more && can.save);
        self.facts.set_label(&reader.facts());
        let name = self.entry.borrow().display_name().into_owned();
        self.title.set_title(&if reader.unsaved() { format!("• {name}") } else { name });
    }

    /// Which match is on the screen, counted from 1, and how many there are.
    pub fn found(&self, now: usize, all: usize) {
        self.count.set_label(&match (self.words.text().is_empty(), all) {
            (true, _) => String::new(),
            (_, 0) => t!("Nothing found").into(),
            _ => t!("{now} of {all}", now, all),
        });
    }

    /// What was typed can't be looked for.
    pub fn found_wrong(&self, why: &str) {
        self.words.add_css_class("error");
        self.count.set_label(why);
    }

    /// Puts a message in place of the file.
    pub fn fail(&self, title: &str, why: &str) {
        let page = adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title(glib::markup_escape_text(title)).description(glib::markup_escape_text(why)).build();
        let other = gtk::Button::builder().label(t!("Open in another app")).action_name("view.outside").halign(gtk::Align::Center).css_classes(["pill"]).build();
        let raw = gtk::Button::builder().label(t!("Show the bytes")).action_name("view.as-bytes").halign(gtk::Align::Center).css_classes(["pill"]).build();
        let ways = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        ways.append(&other);
        ways.append(&raw);
        page.set_child(Some(&ways));
        self.put_page(&page);
    }

    /// A line above the file that stays until something is done about it. The same `key` replaces the line before.
    pub fn notice(self: &Rc<Self>, key: &str, text: &str, buttons: Vec<Button>) {
        self.unnotice(key);
        let line = gtk::Box::builder().spacing(8).css_classes(["notice"]).name(key).build();
        line.append(&gtk::Image::from_icon_name("dialog-information-symbolic"));
        line.append(&gtk::Label::builder().label(text).wrap(true).xalign(0.0).hexpand(true).build());
        for (label, run) in buttons {
            let button = gtk::Button::builder().label(label).valign(gtk::Align::Center).build();
            button.connect_clicked(glib::clone!(#[weak(rename_to = frame)] self, move |_| run(&frame)));
            line.append(&button);
        }
        self.notices.append(&line);
    }

    pub fn unnotice(&self, key: &str) {
        let old: Vec<_> = std::iter::successors(self.notices.first_child(), |w| w.next_sibling()).filter(|w| w.widget_name() == key).collect();
        old.iter().for_each(|w| self.notices.remove(w));
    }

    /// Keeps the screen on while something plays.
    pub fn stay_awake(&self, on: bool) {
        let Some(app) = self.window.application() else { return };
        let old = self.awake.replace(0);
        if old != 0 {
            app.uninhibit(old);
        }
        if on {
            self.awake.set(app.inhibit(Some(&self.window), gtk::ApplicationInhibitFlags::IDLE, Some(t!("Playing"))));
        }
    }

    pub fn toast(&self, text: &str) {
        self.show_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    fn show_toast(&self, toast: adw::Toast) {
        if let Some(old) = self.toast.upgrade() {
            old.dismiss();
        }
        self.toast.set(Some(&toast));
        self.toasts.add_toast(toast);
    }
}

/// Hands memory that a big file took back to the system, once its last parts are gone.
fn give_back() {
    glib::timeout_add_local_once(std::time::Duration::from_millis(400), || {
        // SAFETY: only looks at the allocator's own free lists. It takes a moment, so it is not done here.
        #[cfg(target_env = "gnu")]
        gio::spawn_blocking(|| unsafe { libc::malloc_trim(0) });
    });
}
