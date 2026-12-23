//! Commands from outside: the user's own, KDE's service menus and Nautilus's scripts. They are looked up when a
//! menu opens, and run only when someone chooses them.

mod exec;
mod output;
pub mod page;
mod service;

use obsidra_core::{lang::tr, t};
use crate::settings;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use exec::Values;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Anything,
    Files,
    Folders,
    Pictures,
    Videos,
    Audio,
    Text,
    /// Files whose names end in one of `endings`.
    Endings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Count {
    One,
    #[default]
    Many,
    /// Offered on the empty space of a folder, and given that folder.
    Folder,
}

/// A command of the user's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Own {
    pub name: String,
    pub icon: String,
    pub run: String,
    pub kind: Kind,
    pub endings: String,
    pub count: Count,
    pub output: bool,
    pub shell: bool,
    /// As GTK writes keys, or empty.
    pub key: String,
}

impl Own {
    pub fn icon(&self) -> &str {
        if self.icon.is_empty() { "system-run-symbolic" } else { &self.icon }
    }

    fn fits(&self, targets: &[Target], on_space: bool) -> bool {
        if on_space || self.count == Count::Folder {
            return on_space && self.count == Count::Folder;
        }
        let family = |t: &Target, name: &str| t.mime.split('/').next() == Some(name);
        !targets.is_empty() && (targets.len() == 1 || self.count == Count::Many) && targets.iter().all(|t| match self.kind {
            Kind::Anything => true,
            Kind::Files => !t.is_dir,
            Kind::Folders => t.is_dir,
            Kind::Pictures => family(t, "image"),
            Kind::Videos => family(t, "video"),
            Kind::Audio => family(t, "audio"),
            Kind::Text => gio::content_type_is_a(&t.mime, "text/plain"),
            Kind::Endings => {
                let name = t.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                !t.is_dir && self.endings.split([',', ';', ' ']).map(|e| e.trim_start_matches(['*', '.']).to_lowercase()).any(|e| !e.is_empty() && name.ends_with(&format!(".{e}")))
            }
        })
    }

    fn lines(&self, files: Vec<PathBuf>) -> Result<Vec<Vec<OsString>>, &'static str> {
        Values { files, name: self.name.clone(), icon: self.icon.clone(), desktop: None }.lines(&self.run, self.shell)
    }

    /// What is wrong with the command line, if anything is.
    fn problem(&self) -> Option<&'static str> {
        self.lines(vec!["/a".into()]).err().map(tr)
    }
}

struct Target {
    path: PathBuf,
    mime: String,
    is_dir: bool,
}

/// Everything about a window that the lookup needs, so that it can run elsewhere.
struct Ask {
    /// Empty for the space between files.
    files: Vec<PathBuf>,
    /// Which of them are folders.
    dirs: Vec<bool>,
    /// Looking inside files is for a few of them that are near; names have to do for thousands.
    look: bool,
    folder: PathBuf,
    other: Option<(PathBuf, Vec<PathBuf>)>,
    own: Vec<Own>,
    foreign: bool,
    geometry: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Own,
    Top,
    Actions,
    Scripts,
}

pub struct Offer {
    name: String,
    /// Submenus it sits in, outermost first.
    menu: Vec<String>,
    place: Place,
    run: Run,
    key: String,
}

