mod actions;
mod chooser;
mod clipboard;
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
mod session;
mod settings;
mod shelf;
mod thumbs;
mod sidebar;
mod tools;
mod transfers;
mod tree;
mod ui;
mod viewer;
mod wallpaper;
mod window;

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
    if std::env::args_os().nth(1).is_some_and(|a| a == "--portal") {
        return portal::run();
    }
    if std::env::args_os().nth(1).is_some_and(|a| a == "--search-service") {
        return finder::run();
    }
    load_resources();
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::HANDLES_COMMAND_LINE;
    let alone = std::env::var_os("OBSIDRA_NEW_INSTANCE").is_some();
    if alone {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = adw::Application::builder().application_id(APP_ID).resource_base_path(RESOURCES).flags(flags).build();
    let flag = |name: &str, kind, help: &str, value| app.add_main_option(name, glib::Char::from(0), glib::OptionFlags::NONE, kind, help, value);
    flag("version", glib::OptionArg::None, "Print the version", None);
    flag("new-window", glib::OptionArg::None, "Open in a new window", None);
    flag("new-tab", glib::OptionArg::None, "Open a new tab", None);
    flag("select", glib::OptionArg::Filename, "Open the folder of FILE with it selected", Some("FILE"));
    flag("trash", glib::OptionArg::None, "Open the trash", None);
    flag("home", glib::OptionArg::None, "Open the home folder", None);
    flag(glib::OPTION_REMAINING, glib::OptionArg::FilenameArray, "Folders or addresses to open", Some("[FOLDER…]"));
    app.connect_handle_local_options(|_, options| {
        if options.contains("version") {
            println!("obsidra {}", env!("CARGO_PKG_VERSION"));
            return std::ops::ControlFlow::Break(glib::ExitCode::SUCCESS);
        }
        std::ops::ControlFlow::Continue(())
    });
    app.connect_startup(move |app| {
        load_style();
        actions::register(app);
        commands::register(app);
        launcher_actions(app);
        let keys = std::cell::RefCell::new(settings::get().keys);
        let own = std::cell::RefCell::new(settings::get().commands);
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
        }
        tools::begin_receiving(app);
    });
    app.connect_window_added(|_, window| {
        static ONCE: std::sync::Once = std::sync::Once::new();
        if let Some(window) = window.downcast_ref::<window::Window>().filter(|w| w.chooser().is_none()) {
            ONCE.call_once(|| {
                // After the first folder is on the screen.
                glib::timeout_add_seconds_local_once(1, glib::clone!(#[weak] window, move || transfers::offer_unfinished(&window)));
            });
        }
    });
    app.connect_activate(|app| start(app, false));
    app.connect_open(|app, files, _| show(app, files.iter().filter_map(place).collect(), false));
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
        } else if places.is_empty() {
            start(app, fresh);
        } else {
            show(app, places, fresh);
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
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
    add("new-tab", |app| show(app, vec![Place::Known(Location::Home)], false));
    add("home", |app| show(app, vec![Place::File(glib::home_dir())], false));
    add("trash", |app| show(app, vec![Place::Known(Location::Trash)], false));
    let search = gio::SimpleAction::new("search", Some(glib::VariantTy::STRING));
    search.connect_activate(glib::clone!(#[weak] app, move |_, words| {
        let query = words.and_then(|w| w.get::<String>()).unwrap_or_default();
        show(&app, vec![Place::Known(Location::Search { root: glib::home_dir(), query, contents: false })], false);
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

/// The window used last, or a new, still empty one.
pub fn front_window(app: &adw::Application) -> window::Window {
    window::all(app).into_iter().next().unwrap_or_else(|| window::Window::new(app))
}

/// Started without a place: bring back the last session, or the window that is already there.
fn start(app: &adw::Application, fresh: bool) {
    let running = window::all(app).into_iter().next();
    if let Some(window) = running.filter(|_| !fresh) {
        return window.present();
    }
    let saved = if window::all(app).is_empty() && !fresh && settings::get().restore_session { session::windows() } else { vec![] };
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

/// Opens a tab for each place; a file opens its folder with the file selected.
fn show(app: &adw::Application, places: Vec<Place>, fresh: bool) {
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
    ("Sea glass", ["#2f9c86", "#74d3bf", "#1c7564"]),
    ("Moss", ["#6d8f35", "#b4d175", "#4f6b20"]),
    ("Plum", ["#8b5fae", "#c8a4e4", "#74479a"]),
    ("Ember", ["#c8573a", "#f0937a", "#a63f24"]),
    ("Amber", ["#b07a1c", "#e8bd6a", "#855a0c"]),
    ("Glacier", ["#3d7fc0", "#8dc0f0", "#285f97"]),
    ("Slate", ["#66727c", "#b3bfc8", "#4c5760"]),
];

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
    let apply = move |style: &adw::StyleManager| {
        let dark = style.is_dark();
        scheme.load_from_resource(&format!("{RESOURCES}/{}.css", if dark { "dark" } else { "light" }));
        accent.load_from_string(&settings::get().accent.and_then(|i| ACCENTS.get(i)).map_or_else(String::new, |(_, c)| {
            format!("@define-color accent_bg_color {}; @define-color accent_fg_color #ffffff; @define-color accent_color {};", c[0], c[if dark { 1 } else { 2 }])
        }));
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
