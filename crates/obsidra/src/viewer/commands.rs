//! What the window can do with the file itself, whatever is in it.

use obsidra_core::t;
use super::{Done, Frame, Group, Way, always, kind_of, open};
use crate::chooser::{self, Ask, What};
use crate::pane::{app_dialog, content_type, start_app};
use crate::{dbus, ui};
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::ops::{self, Answer, Choice, Control, Report, Request, names};
use obsidra_core::text;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Does it off the interface thread. Nothing is ever replaced.
async fn change(request: Request) -> Result<ops::Undo, String> {
    let done = gio::spawn_blocking(move || ops::run(&request, &Control::default(), &|_| Choice { answer: Answer::Cancel, for_all: false })).await;
    let Report { failed, undo, .. } = done.map_err(|_| t!("Something went wrong.").to_owned())?;
    match failed.into_iter().next() {
        Some(f) => Err(f.why),
        None => undo.ok_or_else(|| t!("Something else with this name is already there.").to_owned()),
    }
}

fn is_ours(app: &gio::AppInfo) -> bool {
    app.id().is_some_and(|id| id.starts_with(crate::APP_ID))
}

/// The apps for a type, the usual one first, without ourselves.
fn apps(mime: &str) -> Vec<gio::AppInfo> {
    let mut all: Vec<gio::AppInfo> = vec![];
    for app in gio::AppInfo::default_for_type(mime, false).into_iter().chain(gio::AppInfo::recommended_for_type(mime)) {
        if !is_ours(&app) && !all.iter().any(|a| a.id() == app.id()) {
            all.push(app);
        }
    }
    all
}