#[derive(Clone)]
struct Run {
    lines: Vec<Vec<OsString>>,
    env: Arc<Vec<(&'static str, OsString)>>,
    folder: PathBuf,
    output: bool,
    own: bool,
}

thread_local! {
    /// What the menu that is open offers; its entries name a position in here.
    static OFFERS: RefCell<Vec<Offer>> = const { RefCell::new(vec![]) };
    static KEYS: Cell<usize> = const { Cell::new(0) };
}

fn target(path: &Path, is_dir: bool, look: bool) -> Target {
    let mime = if is_dir {
        "inode/directory".into()
    } else {
        let looked = look.then(|| gio::File::for_path(path).query_info("standard::content-type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok()?.content_type()).flatten();
        looked.unwrap_or_else(|| gio::content_type_guess(path.file_name(), None::<&[u8]>).0).into()
    };
    Target { path: path.into(), mime, is_dir }
}

fn ask(window: &Window) -> Option<Ask> {
    let pane = window.pane();
    if !pane.on_disk() {
        return None;
    }
    let selected = |p: &crate::pane::Pane| -> Vec<PathBuf> { p.selected().iter().map(|e| e.path()).collect() };
    let picked = pane.selected();
    let files: Vec<_> = picked.iter().map(|e| e.path()).collect();
    let folder = pane.location().folder().map(Path::to_owned).or_else(|| files.first()?.parent().map(Path::to_owned))?;
    let other = window.tab().other().and_then(|p| Some((p.location().folder()?.to_owned(), selected(&p))));
    let s = settings::get();
    let look = picked.len() <= 50 && !pane.is_far();
    Some(Ask { dirs: picked.iter().map(|e| e.is_dir()).collect(), look, files, folder, other, own: s.commands.clone(), foreign: s.foreign_commands, geometry: format!("{}x{}+0+0", window.width(), window.height()) })
}

/// Reads the disk.
fn collect(ask: &Ask) -> Vec<Offer> {
    let on_space = ask.files.is_empty();
    let menus = if ask.foreign { service::menu_files().0 } else { vec![] };
    let wanted = !ask.own.is_empty() || !menus.is_empty();
    let files = if on_space { std::slice::from_ref(&ask.folder) } else { &ask.files[..] };
    let targets: Vec<Target> = files.iter().enumerate().take_while(|_| wanted).map(|(i, p)| target(p, ask.dirs.get(i).is_none_or(|d| *d), ask.look)).collect();
    let mut all: Vec<Offer> = ask.own.iter().filter(|o| o.fits(&targets, on_space)).filter_map(|o| Some(offer(o, &ask.folder, o.lines(files.to_vec()).ok()?))).collect();
    all.extend(menus.iter().flat_map(|f| service::from_menu(f, &targets, ask)));
    if ask.foreign {
        all.extend(service::scripts(&service::scripts_folder(), ask));
    }
    all
}

fn offer(own: &Own, folder: &Path, lines: Vec<Vec<OsString>>) -> Offer {
    Offer { name: own.name.clone(), menu: vec![], key: own.key.clone(), place: Place::Own, run: Run { lines, env: Arc::default(), folder: folder.into(), output: own.output, own: true } }
}

/// The part of a context menu that comes from outside, or none.
pub async fn section(window: &Window) -> Option<gio::Menu> {
    let ask = ask(window)?;
    // A drive that does not answer must not keep the menu from opening.
    let found = glib::future_with_timeout(Duration::from_millis(500), gio::spawn_blocking(move || collect(&ask))).await.ok()?.ok()?;
    let menu = gio::Menu::new();
    let of = |place: Place| found.iter().enumerate().filter(move |(_, o)| o.place == place);
    let own = gio::Menu::new();
    // More than a handful would push everything else off the menu.
    let holder = if of(Place::Own).count() > 6 { &own } else { &menu };
    of(Place::Own).for_each(|(i, o)| add(holder, i, o));
    if own.n_items() > 0 {
        menu.append_submenu(Some(t!("My commands")), &own);
    }
    of(Place::Top).for_each(|(i, o)| add(&menu, i, o));
    for (place, title) in [(Place::Actions, t!("Actions")), (Place::Scripts, t!("Scripts"))] {
        let sub = gio::Menu::new();
        of(place).for_each(|(i, o)| add(&sub, i, o));
        if sub.n_items() > 0 {
            menu.append_submenu(Some(title), &sub);
        }
    }
    OFFERS.set(found);
    (menu.n_items() > 0).then_some(menu)
}

fn add(menu: &gio::Menu, index: usize, offer: &Offer) {
    let mut menu = menu.clone();
    for title in &offer.menu {
        let there = (0..menu.n_items()).find(|i| menu.item_attribute_value(*i, "label", None).and_then(|l| l.get::<String>()).as_deref() == Some(title)).and_then(|i| menu.item_link(i, "submenu")).and_downcast::<gio::Menu>();
        menu = there.unwrap_or_else(|| {
            let sub = gio::Menu::new();
            menu.append_submenu(Some(title), &sub);
            sub
        });
    }
    // An underscore in a menu marks a letter to press.
    let item = gio::MenuItem::new(Some(&offer.name.replace('_', "__")), None);
    item.set_action_and_target_value(Some("win.outside"), Some(&index.to_string().to_variant()));
    if !offer.key.is_empty() {
        item.set_attribute_value("accel", Some(&offer.key.to_variant()));
    }
    menu.append_item(&item);
}

pub fn install(window: &Window) {
    for (name, run) in [("outside", chosen as fn(&Window, usize)), ("own", run_own)] {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        action.connect_activate(glib::clone!(#[weak] window, move |_, index| if let Some(index) = index.and_then(|i| i.get::<String>()).and_then(|i| i.parse().ok()) {
            run(&window, index);
        }));
        window.add_action(&action);
    }
}

/// The keys of the user's own commands.
pub fn register(app: &adw::Application) {
    let own = settings::get().commands.clone();
    for i in 0..KEYS.replace(own.len()).max(own.len()) {
        let key = own.get(i).map_or("", |o| &o.key);
        let keys = [key];
        app.set_accels_for_action(&format!("win.own::{i}"), if key.is_empty() { &[] } else { &keys });
    }
}

fn chosen(window: &Window, index: usize) {
    if let Some((name, run)) = OFFERS.with_borrow(|all| all.get(index).map(|o| (o.name.clone(), o.run.clone()))) {
        start(window, name, run);
    }
}

#[cfg(debug_assertions)]
pub fn choose(window: &Window, name: &str) {
    match OFFERS.with_borrow(|all| all.iter().position(|o| o.name == name)) {
        Some(index) => chosen(window, index),
        None => eprintln!("script: nothing offers {name}"),
    }
}

/// Runs a command of the user's on what is selected, from its keys or the palette.
pub fn run_own(window: &Window, index: usize) {
    let (Some(own), Some(mut ask)) = (settings::get().commands.get(index).cloned(), ask(window)) else { return };
    if own.count == Count::Folder {
        ask.files.clear();
    }
    let window = window.clone();
    glib::spawn_future_local(async move {
        ask.own = vec![own.clone()];
        ask.foreign = false;
        let empty = ask.files.is_empty();
        let mut found = gio::spawn_blocking(move || collect(&ask)).await.unwrap_or_default();
        match found.pop() {
            Some(offer) => start(&window, offer.name, offer.run),
            None if empty => window.toast(&t!("Select what “{name}” should work on first", name = own.name)),
            None => window.toast(&t!("“{name}” is not meant for what is selected", name = own.name)),
        }
    });
}

fn start(window: &Window, name: String, run: Run) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let many = run.lines.len();
        if many > 20 && !run.output {
            let body = t!("“{name}” takes one file at a time, so it would be started {many} times at once.", name, many);
            if !ui::confirm(&window, t!("Start this many programs?"), &body, t!("Start them")).await {
                return;
            }
        }
        if run.output {
            return output::present(&window, &name, run);
        }
        for line in &run.lines {
            match spawn(&run, line, gio::SubprocessFlags::NONE) {
                Ok(process) => {
                    let (window, name, own) = (window.downgrade(), name.clone(), run.own);
                    glib::spawn_future_local(async move {
                        let done = process.wait_future().await.is_ok();
                        let code = if done && process.has_exited() { process.exit_status() } else { 0 };
                        // Other programs end with 1 when someone presses Cancel in them. 126 and 127 mean it never ran.
                        if ((own && code != 0) || code == 126 || code == 127) && let Some(window) = window.upgrade() {
                            window.toast(&t!("“{name}” ended with error {code}", name, code));
                        }
                    });
                }
                Err(e) => return window.toast(&t!("“{name}” could not be started. {why}", name, why = e.message())),
            }
        }
    });
}

