mod actions;
mod clipboard;
mod icons;
mod menu;
mod model;
mod pane;
#[cfg(debug_assertions)]
mod script;
mod settings;
mod thumbs;
mod tools;
mod transfers;
mod window;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::Location;

pub const APP_ID: &str = "io.github.maremon7415.Obsidra";
const RESOURCES: &str = "/io/github/maremon7415/Obsidra";

fn main() -> glib::ExitCode {
    gio::resources_register_include!("obsidra.gresource").expect("the built-in resources are valid");
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN;
    if std::env::var_os("OBSIDRA_NEW_INSTANCE").is_some() {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = adw::Application::builder().application_id(APP_ID).flags(flags).build();
    app.connect_startup(|app| {
        load_style();
        actions::register(app);
    });
    app.connect_activate(|app| open(app, vec![Location::Home]));
    app.connect_open(|app, files, _| {
        open(app, files.iter().filter_map(|f| f.path()).map(Location::Path).collect());
    });
    app.run()
}

fn open(app: &adw::Application, places: Vec<Location>) {
    let window = window::Window::new(app);
    for place in &places {
        window.open_tab(place);
    }
    window.present();
    #[cfg(debug_assertions)]
    script::run(&window);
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
    // One icon set everywhere: the desktop's own theme may lack half of the symbolic icons.
    gtk::Settings::for_display(&display).set_gtk_icon_theme_name(Some("Adwaita"));
    let add = |css: &gtk::CssProvider| gtk::style_context_add_provider_for_display(&display, css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    let (scheme, accent) = (gtk::CssProvider::new(), gtk::CssProvider::new());
    add(&scheme);
    add(&accent);
    for sheet in ["base", "pane", "shell", "ops", "tools"] {
        let css = gtk::CssProvider::new();
        css.load_from_resource(&format!("{RESOURCES}/{sheet}.css"));
        add(&css);
    }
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
