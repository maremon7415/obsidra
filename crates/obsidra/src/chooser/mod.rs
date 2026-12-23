//! Choosing files, folders and names to save under: the window with a bar of its own at the bottom.
//! Other programs get it through the portal, and Obsidra uses it for its own questions.

mod filter;

use obsidra_core::{t, tn};
pub use filter::Filter;

use crate::pane::{Only, Pane, look};
use crate::places;
use crate::settings;
use crate::ui;
use crate::window::{PaneExt, Window};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::ops::names;
use obsidra_core::{Entry, Location};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The commands that make sense while choosing. Of these only two change anything: a new folder and a new name.
pub const ACTIONS: &[&str] = &[
    "home", "edit-path", "search", "connect", "preview", "side-preview", "sidebar", "folder-tree", "back", "forward", "up", "reload", "open", "copy-path", "new-folder", "rename",
    "select-all", "invert-selection", "select-pattern", "select-same-kind", "view-details", "view-grid", "view-compact", "view-columns", "view-photos", "zoom-in", "zoom-out", "zoom-reset",
    "toggle-hidden", "sort-name", "sort-modified", "sort-type", "sort-size", "sort-reverse", "fold-groups", "filter",
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum What {
    #[default]
    File,
    Files,
    Folder,
    Folders,
    /// A name for one file.
    Save,
    /// A folder for files that have their names already.
    SaveAll,
}

/// A question besides the files, such as the encoding: a list, or without options a switch.
#[derive(Clone, Debug, Default)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub now: String,
}

#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub what: What,
    pub title: String,
    /// The button that says yes; `_` marks its letter.
    pub accept: String,
    pub folder: Option<PathBuf>,
    /// To save under, or to select.
    pub name: Option<OsString>,
    /// For `SaveAll`.
    pub names: Vec<OsString>,
    pub filters: Vec<Filter>,
    /// One of the filters, or one to use without a choice.
    pub filter: Option<Filter>,
    pub choices: Vec<Choice>,
    /// Whose last folder to begin with.
    pub app: String,
    pub modal: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Answer {
    pub paths: Vec<PathBuf>,
    pub filter: Option<Filter>,
    pub choices: Vec<(String, String)>,
}

impl Answer {
    pub fn path(self) -> Option<PathBuf> {
        self.paths.into_iter().next()
    }
}

// ---- what is remembered

const FILE: &str = "choosing.json";
const APPS: usize = 200;

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    size: (i32, i32),
    /// The folder each program was in last.
    folders: BTreeMap<String, PathBuf>,
}

impl Default for Memory {
    fn default() -> Self {
        Memory { size: (940, 640), folders: BTreeMap::new() }
    }
}