fn spawn(run: &Run, line: &[OsString], flags: gio::SubprocessFlags) -> Result<gio::Subprocess, glib::Error> {
    let launcher = crate::lang::launcher(flags);
    launcher.set_cwd(&run.folder);
    run.env.iter().for_each(|(name, value)| launcher.setenv(name, value, true));
    launcher.spawn(&line.iter().map(OsString::as_os_str).collect::<Vec<&OsStr>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_commands_say_what_they_are_for() {
        let t = |name: &str, mime: &str| Target { path: name.into(), mime: mime.into(), is_dir: mime == "inode/directory" };
        let own = |kind, count| Own { kind, count, endings: ".tar.gz, *.JPG".into(), ..Own::default() };
        let (png, dir, jpg, tar) = (t("/a.png", "image/png"), t("/d.jpg", "inode/directory"), t("/b.jpg", "image/jpeg"), t("/c.tar.gz", "application/gzip"));
        assert!(own(Kind::Pictures, Count::Many).fits(&[t("/a", "image/png"), t("/b", "image/jpeg")], false));
        assert!(!own(Kind::Pictures, Count::One).fits(&[t("/a", "image/png"), t("/b", "image/jpeg")], false));
        assert!(!own(Kind::Files, Count::Many).fits(std::slice::from_ref(&dir), false));
        assert!(own(Kind::Folders, Count::Many).fits(std::slice::from_ref(&dir), false));
        assert!(own(Kind::Endings, Count::Many).fits(&[jpg, tar], false));
        assert!(!own(Kind::Endings, Count::Many).fits(&[png], false) && !own(Kind::Endings, Count::Many).fits(std::slice::from_ref(&dir), false));
        assert!(own(Kind::Anything, Count::Folder).fits(std::slice::from_ref(&dir), true) && !own(Kind::Anything, Count::Many).fits(&[dir], true));
        assert_eq!(Own { run: "a > b".into(), ..Own::default() }.problem(), Some(exec::NEEDS_SHELL));
        assert_eq!(Own { run: "a > b".into(), shell: true, ..Own::default() }.problem(), None);
    }
}
