mod actions;
mod apps;
mod around;
mod bundle;
mod chooser;
mod clipboard;
mod cloud;
mod icons;
mod menu;
mod commands;
mod compare;
mod connect;
mod console;
mod dbus;
mod finder;
mod folder_look;
mod home;
mod index;
mod lang;
mod model;
mod pages;
mod palette;
mod pane;
mod pathbar;
mod places;
mod portal;
mod prefs;
mod preview;
#[cfg(debug_assertions)]
mod script;
mod save;
mod searches;
mod session;
mod settings;
mod shelf;
mod start;
mod thumbs;
mod sidebar;
mod tools;
mod transfers;
mod tree;
mod ui;
mod viewer;
mod wallpaper;
mod watch;
mod window;
mod workspaces;

use obsidra_core::{mark, t};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::Location;
use std::path::PathBuf;

pub const APP_ID: &str = "io.github.maremon7415.Obsidra";
const RESOURCES: &str = "/io/github/maremon7415/Obsidra";

fn main() -> glib::ExitCode {
    if std::env::args_os().nth(1).is_some_and(|a| a == "--thumbnail-worker") {
        return if thumbs::draw::worker() { glib::ExitCode::SUCCESS } else { glib::ExitCode::FAILURE };
    }
    if std::env::args_os().nth(1).is_some_and(|a| a == "--page-worker") {
        return if pages::worker::run() { glib::ExitCode::SUCCESS } else { glib::ExitCode::FAILURE };
    }
    if std::env::args_os().nth(1).is_some_and(|a| a == "--page-writer") {
        return glib::ExitCode::from(pages::write::run() as u8);
    }
    if std::env::args_os().nth(1).is_some_and(|a| a == "--portal") {
        return portal::run();
    }
    if std::env::args_os().nth(1).is_some_and(|a| a == "--search-service") {
        return finder::run();
    }
    load_resources();
    lang::begin();
    let _ = obsidra_core::words::PDF.set(pages::words_of);
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::HANDLES_COMMAND_LINE;
    let alone = std::env::var_os("OBSIDRA_NEW_INSTANCE").is_some();
    if alone {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = start::app(flags);
    let flag = |name: &str, kind, help: &str, value| app.add_main_option(name, glib::Char::from(0), glib::OptionFlags::NONE, kind, help, value);
    flag("version", glib::OptionArg::None, t!("Print the version"), None);
    flag("new-window", glib::OptionArg::None, t!("Open in a new window"), None);
    flag("new-tab", glib::OptionArg::None, t!("Open a new tab"), None);
    flag("select", glib::OptionArg::Filename, t!("Open the folder of FILE with it selected"), Some("FILE"));
    flag("view", glib::OptionArg::None, t!("Show files in a window of their own"), None);
    flag("trash", glib::OptionArg::None, t!("Open the trash"), None);
    flag("home", glib::OptionArg::None, t!("Open the home folder"), None);
    flag(glib::OPTION_REMAINING, glib::OptionArg::FilenameArray, t!("Folders or addresses to open"), Some(t!("[FOLDER…]")));
    app.connect_handle_local_options(|_, options| {
        if options.contains("version") {
            println!("obsidra {}", env!("CARGO_PKG_VERSION"));
            return std::ops::ControlFlow::Break(glib::ExitCode::SUCCESS);
        }
        std::ops::ControlFlow::Continue(())
    });
    app.connect_startup(move |app| {
        load_style();
        lang::turn();
        actions::register(app);
        commands::register(app);
        launcher_actions(app);
        let keys = std::cell::RefCell::new(settings::get().keys.clone());
        let own = std::cell::RefCell::new(settings::get().commands.clone());
        settings::on_change(glib::clone!(#[weak] app, #[upgrade_or] false, move |s| {
            if keys.replace(s.keys.clone()) != s.keys {
                actions::register(&app);
            }
            if own.replace(s.commands.clone()) != s.commands {
                commands::register(&app);
            }
            true
        }));
        if !alone {
            dbus::serve(app);
            stay_ready(app);
        }
        tools::begin_receiving(app);
    });
    app.connect_window_added(|_, window| {
        static ONCE: std::sync::Once = std::sync::Once::new();
        // GTK's tool for developers opens with two of our own keys, and takes the app down when a mouse is unplugged.
        window.connect_enable_debugging(|w, _| {
            w.stop_signal_emission_by_name("enable-debugging");
            true
        });
        if let Some(window) = window.downcast_ref::<window::Window>().filter(|w| w.chooser().is_none()) {
            ONCE.call_once(|| {
                // After the first folder is on the screen.
                glib::timeout_add_seconds_local_once(1, glib::clone!(#[weak] window, move || {
                    transfers::offer_unfinished(&window);
                    viewer::text::offer_unsaved(&window);
                }));
                index::begin();
            });
        }
    });
    app.connect_activate(|app| start(app, false));
    app.connect_open(|app, files, _| show_places(app, files.iter().filter_map(place).collect(), false));
    app.connect_command_line(|app, line| {
        let options = line.options_dict();
        let fresh = options.contains("new-window");
        // Relative names belong to the shell that asked, not to the instance already running.
        let full = |p: &PathBuf| line.create_file_for_arg(p);
        let mut places: Vec<Place> = options.lookup::<Vec<PathBuf>>(glib::OPTION_REMAINING).ok().flatten().unwrap_or_default().iter().filter_map(|p| place(&full(p))).collect();
        if options.contains("home") {
            places.push(Place::File(glib::home_dir()));
        }
        if options.contains("trash") {
            places.push(Place::Known(Location::Trash));
        }
        if options.contains("new-tab") {
            places.push(Place::Known(Location::Home));
        }
        if let Ok(Some(file)) = options.lookup::<PathBuf>("select") && let Some(file) = full(&file).path() {
            let window = if fresh { window::Window::new(app) } else { front_window(app) };
            dbus::reveal(&window, vec![file]);
            window.present();
        } else if options.contains("view") && !places.is_empty() {
            let files = places.into_iter().filter_map(|p| if let Place::File(path) = p { Some(path) } else { None }).collect();
            viewer::open_paths(app, files);
        } else if places.is_empty() {
            start(app, fresh);
        } else {
            show_places(app, places, fresh);
        }
        glib::ExitCode::SUCCESS
    });
    let code = app.run();
    drop(app);
    settings::finish();
    lang::end();
    viewer::media::engine::end(code)
}

