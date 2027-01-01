//! What happens when something is opened.

use obsidra_core::{mark, t};
use super::{Column, Pane};
use crate::viewer;
use crate::window::{PaneExt, Window};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use crate::settings::ViewMode;
use obsidra_core::group::GroupBy;
use obsidra_core::sort::{Sort, SortBy};
use obsidra_core::{Entry, Location, archive};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

impl Pane {
    pub(super) fn open_row(&self, at: u32) {
        let imp = self.imp();
        // Rows of the place we are leaving no longer react.
        if imp.renaming.borrow().is_some() || imp.arriving.get().is_some() {
            return;
        }
        if self.view() == ViewMode::Photos && !self.is_choosing() {
            if !imp.list.is_selected(at) || self.selected_count() > 1 {
                self.select_rows(&[at]);
            }
            return self.act("preview");
        }
        if imp.list.is_selected(at) && self.selected_count() > 1 {
            return self.open_selected();
        }
        let entry = imp.list.entries().get(at as usize).cloned();
        if let Some(entry) = entry {
            self.open(vec![entry]);
        }
    }

    pub fn open_selected(&self) {
        self.open(self.selected().to_vec());
    }

    pub(super) fn open_in_tabs(&self) {
        self.open_tabs(&self.selected());
    }

    pub(super) fn open_tabs(&self, entries: &[Arc<Entry>]) {
        let Some(window) = self.window() else { return };
        entries.iter().filter_map(|e| self.place_of(e)).for_each(|to| window.open_tab(&to));
    }

    /// Where opening an entry leads inside the app; None for files other apps open.
    pub(super) fn place_of(&self, entry: &Entry) -> Option<Location> {
        match self.location() {
            Location::Archive { file, .. } if entry.is_dir() => Some(Location::Archive { inner: entry.path().strip_prefix(&file).ok()?.into(), file }),
            Location::Archive { .. } => None,
            _ if entry.is_dir() => Some(Location::Path(entry.path())),
            Location::Trash => None,
            _ if self.is_choosing() => None,
            // Packages say what they are first; from there a button leads into them.
            _ if obsidra_core::kinds::package::is_package(&entry.display_name()) && viewer::opens(&entry.display_name(), "").is_some() => None,
            // A packed log is for reading.
            _ if obsidra_core::text::log::is_log(&entry.display_name()) && viewer::opens(&entry.display_name(), "").is_some() => None,
            _ => archive::is_archive(&entry.display_name()).then(|| Location::Archive { file: entry.path(), inner: PathBuf::new() }),
        }
    }