impl Frame {
    pub(super) fn connect_commands(self: &Rc<Self>, actions: &gio::SimpleActionGroup) {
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
        add("outside", "<Ctrl>o", Frame::outside);
        add("folder", "", |f| if let Some(app) = f.app() {
            let window = crate::front_window(&app);
            dbus::reveal(&window, vec![f.path()]);
            window.present();
        });
        add("copy-path", "<Ctrl><Shift>c", |f| {
            f.window.clipboard().set_text(&f.path().to_string_lossy());
            f.toast(t!("Copied the path"));
        });
        add("as-usual", "", |f| f.show_way(Way::Usual));
        add("as-text", "", |f| f.show_way(Way::Text));
        add("as-bytes", "", |f| f.show_way(Way::Bytes));
        add("rename", "F2", Frame::rename);
        add("save-as", "<Ctrl><Shift>s", Frame::save_as);
        add("properties", "<Alt>Return", |f| if let Some(app) = f.app() {
            let window = crate::window::all(&app).into_iter().next();
            match window {
                Some(window) => crate::transfers::properties_on(&window, f.window.upcast_ref(), vec![f.path()]),
                None => dbus::show(&app, "ShowItemProperties", vec![f.path()]),
            }
        });
        add("trash", "", Frame::trash);
        add("other-app", "", |f| {
            let (path, mime) = (f.path(), f.mime.borrow().clone());
            app_dialog(f.window.upcast_ref(), vec![path], &mime);
        });
        let with = |name: &str, run: fn(&Rc<Frame>, &str)| {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            action.connect_activate(glib::clone!(#[weak(rename_to = frame)] self, move |_, v| run(&frame, v.and_then(|v| v.str()).unwrap_or_default())));
            actions.add_action(&action);
        };
        with("open-in", |f, id| if let Some(app) = apps(&f.mime.borrow()).into_iter().find(|a| a.id().is_some_and(|i| i == id)) {
            f.launch(app);
        });
        with("always-in", |f, id| {
            let mime = f.mime.borrow().clone();
            let app = apps(&mime).into_iter().find(|a| a.id().is_some_and(|i| i == id));
            let kind = crate::icons::describe(&mime);
            let name = app.as_ref().map_or_else(|| "Obsidra".into(), |a| a.display_name());
            match always(&mime, app.as_ref()) {
                Ok(()) => f.toast(&t!("Files of the type “{kind}” open in {name} now", kind, name)),
                Err(e) => f.toast(&t!("Could not remember that choice: {why}", why = e.message())),
            }
            f.make_menu();
        });
        self.window.add_controller(keys);
    }

    pub(super) fn app(&self) -> Option<adw::Application> {
        self.window.application().and_downcast()
    }

    /// Built for each file: the apps that fit and the reader's own entries differ.
    pub(super) fn make_menu(self: &Rc<Self>) {
        let menu = gio::Menu::new();
        let section = |entries: &[(&str, &str)]| {
            let part = gio::Menu::new();
            entries.iter().for_each(|(label, action)| part.append(Some(label), Some(&format!("view.{action}"))));
            part
        };
        if let Some((own, actions)) = self.reader().and_then(|r| r.menu()) {
            self.window.insert_action_group("read", Some(&actions));
            menu.append_section(None, &own);
        }
        let mime = self.mime.borrow().clone();
        let way = self.reader().map(|r| r.way()).unwrap_or_default();
        let special = kind_of(&self.entry.borrow().display_name(), &mime).is_some_and(|k| k.group != Group::Text) || obsidra_core::text::log::is_log(&self.entry.borrow().display_name());
        let ways = [(Way::Usual, t!("Show as usual"), "as-usual"), (Way::Text, t!("Show as text"), "as-text"), (Way::Bytes, t!("Show the bytes"), "as-bytes")];
        let ways: Vec<_> = ways.into_iter().filter(|w| w.0 != way && (w.0 != Way::Usual || special)).map(|w| (w.1, w.2)).collect();
        menu.append_section(None, &section(&ways));
        let apps = apps(&mime);
        let choice = |to: &gio::Menu, label: &str, action: &str, id: &str| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some(&format!("view.{action}")), Some(&id.to_variant()));
            to.append_item(&item);
        };
        let (with, always) = (gio::Menu::new(), gio::Menu::new());
        choice(&always, "Obsidra", "always-in", "");
        for app in apps.iter().take(8) {
            if let Some(id) = app.id() {
                choice(&with, &app.display_name(), "open-in", &id);
                choice(&always, &app.display_name(), "always-in", &id);
            }
        }
        with.append(Some(t!("Other app…")), Some("view.other-app"));
        let opening = gio::Menu::new();
        opening.append_submenu(Some(t!("Open with")), &with);
        opening.append_submenu(Some(t!("Always open files like this in")), &always);
        menu.append_section(None, &opening);
        menu.append_section(None, &section(&[(t!("Show in folder"), "folder"), (t!("Copy path"), "copy-path"), (t!("Properties"), "properties")]));
        menu.append_section(None, &section(&[(t!("Rename…"), "rename"), (t!("Save as…"), "save-as"), (t!("Move to trash"), "trash")]));
        menu.append_section(None, &section(&[(t!("Full screen"), "fullscreen")]));
        self.menu.set_menu_model(Some(&menu));
    }