fn memory() -> Memory {
    std::fs::read(settings::config_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn remember(change: impl FnOnce(&mut Memory)) {
    let mut memory = memory();
    change(&mut memory);
    while memory.folders.len() > APPS {
        memory.folders.pop_first();
    }
    // A folder whose name is not UTF-8 can't be written, and then nothing is.
    if let Ok(json) = serde_json::to_vec(&memory) && let Err(e) = settings::write_atomic(FILE, &json) {
        eprintln!("obsidra: the last folder was not saved: {e}");
    }
}

/// Where to begin: the folder asked for, the last one, or a usual one. A dead drive gets half a second to answer.
async fn start(ask: &Ask) -> PathBuf {
    let last = memory().folders.remove(&ask.app);
    let usual = glib::user_special_dir(if matches!(ask.what, What::Save | What::SaveAll) { glib::UserDirectory::Downloads } else { glib::UserDirectory::Documents });
    for folder in [ask.folder.clone(), last, usual].into_iter().flatten().filter(|f| f.is_absolute()) {
        let look = folder.clone();
        if let Ok(Ok(true)) = glib::future_with_timeout(Duration::from_millis(500), gio::spawn_blocking(move || look.is_dir())).await {
            return folder;
        }
    }
    glib::home_dir()
}

// ---- asking

/// Asks in a window over `parent`. None when nothing was chosen.
pub async fn ask(parent: &impl IsA<gtk::Window>, ask: Ask) -> Option<Answer> {
    let parent = parent.upcast_ref::<gtk::Window>().clone();
    let app = parent.application().and_downcast::<adw::Application>()?;
    open(&app, Ask { modal: true, ..ask }, &gio::Cancellable::new(), move |window| {
        window.set_transient_for(Some(&parent));
        window.set_destroy_with_parent(true);
    })
    .await
}

/// `place` puts the window over its parent before it shows; `stop` closes it from outside.
pub async fn open(app: &adw::Application, ask: Ask, stop: &gio::Cancellable, place: impl FnOnce(&Window)) -> Option<Answer> {
    let _hold = app.hold();
    look::refresh();
    settings::refresh();
    let folder = start(&ask).await;
    if stop.is_cancelled() {
        return None;
    }
    let (modal, name, saving) = (ask.modal, ask.name.clone(), ask.what == What::Save);
    let (send, answer) = async_channel::bounded(1);
    let chooser = Rc::new(Chooser::new(ask, send));
    let window = Window::make(app, Some(chooser.clone()));
    window.set_modal(modal);
    window.connect_destroy(glib::clone!(#[weak] chooser, move |w| chooser.finish(w, None)));
    let closing = stop.connect_cancelled_local(glib::clone!(#[weak] window, move |_| window.close()));
    window.open_tab(&Location::Path(folder));
    window.pane().look_again();
    window.pane().show_only(chooser.only());
    if let Some(name) = name.filter(|_| !saving) {
        window.select_when_loaded(vec![name]);
    }
    if saving {
        // After the listing has taken the focus.
        glib::idle_add_local_once(glib::clone!(#[weak] chooser, move || chooser.focus_name()));
    }
    WidgetExt::realize(&window);
    place(&window);
    window.present();
    #[cfg(debug_assertions)]
    if app.windows().iter().all(|w| w.downcast_ref::<Window>().is_none_or(|w| w.chooser().is_some())) {
        crate::script::run(&window);
    }
    let answer = answer.recv().await.ok().flatten();
    if let Some(closing) = closing {
        stop.disconnect_cancelled(closing);
    }
    answer
}

pub struct Chooser {
    ask: Ask,
    send: async_channel::Sender<Option<Answer>>,
    filter: RefCell<Option<Filter>>,
    /// What to answer for each choice.
    choices: RefCell<Vec<(String, String)>>,
    name: gtk::Entry,
    accept: gtk::Button,
    says: OnceCell<gtk::Label>,
    /// A name that can't be written as text, and how it is shown in the field.
    real: RefCell<Option<(String, OsString)>>,
    /// The file whose name is in the field, so that it is put there only once.
    picked: RefCell<Option<PathBuf>>,
    busy: Cell<bool>,
}

fn text(name: &OsStr) -> String {
    name.to_string_lossy().into_owned()
}

impl Chooser {
    fn new(ask: Ask, send: async_channel::Sender<Option<Answer>>) -> Self {
        let filter = ask.filter.clone().filter(|f| ask.filters.is_empty() || ask.filters.contains(f)).or_else(|| ask.filters.first().cloned());
        Chooser {
            send,
            filter: RefCell::new(filter),
            choices: RefCell::default(),
            name: gtk::Entry::builder().hexpand(true).build(),
            accept: gtk::Button::builder().css_classes(["suggested-action"]).use_underline(true).build(),
            says: OnceCell::new(),
            real: RefCell::default(),
            picked: RefCell::default(),
            busy: Cell::default(),
            ask,
        }
    }

    pub fn title(&self) -> &str {
        match self.ask.what {
            _ if !self.ask.title.trim().is_empty() => &self.ask.title,
            What::File => t!("Open a file"),
            What::Files => t!("Open files"),
            What::Folder => t!("Choose a folder"),
            What::Folders => t!("Choose folders"),
            What::Save => t!("Save the file"),
            What::SaveAll => t!("Save the files"),
        }
    }

    pub fn size(&self) -> (i32, i32) {
        let (w, h) = memory().size;
        (w.clamp(360, 10_000), h.clamp(320, 10_000))
    }

    pub fn for_folders(&self) -> bool {
        matches!(self.ask.what, What::Folder | What::Folders | What::SaveAll)
    }

    fn only(&self) -> Option<Only> {
        if self.for_folders() {
            return Some(Arc::new(|e: &Entry| e.is_dir()));
        }
        self.filter.borrow().as_ref().map(|f| Arc::new(f.test()) as Only)
    }

    /// What to say about a folder with nothing to choose from. `any` tells that it is not empty.
    pub fn nothing(&self, any: bool) -> Option<(String, String)> {
        if self.for_folders() {
            return Some((t!("No folders in here").into(), t!("You can choose this folder itself, or make a new one in it.").into()));
        }
        let filter = self.filter.borrow();
        let filter = filter.as_ref().filter(|_| any)?;
        let which = if filter.name.is_empty() { t!("Files of another kind are here, but they are not what is asked for.").into() } else { t!("Only files that fit “{name}” are shown.", name = filter.name) };
        Some((t!("No file of this kind here").into(), which))
    }

    /// The bar at the bottom. `says` tells what will happen, `space` what is free on the drive.
    pub fn build(self: &Rc<Self>, window: &Window, says: &gtk::Label, space: &gtk::Label) -> gtk::Box {
        let bar = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["choosing"]).build();
        if self.ask.what == What::Save {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let label = gtk::Label::builder().label(t!("_Name")).use_underline(true).mnemonic_widget(&self.name).build();
            line.append(&label);
            line.append(&self.name);
            bar.append(&line);
            self.name.update_property(&[gtk::accessible::Property::Label(t!("Name"))]);
            self.name.connect_activate(glib::clone!(#[weak(rename_to = chooser)] self, #[weak] window, move |_| chooser.accept(&window)));
            self.name.connect_changed(glib::clone!(#[weak] window, move |name| {
                name.remove_css_class("error");
                window.queue_status();
            }));
            if let Some(name) = &self.ask.name {
                self.put_name(name);
            }
        }
        if let Some(choices) = self.build_choices() {
            bar.append(&choices);
        }

        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        says.set_hexpand(true);
        says.set_xalign(0.0);
        says.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        says.add_css_class("soft");
        space.add_css_class("soft");
        let _ = self.says.set(says.clone());
        foot.append(says);
        if matches!(self.ask.what, What::Save | What::SaveAll) {
            foot.append(space);
        }
        if self.ask.filters.len() > 1 {
            foot.append(&self.build_filters(window));
        }
        let cancel = gtk::Button::builder().label(t!("_Cancel")).use_underline(true).build();
        cancel.connect_clicked(glib::clone!(#[weak] window, move |_| window.close()));
        self.accept.set_label(match self.ask.what {
            _ if !self.ask.accept.trim().is_empty() => &self.ask.accept,
            What::File | What::Files => t!("_Open"),
            What::Folder | What::Folders => t!("_Choose"),
            What::Save | What::SaveAll => t!("_Save"),
        });
        self.accept.connect_clicked(glib::clone!(#[weak(rename_to = chooser)] self, #[weak] window, move |_| chooser.accept(&window)));
        for button in [&cancel, &self.accept] {
            // A program may call its button anything.
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                label.set_max_width_chars(28);
            }
            button.add_css_class("answer");
            foot.append(button);
        }
        bar.append(&foot);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = chooser)] self, #[weak] window, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            match key {
                gdk::Key::Escape => window.close(),
                gdk::Key::Return | gdk::Key::KP_Enter if mods.contains(gdk::ModifierType::CONTROL_MASK) => chooser.accept(&window),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        window.add_controller(keys);
        bar
    }

    fn build_filters(self: &Rc<Self>, window: &Window) -> gtk::DropDown {
        let names: Vec<&str> = self.ask.filters.iter().map(|f| f.name.as_str()).collect();
        let list = gtk::DropDown::from_strings(&names);
        list.add_css_class("kinds");
        list.set_tooltip_text(Some(t!("Which files are shown")));
        list.update_property(&[gtk::accessible::Property::Label(t!("Which files are shown"))]);
        list.set_selected(self.ask.filters.iter().position(|f| Some(f) == self.filter.borrow().as_ref()).unwrap_or(0) as u32);
        list.connect_selected_notify(glib::clone!(#[weak(rename_to = chooser)] self, #[weak] window, move |l| {
            chooser.filter.replace(chooser.ask.filters.get(l.selected() as usize).cloned());
            window.pane().show_only(chooser.only());
        }));
        list
    }

    /// The questions the program asks along with the files.
    fn build_choices(self: &Rc<Self>) -> Option<gtk::FlowBox> {
        if self.ask.choices.is_empty() {
            return None;
        }
        let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(4).column_spacing(20).row_spacing(8).homogeneous(false).build();
        for (i, choice) in self.ask.choices.iter().enumerate() {
            let set = glib::clone!(#[weak(rename_to = chooser)] self, move |value: &str| if let Some(c) = chooser.choices.borrow_mut().get_mut(i) { c.1 = value.into() });
            let shown: gtk::Widget = if choice.options.is_empty() {
                let on = choice.now == "true";
                self.choices.borrow_mut().push((choice.id.clone(), on.to_string()));
                let check = gtk::CheckButton::builder().label(&choice.label).active(on).build();
                check.connect_toggled(move |c| set(if c.is_active() { "true" } else { "false" }));
                check.upcast()
            } else {
                let now = choice.options.iter().position(|o| o.0 == choice.now).unwrap_or(0);
                self.choices.borrow_mut().push((choice.id.clone(), choice.options[now].0.clone()));
                let list = gtk::DropDown::from_strings(&choice.options.iter().map(|o| o.1.as_str()).collect::<Vec<_>>());
                list.set_selected(now as u32);
                list.update_property(&[gtk::accessible::Property::Label(&choice.label)]);
                let ids: Vec<String> = choice.options.iter().map(|o| o.0.clone()).collect();
                list.connect_selected_notify(move |l| if let Some(id) = ids.get(l.selected() as usize) { set(id) });
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                line.append(&gtk::Label::builder().label(&choice.label).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(40).css_classes(["soft"]).build());
                line.append(&list);
                line.upcast()
            };
            flow.append(&gtk::FlowBoxChild::builder().child(&shown).focusable(false).halign(gtk::Align::Start).build());
        }
        Some(flow)
    }

    fn put_name(&self, name: &OsStr) {
        let shown = text(name);
        self.real.replace((name.to_str().is_none()).then(|| (shown.clone(), name.to_owned())));
        self.name.set_text(&shown);
    }

    /// The part before the ending is selected, ready to be typed over.
    fn focus_name(&self) {
        self.name.grab_focus();
        let name = OsString::from(self.name.text().as_str());
        self.name.select_region(0, String::from_utf8_lossy(names::split(&name, false).0).chars().count() as i32);
    }

    /// The selection or the place changed. `usual` is what the status line of the big window would say.
    pub fn follow(&self, pane: &Pane, picked: &[Arc<Entry>], usual: &str) {
        let one = matches!(self.ask.what, What::File | What::Folder | What::Save | What::SaveAll);
        if one && picked.len() > 1 {
            // The row reached last is the one meant.
            pane.select_rows(&[pane.board().cursor().filter(|c| pane.shown().get(*c as usize).is_some_and(|e| picked.contains(e))).or_else(|| pane.shown().iter().position(|e| *e == picked[0]).map(|i| i as u32)).unwrap_or(0)]);
            return;
        }
        let here = pane.location().folder().map(|f| Location::Path(f.into()).title());
        let count = self.ask.names.len();
        let (ready, says) = match (self.ask.what, picked) {
            (What::File | What::Files, []) => (false, if self.ask.what == What::File { t!("Choose a file").into() } else { t!("Choose one or more files").into() }),
            (What::File | What::Files, [_]) => (true, usual.into()),
            (What::File | What::Files, many) => (many.iter().all(|e| !e.is_dir()), if many.iter().any(|e| e.is_dir()) { t!("Folders can’t be chosen together with files").into() } else { usual.into() }),
            (What::Folder, [one]) => (true, t!("“{name}” will be chosen", name = one.display_name())),
            (What::Folders, [_, ..]) => (true, usual.into()),
            (What::Folder | What::Folders, []) => (here.is_some(), here.map_or(t!("Open a folder to choose it").into(), |h| t!("“{h}”, the open folder, will be chosen", h))),
            (What::SaveAll, _) => match picked.first().map(|e| e.display_name().into_owned()).or(here) {
                Some(to) if count == 1 => (true, t!("One file will be saved in “{to}”", to)),
                Some(to) => (true, tn!("{n} file will be saved in “{to}”", "{n} files will be saved in “{to}”", n = count, to)),
                None => (false, t!("Open a folder to save in").into()),
            },
            (What::Save, _) => {
                if let [one] = picked && !one.is_dir() && self.picked.borrow().as_ref() != Some(&one.path()) {
                    self.picked.replace(Some(one.path()));
                    // Found by a search it is somewhere else than here.
                    if here.is_some() { self.put_name(&one.name) } else { self.name.set_text(&places::short(&one.path())) }
                }
                let typed = self.name.text();
                match here {
                    Some(here) => (!typed.is_empty(), t!("In “{here}”", here)),
                    None => (typed.contains('/'), t!("Open a folder to save in").into()),
                }
            }
            (What::Folder, _) => (false, String::new()),
        };
        if let Some(label) = self.says.get() {
            label.set_label(&says);
            label.set_tooltip_text(Some(&says));
            label.remove_css_class("error");
        }
        self.accept.set_sensitive(ready && !self.busy.get());
    }

    /// Yes: with the button, Enter in the name, or Ctrl+Enter.
    fn accept(self: &Rc<Self>, window: &Window) {
        if !self.accept.is_sensitive() {
            return;
        }
        let pane = window.pane();
        let picked = pane.selected();
        match (self.ask.what, &picked[..]) {
            (What::Save, _) => self.save(window),
            (What::File | What::Files, [one]) if one.is_dir() => window.go(&Location::Path(one.path())),
            (_, []) => if let Some(folder) = pane.location().folder() { self.take_folders(window, vec![folder.into()]) },
            _ if self.for_folders() => self.take_folders(window, picked.iter().map(|e| e.path()).collect()),
            _ => self.take(window, picked.iter().map(|e| e.path()).collect()),
        }
    }

    fn take_folders(self: &Rc<Self>, window: &Window, folders: Vec<PathBuf>) {
        let Some(folder) = folders.first().cloned().filter(|_| self.ask.what == What::SaveAll) else { return self.done(window, folders) };
        let names = self.ask.names.clone();
        self.work(window, move || {
            if !may_write(&folder) {
                return Err(cant_save(&folder));
            }
            let mut all: Vec<PathBuf> = vec![];
            for name in names {
                let path = folder.join(name);
                let taken = |p: &Path| all.iter().any(|a| a == p);
                let path = if taken(&path) || path.symlink_metadata().is_ok() { names::free(&path, false, false, taken) } else { path };
                all.push(path);
            }
            Ok(all)
        }, |chooser, window, paths| chooser.done(window, paths));
    }

    /// Files were opened, in whatever view.
    pub fn take(self: &Rc<Self>, window: &Window, paths: Vec<PathBuf>) {
        match self.ask.what {
            What::File | What::Files if !paths.is_empty() => {
                let one = self.ask.what == What::File;
                self.work(window, move || {
                    let paths: Vec<PathBuf> = paths.into_iter().take(if one { 1 } else { usize::MAX }).collect();
                    match paths.iter().find(|p| p.metadata().is_err()) {
                        Some(gone) => Err(t!("“{name}” is no longer there", name = text(gone.file_name().unwrap_or_default()))),
                        None => Ok(paths),
                    }
                }, |chooser, window, paths| chooser.done(window, paths));
            }
            What::Save => if let [one] = &paths[..] && let Some(name) = one.file_name() {
                if window.pane().location().folder() == one.parent() { self.put_name(name) } else { self.name.set_text(&places::short(one)) }
                self.save(window);
            },
            _ => self.dropped(window, paths),
        }
    }

    /// Files from elsewhere lead to where they are.
    pub fn dropped(&self, window: &Window, paths: Vec<PathBuf>) {
        if let Some(path) = paths.into_iter().next() {
            glib::spawn_future_local(glib::clone!(#[weak] window, async move { _ = window.go_path(&path).await }));
        }
    }

    /// Looks at the disk away from the interface, then goes on or says what is wrong.
    fn work<T: Send + 'static>(self: &Rc<Self>, window: &Window, look: impl FnOnce() -> Result<T, String> + Send + 'static, then: impl FnOnce(&Rc<Self>, &Window, T) + 'static) {
        if self.busy.replace(true) {
            return;
        }
        self.accept.set_sensitive(false);
        glib::spawn_future_local(glib::clone!(#[strong(rename_to = chooser)] self, #[weak] window, async move {
            let found = gio::spawn_blocking(look).await.unwrap_or_else(|_| Err(t!("Something went wrong. Try again.").into()));
            chooser.busy.set(false);
            match found {
                Ok(found) => {
                    window.queue_status();
                    then(&chooser, &window, found);
                }
                Err(why) => {
                    if chooser.ask.what == What::Save {
                        chooser.name.add_css_class("error");
                    }
                    chooser.complain(&why);
                }
            }
        }));
    }

    /// Next to the buttons, where a toast would cover them. It stays until something changes.
    fn complain(&self, why: &str) {
        self.accept.set_sensitive(true);
        if let Some(label) = self.says.get() {
            label.set_label(why);
            label.set_tooltip_text(Some(why));
            label.add_css_class("error");
            label.announce(why, gtk::AccessibleAnnouncementPriority::Medium);
        }
    }

    fn save(self: &Rc<Self>, window: &Window) {
        let typed = self.name.text().to_string();
        let real = self.real.borrow().clone();
        let base = window.pane().location().folder().map(Path::to_owned);
        self.work(window, move || look_at(target(&typed, real.as_ref(), base.as_deref())?), move |chooser, window, target| match target {
            Target::Folder(folder) => {
                window.go(&Location::Path(folder));
                // The name to save under is still to be said.
                chooser.put_name(chooser.ask.name.as_deref().unwrap_or_default());
                chooser.focus_name();
            }
            Target::New(path) => chooser.done(window, vec![path]),
            Target::There(path) => {
                glib::spawn_future_local(glib::clone!(#[strong] chooser, #[weak] window, async move {
                    let name = text(path.file_name().unwrap_or_default());
                    let folder = path.parent().map(|p| Location::Path(p.into()).title()).unwrap_or_default();
                    if ui::confirm(&window, &t!("Replace “{name}”?", name), &t!("A file with this name is already in “{folder}”. Saving replaces what is in it.", folder), t!("Replace")).await {
                        chooser.done(&window, vec![path]);
                    }
                }));
            }
        });
    }

    fn done(&self, window: &Window, paths: Vec<PathBuf>) {
        let folder = window.pane().location().folder().map(Path::to_owned).filter(|f| f.to_str().is_some());
        if let Some(folder) = folder {
            remember(|m| _ = m.folders.insert(self.ask.app.clone(), folder));
        }
        self.finish(window, Some(Answer { paths, filter: self.filter.borrow().clone(), choices: self.choices.borrow().clone() }));
        window.close();
    }

    /// Only the first answer counts.
    pub fn finish(&self, window: &Window, answer: Option<Answer>) {
        if self.send.try_send(answer).is_ok() {
            self.send.close();
            if window.width() > 0 && !window.is_maximized() && !window.is_fullscreen() {
                remember(|m| m.size = (window.width(), window.height()));
            }
        }
    }
}

// ---- where to save

#[derive(Debug, PartialEq)]
enum Target {
    Folder(PathBuf),
    New(PathBuf),
    There(PathBuf),
}

/// What was typed as a path. Only something with a slash is one: "$5.txt" and "~x" are names like any other.
fn target(typed: &str, real: Option<&(String, OsString)>, base: Option<&Path>) -> Result<PathBuf, String> {
    if typed == "~" || typed.contains('/') {
        return Ok(places::expand(typed, base.unwrap_or(&glib::home_dir())));
    }
    let name = real.filter(|(shown, _)| shown == typed).map_or_else(|| typed.into(), |(_, real)| real.clone());
    // "." and ".." are folders.
    match names::problem(&name).filter(|_| typed != "." && typed != "..") {
        Some(why) => Err(why.into()),
        None => Ok(base.ok_or(t!("Open a folder to save in first"))?.join(name)),
    }
}

fn cant_save(folder: &Path) -> String {
    t!("You can’t save in “{name}”: it belongs to someone else or can only be read", name = Location::Path(folder.into()).title())
}

/// Asks the kernel, which knows of read-only drives and access lists too.
fn may_write(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: the string ends in NUL and outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

pub fn all_writable(paths: &[PathBuf]) -> bool {
    paths.iter().all(|p| may_write(p))
}

fn look_at(path: PathBuf) -> Result<Target, String> {
    if path.is_dir() {
        return Ok(Target::Folder(path.canonicalize().unwrap_or(path)));
    }
    let none = |folder: &Path| Err(t!("There is no folder “{folder}”", folder = places::short(folder)));
    let (Some(folder), Some(name), false) = (path.parent(), path.file_name(), path.as_os_str().as_encoded_bytes().ends_with(b"/")) else { return none(&path) };
    if let Some(why) = names::problem(name) {
        return Err(why.into());
    }
    if !folder.is_dir() {
        return none(folder);
    }
    // Another program may take "a/../b" for something else than we do.
    let odd = folder.components().any(|c| c == Component::ParentDir);
    let path = if odd { folder.canonicalize().map_err(|e| e.to_string())?.join(name) } else { path.clone() };
    let there = path.symlink_metadata().is_ok();
    if path.metadata().is_ok_and(|m| !m.is_file()) {
        return Err(t!("“{name}” is a device or pipe, not a file", name = text(name)));
    }
    if !may_write(folder) && !(there && may_write(&path)) {
        return Err(cant_save(folder));
    }
    Ok(if there { Target::There(path) } else { Target::New(path) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn typed_names_and_paths() {
        let base = Some(Path::new("/base"));
        let home = glib::home_dir();
        assert_eq!(target("a.txt", None, base), Ok("/base/a.txt".into()));
        assert_eq!(target("$HOME.txt", None, base), Ok("/base/$HOME.txt".into()));
        assert_eq!(target("~x", None, base), Ok("/base/~x".into()));
        assert_eq!(target("~/a", None, base), Ok(home.join("a")));
        assert_eq!(target("~", None, None), Ok(home));
        assert_eq!(target("sub/a", None, base), Ok("/base/sub/a".into()));
        assert!(target("a", None, None).is_err() && target("", None, base).is_err() && target(&"x".repeat(300), None, base).is_err());
        let odd = OsString::from_vec(b"a\xff.txt".to_vec());
        let real = (text(&odd), odd.clone());
        assert_eq!(target(&real.0, Some(&real), base), Ok(Path::new("/base").join(&odd)));
        assert_eq!(target("other", Some(&real), base), Ok("/base/other".into()));
    }

    #[test]
    fn what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().canonicalize().unwrap();
        std::fs::write(at.join("a"), "").unwrap();
        std::fs::create_dir(at.join("d")).unwrap();
        std::os::unix::fs::symlink("nowhere", at.join("gone")).unwrap();
        assert_eq!(look_at(at.join("a")), Ok(Target::There(at.join("a"))));
        assert_eq!(look_at(at.join("d/../b")), Ok(Target::New(at.join("b"))));
        assert_eq!(look_at(at.join("d")), Ok(Target::Folder(at.join("d"))));
        assert_eq!(look_at(at.join("gone")), Ok(Target::There(at.join("gone"))));
        assert!(look_at(at.join("x/y")).is_err() && look_at(at.join("x/")).is_err() && look_at("/dev/null".into()).is_err());
    }
}