/// Where a program or the command line wants to go.
enum Place {
    File(PathBuf),
    Known(Location),
    Server(String),
}

fn place(file: &gio::File) -> Option<Place> {
    let scheme = file.uri_scheme().unwrap_or_default().to_lowercase();
    match scheme.as_str() {
        "trash" => Some(Place::Known(Location::Trash)),
        "recent" => Some(Place::Known(Location::Recent)),
        // A server that is connected already has a folder.
        _ => file.path().map(Place::File).or_else(|| connect::knows(&scheme).then(|| Place::Server(file.uri().into()))),
    }
}

/// What the launcher and the desktop's search call by name over D-Bus. The first four are the actions in the desktop file.
fn launcher_actions(app: &adw::Application) {
    let add = |name: &str, run: fn(&adw::Application)| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(#[weak] app, move |_, _| run(&app)));
        app.add_action(&action);
    };
    add("new-window", |app| start(app, true));
    add("new-tab", |app| show_places(app, vec![Place::Known(Location::Home)], false));
    add("home", |app| show_places(app, vec![Place::File(glib::home_dir())], false));
    add("trash", |app| show_places(app, vec![Place::Known(Location::Trash)], false));
    let search = gio::SimpleAction::new("search", Some(glib::VariantTy::STRING));
    search.connect_activate(glib::clone!(#[weak] app, move |_, words| {
        let query = words.and_then(|w| w.get::<String>()).unwrap_or_default();
        show_places(&app, vec![Place::Known(Location::Search { root: glib::home_dir(), query, contents: false, how: obsidra_core::search::How { everywhere: true, ..Default::default() } })], false);
    }));
    app.add_action(&search);
    let reveal = gio::SimpleAction::new("reveal", Some(glib::VariantTy::STRING));
    reveal.connect_activate(glib::clone!(#[weak] app, move |_, uri| {
        if let Some(path) = uri.and_then(|u| u.str()).and_then(|u| gio::File::for_uri(u).path()) {
            let window = front_window(&app);
            dbus::reveal(&window, vec![path]);
            window.present();
        }
    }));
    app.add_action(&reveal);
}