    fn open(&self, entries: Vec<Arc<Entry>>) {
        let Some(window) = self.window() else { return };
        if let [one] = &entries[..]
            && let Some(to) = self.place_of(one)
        {
            return self.navigate(&to);
        }
        if let Some(chooser) = window.chooser() {
            return chooser.take(&window, entries.iter().map(|e| e.path()).collect());
        }
        let (places, files): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.is_dir());
        self.open_tabs(&places);
        if files.is_empty() {
            return;
        }
        if let ([one], true) = (&files[..], self.is_admin()) {
            return crate::transfers::offer_to_edit(&window, one.path());
        }
        if let Some(e) = files.iter().find(|e| self.is_locked(e)) {
            if files.len() == 1 && self.location() != Location::Trash {
                return crate::transfers::offer_to_edit(&window, e.path());
            }
            return window.toast(&t!("You don’t have permission to read “{name}”", name = e.display_name()));
        }
        match self.location() {
            Location::Trash => window.toast(t!("Restore this file from the trash to open it")),
            _ if files.len() > 30 => window.toast(t!("That is too many files to open at once")),
            Location::Archive { file, .. } => {
                for e in files {
                    let Ok(inner) = e.path().strip_prefix(&file).map(PathBuf::from) else { continue };
                    crate::tools::open_member(&window, &file, &inner, |window, copy| {
                        // An archive in an archive opens in place like any other.
                        if archive::is_archive(&copy.file_name().unwrap_or_default().to_string_lossy()) {
                            if !matches!(window.pane().location(), Location::Archive { .. }) {
                                return;
                            }
                            window.pane().navigate(&Location::Archive { file: copy, inner: PathBuf::new() });
                        } else if let Some(entry) = obsidra_core::list::entry_for(&copy) {
                            glib::spawn_future_local(open_files(window.clone(), vec![Arc::new(entry)]));
                        }
                    });
                }
            }
            _ => _ = glib::spawn_future_local(open_files(window, files)),
        }
    }

    pub(super) fn choose_app(&self) {
        if let (Some(entry), Some(window)) = (self.one_selected().filter(|e| !e.is_dir()), self.window()) {
            glib::spawn_future_local(async move {
                let mime = content_type(entry.path()).await;
                app_dialog(window.upcast_ref(), vec![entry.path()], &mime);
            });
        }
    }

    /// Check marks are set when a menu is about to show them.
    pub fn refresh_choices(&self) {
        let sort = self.sort();
        let set = |name: &str, state: glib::Variant| {
            if let Some(action) = self.imp().choices.borrow().as_ref().and_then(|g| g.lookup_action(name)).and_downcast::<gio::SimpleAction>() {
                action.set_state(&state);
            }
        };
        set("sort", sort_name(sort.by).to_variant());
        set("group", GROUPS.iter().find(|g| g.0 == self.group()).map_or("", |g| g.1).to_variant());
        set("descending", sort.descending.to_variant());
        set("folders-first", sort.folders_first.to_variant());
        Column::all().for_each(|c| set(&column_action(c), self.has_column(c).to_variant()));
    }

    /// The choices of the right-click menus that carry a state or a value.
    pub(super) fn install_choices(&self) {
        let group = gio::SimpleActionGroup::new();
        let text = Some(glib::VariantTy::STRING);
        let add = |name: &str, run: fn(&Pane, &str)| {
            let action = gio::SimpleAction::new(name, text);
            action.connect_activate(glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move |_, v| run(&pane, v.and_then(|v| v.str()).unwrap_or_default())
            ));
            group.add_action(&action);
        };
        add("open-app", |pane, id| {
            if id.is_empty() {
                if let Some(app) = pane.window().and_then(|w| w.application()) {
                    pane.selected().to_vec().into_iter().take(30).for_each(|e| viewer::open_some(&app, e, vec![], true));
                }
                return;
            }
            let Some(app) = crate::apps::all().iter().find(|a| a.id().is_some_and(|i| i == id)).cloned() else { return };
            if let Some(window) = pane.window() {
                launch(window.upcast_ref(), &app, pane.selected().iter().map(|e| e.path()).collect());
            }
        });
        add("template", |pane, path| {
            let source = PathBuf::from(path);
            if let (Some(window), Some(to)) = (pane.window(), pane.location().folder()) {
                crate::transfers::start(&window, obsidra_core::ops::Request::Copy { sources: vec![source], to: to.into() });
            }
        });
        add("copy-as", crate::tools::handy::copy_as);
        add("open-in", crate::tools::handy::open_in);
        add("new-kind", |pane, kind| if let Some(window) = pane.window() { crate::tools::handy::new_of_kind(&window, kind) });
        add("columns-everywhere", |pane, _| pane.columns_everywhere());
        add("columns-standard", |pane, _| pane.standard_columns());
        let choice = |name: &str, run: fn(&Pane, &str)| {
            let action = gio::SimpleAction::new_stateful(name, text, &"".to_variant());
            action.connect_activate(glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move |_, v| run(&pane, v.and_then(|v| v.str()).unwrap_or_default())
            ));
            group.add_action(&action);
        };
        choice("sort", |pane, name| if let Some(by) = std::iter::once(SortBy::Name).chain(Column::all().filter_map(Column::sort)).find(|by| sort_name(*by) == name) {
            pane.change_sort(|s| if s.by != by {
                *s = Sort { by, descending: by.starts_high(), then: None, ..*s }
            })
        });
        choice("group", |pane, name| if let Some((by, _)) = GROUPS.iter().find(|g| g.1 == name) {
            pane.set_group(*by)
        });
        let switch = |name: &str, run: Box<dyn Fn(&Pane)>| {
            let action = gio::SimpleAction::new_stateful(name, None, &false.to_variant());
            action.connect_activate(glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move |_, _| run(&pane)
            ));
            group.add_action(&action);
        };
        switch("descending", Box::new(|pane| pane.change_sort(|s| s.descending ^= true)));
        switch("folders-first", Box::new(|pane| pane.change_sort(|s| s.folders_first ^= true)));
        for c in Column::all() {
            switch(&column_action(c), Box::new(move |pane| pane.toggle_column(c)));
        }
        self.imp().choices.replace(Some(group.clone()));
        self.insert_action_group("listing", Some(&group));
    }
}

