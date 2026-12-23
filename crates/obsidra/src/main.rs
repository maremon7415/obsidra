mod actions;
mod around;
mod clipboard;
mod cloud;
mod icons;
mod menu;
mod commands;
mod compare;
mod connect;
mod console;
mod dbus;
mod folder_look;
mod home;
mod index;
mod model;
mod pages;
mod palette;
mod pane;
mod pathbar;
mod places;
mod prefs;
mod preview;
#[cfg(debug_assertions)]
mod script;
mod searches;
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
    gio::resources_register_include!("obsidra.gresource").expect("the built-in resources are valid");
    let _ = obsidra_core::words::PDF.set(pages::words_of);
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::HANDLES_COMMAND_LINE;
    let alone = std::env::var_os("OBSIDRA_NEW_INSTANCE").is_some();
    if alone {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = adw::Application::builder().application_id(APP_ID).resource_base_path(RESOURCES).flags(flags).build();
    let flag = |name: &str, kind, help: &str, value| app.add_main_option(name, glib::Char::from(0), glib::OptionFlags::NONE, kind, help, value);
    flag("version", glib::OptionArg::None, "Print the version", None);
    flag("new-window", glib::OptionArg::None, "Open in a new window", None);
    flag("select", glib::OptionArg::Filename, "Open the folder of FILE with it selected", Some("FILE"));
    flag("view", glib::OptionArg::None, "Show files in a window of their own", None);
    flag("trash", glib::OptionArg::None, "Open the trash", None);
    flag("home", glib::OptionArg::None, "Open the home folder", None);
    flag(glib::OPTION_REMAINING, glib::OptionArg::FilenameArray, "Folders to open", Some("[FOLDER…]"));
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
            stay_ready(app);
        }
        tools::begin_receiving(app);
    });
    app.connect_window_added(|_, window| {
        static ONCE: std::sync::Once = std::sync::Once::new();
        if let Some(window) = window.downcast_ref::<window::Window>() {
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
    app.connect_open(|app, files, _| show(app, files.iter().filter_map(|f| f.path()).collect(), false));
    app.connect_command_line(|app, line| {
        let options = line.options_dict();
        let fresh = options.contains("new-window");
        // Relative names belong to the shell that asked, not to the instance already running.
        let full = |p: &std::path::Path| line.create_file_for_arg(p).path();
        let mut places: Vec<PathBuf> = options.lookup::<Vec<PathBuf>>(glib::OPTION_REMAINING).ok().flatten().unwrap_or_default().iter().filter_map(|p| full(p)).collect();
        if options.contains("home") {
            places.push(glib::home_dir());
        }
        if let Ok(Some(file)) = options.lookup::<PathBuf>("select") && let Some(file) = full(&file) {
            let window = if fresh { window::Window::new(app) } else { front_window(app) };
            dbus::reveal(&window, vec![file]);
            window.present();
        } else if options.contains("view") && !places.is_empty() {
            viewer::open_paths(app, places);
        } else if options.contains("trash") {
            let window = if fresh { window::Window::new(app) } else { front_window(app) };
            window.open_tab(&Location::Trash);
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
    let Some(monitor) = std::env::current_exe().ok().and_then(|exe| gio::File::for_path(exe).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE).ok()) else { return };
    monitor.connect_changed(glib::clone!(#[weak] app, move |_, _, _, _| if app.windows().is_empty() { app.quit() }));
    // It watches for as long as the app runs.
    std::mem::forget(monitor);
}

/// The window used last, or a new, still empty one.
pub fn front_window(app: &adw::Application) -> window::Window {
    app.windows().into_iter().find_map(|w| w.downcast().ok()).unwrap_or_else(|| window::Window::new(app))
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
    let running = app.windows().into_iter().find_map(|w| w.downcast::<window::Window>().ok());
    if let Some(window) = running.filter(|_| !fresh) {
        return window.present();
    }
    let saved = if app.windows().is_empty() && !fresh && settings::get().restore_session { session::windows() } else { vec![] };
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
    let window = if fresh { window::Window::new(app) } else { front_window(app) };
    let app = app.clone();
    glib::spawn_future_local(async move {
        // Held until the window is up: without one the app would end here.
        let _hold = app.hold();
        for path in paths {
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
    let by_theme = |s: &settings::Settings| match s.theme {
        settings::Theme::System => adw::ColorScheme::Default,
        settings::Theme::Light => adw::ColorScheme::ForceLight,
        settings::Theme::Dark => adw::ColorScheme::ForceDark,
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