/// Without windows the app waits for ten minutes, at no cost but little memory: the next window is there at once.
fn stay_ready(app: &adw::Application) {
    let set = glib::clone!(#[weak] app, #[upgrade_or] false, move |s: &settings::Settings| {
        app.set_inactivity_timeout(if s.stay_ready { 10 * 60 * 1000 } else { 0 });
        true
    });
    set(&settings::get());
    settings::on_change(set);
    app.connect_window_removed(|app, _| {
        if app.windows().is_empty() {
            thumbs::forget();
            pane::give_memory_back();
        }
    });
    // After an update the new version is the one to open.
    let Some(monitor) = bundle::image().or_else(|| std::env::current_exe().ok()).and_then(|exe| gio::File::for_path(exe).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE).ok()) else { return };
    monitor.connect_changed(glib::clone!(#[weak] app, move |_, _, _, _| if app.windows().is_empty() { app.quit() }));
    // It watches for as long as the app runs.
    std::mem::forget(monitor);
}

/// The window used last, or a new, still empty one.
pub fn front_window(app: &adw::Application) -> window::Window {
    window::all(app).into_iter().next().unwrap_or_else(|| window::Window::new(app))
}

/// The same, but one that shows `folder` when there was none: for work that outlived the window it began in.
pub fn working_window(app: &adw::Application, folder: &std::path::Path) -> window::Window {
    let window = front_window(app);
    if window.try_tab().is_none() {
        window.open_tab(&Location::Path(folder.into()));
        window.present();
    }
    window
}

/// Started without a place: bring back the last session, or the window that is already there.
fn start(app: &adw::Application, fresh: bool) {
    let running = window::all(app).into_iter().next();
    if let Some(window) = running.filter(|_| !fresh) {
        return window.present();
    }
    let saved = if window::all(app).is_empty() && !fresh && (settings::get().restore_session || lang::is_back()) { session::windows() } else { vec![] };
    for tabs in &saved {
        let window = window::Window::new(app);
        window.restore(tabs);
        window.present();
        scripted(&window);
    }
    if saved.is_empty() {
        let window = window::Window::new(app);
        window.open_tab(&Location::Home);
        window.present();
        scripted(&window);
    }
}

/// Opens a tab for each path; a file opens its folder with the file selected.
pub fn show(app: &adw::Application, paths: Vec<PathBuf>, fresh: bool) {
    show_places(app, paths.into_iter().map(Place::File).collect(), fresh);
}

fn show_places(app: &adw::Application, places: Vec<Place>, fresh: bool) {
    let window = if fresh { window::Window::new(app) } else { front_window(app) };
    let app = app.clone();
    glib::spawn_future_local(async move {
        // Held until the window is up: without one the app would end here.
        let _hold = app.hold();
        for place in places {
            let path = match place {
                Place::File(path) => path,
                Place::Known(at) => {
                    window.open_tab(&at);
                    continue;
                }
                Place::Server(uri) => {
                    // The password question and the reason for a failure need a window with something in it.
                    window.open_tab(&Location::Home);
                    window.present();
                    sidebar::connect(&window, uri, false);
                    continue;
                }
            };
            let looked = path.clone();
            match gio::spawn_blocking(move || window::place_of(&looked)).await {
                Ok(Some((folder, None))) => window.open_tab(&Location::Path(folder)),
                Ok(Some((_, Some(_)))) => dbus::reveal(&window, vec![path]),
                // The pane says why it can't be shown.
                _ => window.open_tab(&Location::Path(path)),
            }
        }
        window.present();
        scripted(&window);
    });
}

fn scripted(_window: &window::Window) {
    #[cfg(debug_assertions)]
    script::run(_window);
}

/// Accent swatches: background, then the readable text shade on dark and on light.
pub const ACCENTS: [(&str, [&str; 3]); 7] = [
    (mark!("Sea glass"), ["#2f9c86", "#74d3bf", "#1c7564"]),
    (mark!("Moss"), ["#6d8f35", "#b4d175", "#4f6b20"]),
    (mark!("Plum"), ["#8b5fae", "#c8a4e4", "#74479a"]),
    (mark!("Ember"), ["#c8573a", "#f0937a", "#a63f24"]),
    (mark!("Amber"), ["#b07a1c", "#e8bd6a", "#855a0c"]),
    (mark!("Glacier"), ["#3d7fc0", "#8dc0f0", "#285f97"]),
    (mark!("Slate"), ["#66727c", "#b3bfc8", "#4c5760"]),
];

/// The accent as CSS: the colour, the text on it, and the shade used for marks and focus.
/// A colour of one's own gets its shades worked out; a broken one falls back to the desktop's.
fn accent_css(dark: bool, accent: Option<&settings::Accent>) -> String {
    use obsidra_core::colour::{self, Form};
    let found = match accent {
        Some(settings::Accent::Swatch(i)) => ACCENTS.get(*i).map(|(_, c)| (c[0].to_string(), "#ffffff".to_string(), c[if dark { 1 } else { 2 }].to_string())),
        Some(settings::Accent::Own(hex)) => colour::hex(hex).map(|c| {
            let ink = colour::towards(c, if dark { [255, 255, 255] } else { [0, 0, 0] }, if dark { 0.4 } else { 0.3 });
            let text = if colour::is_bright(c) { "#1b2022" } else { "#ffffff" };
            (Form::Hex.write([c[0], c[1], c[2], 255]), text.to_string(), Form::Hex.write([ink[0], ink[1], ink[2], 255]))
        }),
        None => None,
    };
    found.map_or_else(String::new, |(bg, text, ink)| {
        format!("@define-color accent_bg_color {bg}; @define-color accent_fg_color {text}; @define-color accent_color {ink};")
    })
}

fn load_resources() {
    gio::resources_register_include!("obsidra.gresource").expect("the built-in resources are valid");
}

thread_local! {
    /// What the desktop prefers, where libadwaita may not ask for itself: 1 is dark.
    static DESKTOP: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn by_theme(s: &settings::Settings) -> adw::ColorScheme {
    match s.theme {
        settings::Theme::System if DESKTOP.get() == 1 => adw::ColorScheme::ForceDark,
        settings::Theme::System => adw::ColorScheme::Default,
        settings::Theme::Light => adw::ColorScheme::ForceLight,
        settings::Theme::Dark => adw::ColorScheme::ForceDark,
    }
}

fn set_desktop_scheme(scheme: u32) {
    if DESKTOP.replace(scheme) != scheme {
        adw::StyleManager::default().set_color_scheme(by_theme(&settings::get()));
    }
}

fn load_style() {
    let display = gdk::Display::default().expect("a display");
    icons::only_ours(&display);
    ui::name_toolkit_buttons();
    let add = |css: &gtk::CssProvider| gtk::style_context_add_provider_for_display(&display, css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    let (scheme, accent) = (gtk::CssProvider::new(), gtk::CssProvider::new());
    add(&scheme);
    add(&accent);
    for sheet in ["base", "pane", "shell", "ops", "tools", "viewer"] {
        let css = gtk::CssProvider::new();
        css.load_from_resource(&format!("{RESOURCES}/{sheet}.css"));
        add(&css);
    }
    let swatches = gtk::CssProvider::new();
    swatches.load_from_string(&(prefs::swatch_css() + &folder_look::swatch_css()));
    add(&swatches);
    let style = adw::StyleManager::default();
    let shown = std::cell::Cell::new(None);
    let apply = move |style: &adw::StyleManager| {
        let (dark, accent_now) = (style.is_dark(), settings::get().accent.clone());
        // Loading a style sheet makes GTK go over every widget again.
        if shown.replace(Some((dark, accent_now.clone()))) == Some((dark, accent_now.clone())) {
            return;
        }
        scheme.load_from_resource(&format!("{RESOURCES}/{}.css", if dark { "dark" } else { "light" }));
        accent.load_from_string(&accent_css(dark, accent_now.as_ref()));
    };
    style.set_color_scheme(by_theme(&settings::get()));
    apply(&style);
    let apply = std::rc::Rc::new(apply);
    style.connect_dark_notify(glib::clone!(#[strong] apply, move |s| apply(s)));
    settings::on_change(move |s| {
        let style = adw::StyleManager::default();
        style.set_color_scheme(by_theme(s));
        apply(&style);
        true
    });
}