/// An order by the name of its column, which is also its name in the "listing.sort" action.
pub fn sort_name(by: SortBy) -> &'static str {
    if by == SortBy::Match { t!("Best match") } else { Column::all().find(|c| c.sort() == Some(by)).map_or(t!("Name"), |c| c.title(false)) }
}

pub fn column_action(c: Column) -> String {
    format!("column-{}", c.name().replace(' ', "-"))
}

pub const GROUPS: [(GroupBy, &str); 7] = [(GroupBy::Nothing, mark!("No groups")), (GroupBy::Name, mark!("First letter")), (GroupBy::Kind, mark!("Kind")), (GroupBy::Date, mark!("Date")), (GroupBy::Size, mark!("Size")), (GroupBy::Tag, mark!("Tag")), (GroupBy::Folder, mark!("Folder"))];

pub async fn content_type(path: PathBuf) -> glib::GString {
    let info = gio::File::for_path(&path).query_info_future("standard::content-type", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await;
    info.ok().and_then(|i| i.content_type()).unwrap_or_else(|| gio::content_type_guess(Some(&path), None::<&[u8]>).0)
}

/// Scripts and programs by their first bytes: on Windows drives every file claims to be executable.
fn first_bytes(entry: &Entry) -> [u8; 4] {
    let mut head = [0; 4];
    if entry.mode & 0o111 != 0
        && let Ok(mut f) = std::fs::File::open(entry.path())
    {
        let _ = f.read(&mut head);
    }
    head
}

/// Opens a private copy of a file, never running it.
pub fn open_copy(window: &Window, path: &std::path::Path) {
    glib::spawn_future_local(glib::clone!(
        #[weak]
        window,
        #[to_owned]
        path,
        async move {
            let mime = content_type(path.clone()).await;
            let read = path.clone();
            if viewer::opens(&path.file_name().unwrap_or_default().to_string_lossy(), &mime).is_some()
                && let Some(app) = window.application()
                && let Ok(Some(entry)) = gio::spawn_blocking(move || obsidra_core::list::entry_for(&read)).await
            {
                return viewer::open_some(&app, Arc::new(entry), vec![], false);
            }
            let app = crate::apps::of(&mime).default.clone().or_else(|| crate::apps::of("text/plain").default.clone());
            match app {
                Some(app) => launch(window.upcast_ref(), &app, vec![path]),
                None => app_dialog(window.upcast_ref(), vec![path], &mime),
            }
        }
    ));
}

/// Opens files where the user wants their kind to open: here, or in the app for it.
pub async fn open_files(window: Window, files: Vec<Arc<Entry>>) {
    if let Some(e) = files.iter().find(|e| e.kind == obsidra_core::Kind::Special) {
        return window.toast(&t!("“{name}” is a device or pipe, not a file", name = e.display_name()));
    }
    if let Some(e) = files.iter().find(|e| e.broken) {
        return window.toast(&t!("“{name}” points to a file that is gone", name = e.display_name()));
    }
    if let [one] = &files[..] {
        let entry = one.clone();
        let head = gio::spawn_blocking(move || first_bytes(&entry)).await.unwrap_or_default();
        let (script, program) = (head.starts_with(b"#!"), &head == b"\x7fELF");
        if script || program {
            match ask_to_run(&window, one, script).await.as_str() {
                "run" => return run(&window, one),
                "terminal" => return crate::tools::handy::run(&window, one),
                "view" => {}
                _ => return,
            }
        }
    }
    let mut by_type = BTreeMap::<glib::GString, Vec<PathBuf>>::new();
    let mut here: Vec<(viewer::Group, Arc<Entry>)> = vec![];
    for e in &files {
        let mime = content_type(e.path()).await;
        match viewer::opens(&e.display_name(), &mime) {
            Some(group) => here.push((group, e.clone())),
            None => by_type.entry(mime).or_default().push(e.path()),
        }
    }
    view(&window, here);
    for (mime, paths) in by_type {
        match crate::apps::of(&mime).default.clone() {
            Some(app) => launch(window.upcast_ref(), &app, paths),
            // Nothing is unknown here: what no app opens is shown as what it is made of. Other apps are in its menu.
            None => if let Some(app) = window.application() {
                files.iter().filter(|e| paths.contains(&e.path())).for_each(|e| viewer::open_some(&app, e.clone(), vec![], true));
            },
        }
    }
}

/// Pictures and films that are opened together share a window; each other file gets its own.
fn view(window: &Window, files: Vec<(viewer::Group, Arc<Entry>)>) {
    let Some(app) = window.application() else { return };
    let one = files.len() == 1;
    let mut shared = vec![];
    for (group, entry) in &files {
        gtk::RecentManager::default().add_item(&gio::File::for_path(entry.path()).uri());
        let together = matches!(group, viewer::Group::Pictures | viewer::Group::Media);
        if together && std::mem::replace(&mut shared, vec![*group]).contains(group) {
            continue;
        }
        let beside = if one {
            let mut opens = viewer::opens_each();
            window.try_pane().map(|p| p.shown()).unwrap_or_default().into_iter().filter(|e| !e.is_dir() && opens(e) == Some(*group)).collect()
        } else if together {
            files.iter().filter(|(g, _)| g == group).map(|(_, e)| e.clone()).collect()
        } else {
            vec![]
        };
        viewer::open_some(&app, entry.clone(), beside, one || !together);
    }
}

async fn ask_to_run(window: &Window, entry: &Entry, readable: bool) -> glib::GString {
    let what = if readable { t!("This is a script. Running it can change your files; viewing it is safe.") } else { t!("This is a program. Only run it if you trust where it came from.") };
    let ask = adw::AlertDialog::new(Some(&t!("Run “{name}”?", name = entry.display_name())), Some(what));
    ask.add_response("cancel", t!("Cancel"));
    ask.add_response("view", t!("View"));
    ask.add_response("terminal", t!("Run in the terminal"));
    ask.add_response("run", t!("Run"));
    ask.set_close_response("cancel");
    ask.set_default_response(Some(if readable { "view" } else { "cancel" }));
    ask.choose_future(Some(window)).await
}

fn run(window: &Window, entry: &Entry) {
    let launcher = crate::lang::launcher(gio::SubprocessFlags::STDIN_INHERIT);
    launcher.set_cwd(&*entry.dir);
    if let Err(e) = launcher.spawn(&[entry.path().as_os_str()]) {
        window.toast(&t!("“{name}” could not be started: {why}", name = entry.display_name(), why = e.message()));
    }
}

fn launch(window: &gtk::Window, app: &gio::AppInfo, paths: Vec<PathBuf>) {
    let (window, app) = (window.clone(), app.clone());
    glib::spawn_future_local(async move {
        if let Err(why) = start_app(&window, &app, paths).await {
            viewer::tell(&window, &why);
        }
    });
}

pub async fn start_app(on: &impl IsA<gtk::Widget>, app: &gio::AppInfo, paths: Vec<PathBuf>) -> Result<(), String> {
    let uris: Vec<glib::GString> = paths.iter().map(|p| gio::File::for_path(p).uri()).collect();
    let context = crate::lang::context(Some(on.upcast_ref()));
    let list: Vec<&str> = uris.iter().map(|u| u.as_str()).collect();
    app.launch_uris_future(&list, Some(&context)).await.map_err(|e| t!("{name} did not start: {why}", name = app.display_name(), why = e.message()))?;
    // Private copies of root's files are nobody's recent files.
    paths.iter().zip(&list).filter(|(p, _)| !p.starts_with(glib::user_runtime_dir())).for_each(|(_, u)| _ = gtk::RecentManager::default().add_item(u));
    Ok(())
}

/// Every app, the fitting ones first. Obsidra leads them for the kinds it knows, and for others shows their bytes.
pub fn app_dialog(window: &gtk::Window, paths: Vec<PathBuf>, mime: &str) {
    let name = paths.first().and_then(|p| p.file_name()).unwrap_or(OsStr::new("")).to_string_lossy().into_owned();
    let kind = crate::icons::describe(mime);
    let known = viewer::knows(&name, mime);
    let mut apps = crate::apps::of(mime).recommended.clone();
    apps.retain(|a| a.should_show() && !viewer::ours(a));
    let fitting = apps.len();
    let mut rest: Vec<_> = crate::apps::all().iter().filter(|a| a.should_show() && !viewer::ours(a) && !apps.iter().any(|b| b.id() == a.id())).cloned().collect();
    rest.sort_by_cached_key(|a| a.display_name().to_lowercase());
    apps.extend(rest);
    // None is Obsidra itself.
    let mut apps: Vec<Option<gio::AppInfo>> = apps.into_iter().map(Some).collect();
    apps.insert(if known { 0 } else { fitting }, None);
    let fitting = fitting + usize::from(known);

    let search = gtk::SearchEntry::builder().placeholder_text(t!("Search apps")).hexpand(true).build();
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::Single).build();
    let add = glib::clone!(#[weak] list, move |app: &Option<gio::AppInfo>| {
        let (title, about) = match app {
            Some(app) => (app.display_name(), app.description().unwrap_or_default()),
            None => ("Obsidra".into(), if known { t!("Opens it in a window of its own") } else { t!("Shows its text or its bytes") }.into()),
        };
        let row = adw::ActionRow::builder().title(glib::markup_escape_text(&title)).subtitle(glib::markup_escape_text(&about)).subtitle_lines(1).title_lines(1).build();
        match app {
            Some(app) => row.add_prefix(&crate::icons::outside(app.icon().as_ref(), 32)),
            None => row.add_prefix(&gtk::Image::builder().pixel_size(32).icon_name(crate::APP_ID).build()),
        }
        list.append(&row);
    });
    // The ones on the screen, and the many others while nothing else happens.
    let (now, later) = apps.split_at(apps.len().min(fitting.max(12)));
    now.iter().for_each(&add);
    let mut later = Vec::from(later).into_iter();
    glib::idle_add_local(move || {
        later.by_ref().take(8).for_each(|app| add(&app));
        if later.len() > 0 { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
    });
    let headings = move |row: &gtk::ListBoxRow, _: Option<&gtk::ListBoxRow>| {
        let title = match row.index() as usize {
            0 if fitting > 0 => t!("Fits this file"),
            i if i == fitting => t!("All apps"),
            _ => return row.set_header(gtk::Widget::NONE),
        };
        row.set_header(Some(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["app-heading", "soft"]).build()));
    };
    list.set_header_func(headings);
    let titles: Vec<String> = apps.iter().map(|a| a.as_ref().map_or_else(|| "obsidra".into(), |a| a.display_name().to_lowercase())).collect();
    list.set_filter_func(glib::clone!(
        #[weak]
        search,
        #[upgrade_or]
        true,
        move |row| titles[row.index() as usize].contains(&search.text().to_lowercase())
    ));
    list.select_row(list.row_at_index(0).as_ref());
    let empty = gtk::Label::builder().label(t!("No app with that name")).css_classes(["soft"]).margin_top(24).margin_bottom(24).build();
    list.set_placeholder(Some(&empty));

    let always = gtk::CheckButton::with_label(&t!("Always use it for this type ({kind})", kind));
    let open = gtk::Button::builder().label(t!("Open")).css_classes(["suggested-action"]).sensitive(!apps.is_empty()).build();
    let bar = gtk::Box::builder().spacing(12).css_classes(["app-bar"]).build();
    always.set_hexpand(true);
    bar.append(&always);
    bar.append(&open);
    let inside = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["app-page"]).build();
    inside.append(&search);
    inside.append(&list);
    let page = adw::ToolbarView::new();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Open with"), &name)).build());
    page.set_content(Some(&gtk::ScrolledWindow::builder().child(&inside).hscrollbar_policy(gtk::PolicyType::Never).build()));
    page.add_bottom_bar(&bar);
    let dialog = adw::Dialog::builder().title(t!("Open with")).content_width(440).content_height(560).child(&page).build();

    search.connect_search_changed(glib::clone!(
        #[weak]
        list,
        move |_| {
            list.invalidate_filter();
            let first = (0..).map_while(|i| list.row_at_index(i)).find(|r| r.is_child_visible());
            list.select_row(first.as_ref());
        }
    ));
    let mime = mime.to_owned();
    let go = std::rc::Rc::new(glib::clone!(
        #[weak]
        window,
        #[weak]
        list,
        #[weak]
        dialog,
        move || {
            let Some(app) = list.selected_row().and_then(|r| apps.get(r.index() as usize)) else { return };
            if always.is_active()
                && let Err(e) = viewer::always(&mime, app.as_ref())
            {
                viewer::tell(&window, &t!("Could not remember that choice: {why}", why = e.message()));
            }
            match (app, window.application().and_downcast::<adw::Application>()) {
                (Some(app), _) => launch(&window, app, paths.clone()),
                (None, Some(app)) => viewer::open_paths(&app, paths.clone()),
                _ => {}
            }
            dialog.close();
        }
    ));
    open.connect_clicked(glib::clone!(#[strong] go, move |_| go()));
    search.connect_activate(glib::clone!(#[strong] go, move |_| go()));
    list.connect_row_activated(move |_, _| go());
    list.set_activate_on_single_click(false);
    dialog.present(Some(window));
    search.grab_focus();
}