    fn launch(self: &Rc<Self>, app: gio::AppInfo) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            if let Err(why) = start_app(&frame.window, &app, vec![frame.path()]).await {
                frame.toast(&why);
            }
        }));
    }

    /// Hands the file to the app that would open it without us.
    fn outside(self: &Rc<Self>) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let mime = content_type(frame.path()).await;
            match apps(&mime).into_iter().next() {
                Some(app) => frame.launch(app),
                None => frame.toast(t!("No other app is installed for this kind of file")),
            }
        }));
    }

    fn rename(self: &Rc<Self>) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let from = frame.path();
            let old = ops::name_of(&from).to_string_lossy().into_owned();
            let Some(new) = ui::ask_text(&frame.window, t!("Rename"), &old, t!("Rename")).await.filter(|n| *n != old) else { return };
            if let Some(why) = names::problem(new.as_ref()) {
                return frame.toast(why);
            }
            let to = from.with_file_name(&new);
            if let Err(why) = change(Request::Rename(vec![(from.clone(), to.clone())])).await {
                return frame.toast(&t!("“{old}” was not renamed. {why}", old, why));
            }
            let (moved, there) = (from, to.clone());
            let entry = gio::spawn_blocking(move || {
                obsidra_core::tags::moved(&moved, &there);
                obsidra_core::list::entry_for(&there)
            }).await;
            if let Ok(Some(entry)) = entry {
                frame.now_called(Arc::new(entry));
            }
        }));
    }

    /// The file has another name now. What is not saved stays on the screen.
    fn now_called(self: &Rc<Self>, entry: Arc<obsidra_core::Entry>) {
        let old = self.path();
        if let Some(one) = self.beside.borrow_mut().iter_mut().find(|e| e.path() == old) {
            *one = entry.clone();
        }
        if let Some(reader) = self.reader().filter(|r| r.unsaved()) {
            self.entry.replace(entry.clone());
            self.window.set_title(Some(&entry.display_name()));
            self.unnotice("gone");
            self.watch(&entry);
            reader.renamed(&old);
            self.refresh();
        } else {
            self.show(entry);
        }
    }

    fn trash(self: &Rc<Self>) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let path = frame.path();
            let name = ops::name_of(&path).to_string_lossy().into_owned();
            if crate::settings::get().confirm_trash && !ui::confirm(&frame.window, &t!("Move “{name}” to the trash?", name), t!("You can restore it from there."), t!("Move to trash")).await {
                return;
            }
            // What is typed but not saved goes with the file.
            if frame.reader().is_some_and(|r| r.unsaved()) && !ui::confirm(&frame.window, &t!("Move “{name}” to the trash?", name), t!("It has changes that are not saved. They are lost."), t!("Move to trash")).await {
                return;
            }
            // Before the file goes, so that nobody says it is missing.
            frame.monitor.take();
            let undo = match change(Request::Trash(vec![path.clone()])).await {
                Ok(undo) => undo,
                Err(why) => {
                    let entry = frame.entry.borrow().clone();
                    frame.watch(&entry);
                    return frame.toast(&t!("“{name}” was not moved to the trash. {why}", name, why));
                }
            };
            if let Some(reader) = frame.reader() {
                reader.forget();
            }
            let at = frame.place.get();
            let next = {
                let mut beside = frame.beside.borrow_mut();
                beside.retain(|e| e.path() != path);
                at.min(beside.len().saturating_sub(1))
            };
            if frame.beside.borrow().is_empty() {
                // The way back stays in the file manager, if there is one.
                if let Some(window) = frame.app().and_then(|a| crate::window::all(&a).into_iter().next()) {
                    crate::transfers::told(&window, &t!("Moved “{name}” to the trash", name), undo);
                }
                frame.closing.set(true);
                return frame.window.close();
            }
            frame.go_to(Some(next));
            let toast = adw::Toast::builder().title(t!("Moved “{name}” to the trash", name)).use_markup(false).button_label(t!("Undo")).build();
            let undo = std::cell::Cell::new(Some(undo));
            toast.connect_button_clicked(glib::clone!(#[weak] frame, move |_| if let Some(undo) = undo.take() {
                let path = path.clone();
                glib::spawn_future_local(glib::clone!(#[weak] frame, async move {
                    let back = gio::spawn_blocking(move || {
                        let report = ops::undo(&undo, &Control::default());
                        report.failed.is_empty().then(|| obsidra_core::list::entry_for(&path)).flatten()
                    }).await;
                    let Ok(Some(entry)) = back else { return frame.toast(t!("It could not be brought back. Look for it in the trash.")) };
                    let entry = Arc::new(entry);
                    {
                        let mut beside = frame.beside.borrow_mut();
                        if !beside.contains(&entry) {
                            let at = at.min(beside.len());
                            beside.insert(at, entry);
                        }
                    }
                    frame.go_to(Some(at));
                }));
            }));
            frame.show_toast(toast);
        }));
    }

    /// Tells that the file was written anew, with a way back; in the file manager when this window is closing.
    pub fn saved(self: &Rc<Self>, name: &str, undo: ops::Undo) {
        let title = t!("Saved “{name}”. The one before is in the trash.", name);
        if self.closing.get() {
            if let Some(window) = self.app().and_then(|a| crate::window::all(&a).into_iter().next()) {
                crate::transfers::told(&window, &title, undo);
            }
            return;
        }
        if undo.steps.is_empty() {
            return self.toast(&t!("Saved “{name}”", name));
        }
        let toast = adw::Toast::builder().title(title).use_markup(false).button_label(t!("Undo")).timeout(8).build();
        let undo = std::cell::Cell::new(Some(undo));
        toast.connect_button_clicked(glib::clone!(#[weak(rename_to = frame)] self, move |_| if let Some(undo) = undo.take() {
            glib::spawn_future_local(async move {
                let back = gio::spawn_blocking(move || ops::undo(&undo, &Control::default()).failed.is_empty()).await;
                frame.toast(if back.unwrap_or(false) { t!("It is as it was before") } else { t!("It could not be brought back. Look for it in the trash.") });
            });
        }));
        self.show_toast(toast);
    }

    /// Asks for a name and saves there what is on the screen, or a copy of the file.
    pub fn save_as(self: &Rc<Self>) {
        let from = self.path();
        let folder = from.parent().filter(|d| text::may_write(d)).map(Into::into);
        let name = self.reader().and_then(|r| r.copy_name()).unwrap_or_else(|| ops::name_of(&from).into());
        let question = Ask { what: What::Save, title: t!("Save as").into(), name: Some(name), folder, app: "obsidra:view".into(), ..Default::default() };
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            if let Some(to) = chooser::ask(&frame.window, question).await.and_then(|a| a.path()) {
                frame.save_to(to);
            }
        }));
    }

    /// The person has agreed to replace what is there: the file dialog asks.
    pub fn save_to(self: &Rc<Self>, to: PathBuf) {
        let Some(reader) = self.reader() else { return };
        let shown = to.clone();
        let done: Done = Box::new(glib::clone!(#[weak(rename_to = frame)] self, move |done| if done {
            glib::spawn_future_local(async move {
                let path = shown.clone();
                if let (Ok(Some(entry)), Some(app)) = (gio::spawn_blocking(move || obsidra_core::list::entry_for(&path)).await, frame.app()) {
                    let name = entry.display_name().into_owned();
                    // Going on with the new file is what every editor does.
                    if let Some(reader) = frame.reader() {
                        reader.forget();
                    }
                    let entry = Arc::new(entry);
                    if frame.path() != shown && super::OPEN.with_borrow(|all| all.iter().any(|f| f.path() == shown)) {
                        open(app.upcast_ref(), entry, vec![]);
                    } else {
                        frame.beside.borrow_mut().clear();
                        frame.folder.take();
                        frame.show(entry);
                    }
                    frame.toast(&t!("Saved as “{name}”", name));
                }
            });
        }));
        let Some(done) = reader.save_to(to.clone(), done) else { return };
        let from = self.path();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = frame)] self, async move {
            let copied = gio::spawn_blocking(move || copy(&from, &to)).await;
            match copied {
                Ok(Ok(())) => done(true),
                Ok(Err(e)) => frame.toast(&t!("The copy was not saved. {why}", why = ops::explain(&e))),
                Err(_) => frame.toast(t!("The copy was not saved.")),
            }
        }));
    }
}

/// Written beside and renamed, so a full drive never costs the file that was there.
fn copy(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    let same = from.canonicalize()?;
    if to.canonicalize().is_ok_and(|t| t == same) {
        return Ok(());
    }
    let part = ops::temp_in(to.parent().ok_or(std::io::ErrorKind::NotFound)?);
    let work = || {
        std::fs::copy(from, &part)?;
        std::fs::File::open(&part)?.sync_all()?;
        std::fs::rename(&part, to)
    };
    work().inspect_err(|_| _ = std::fs::remove_file(&part))
}
