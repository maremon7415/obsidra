//! Every command of the app in one table. Menus, the command palette and the
//! shortcuts window all read it, so a command added here shows up everywhere.

use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};

pub struct Action {
    /// Becomes the GAction `win.<name>`.
    pub name: &'static str,
    pub label: &'static str,
    /// Heading in the shortcuts window and the palette.
    pub group: &'static str,
    pub icon: &'static str,
    pub keys: &'static [&'static str],
    pub run: fn(&Window),
    /// None: always available.
    pub enabled: Option<fn(&Window) -> bool>,
}

pub fn all() -> impl Iterator<Item = &'static Action> {
    [crate::window::ACTIONS, crate::pane::ACTIONS, crate::transfers::ACTIONS, crate::tools::ACTIONS].into_iter().flatten()
}

impl Action {
    /// The user's keys when they changed them, the built-in ones otherwise.
    pub fn keys_now(&self) -> Vec<String> {
        crate::settings::get().keys.get(self.name).cloned().unwrap_or_else(|| self.keys.iter().map(|k| k.to_string()).collect())
    }

    /// The first key as people read it: "Ctrl+Shift+P".
    pub fn key_label(&self) -> Option<String> {
        let (key, mods) = gtk::accelerator_parse(self.keys_now().first()?)?;
        Some(gtk::accelerator_get_label(key, mods).into())
    }
}

pub fn register(app: &adw::Application) {
    for action in all() {
        let keys = action.keys_now();
        app.set_accels_for_action(&format!("win.{}", action.name), &keys.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

pub fn install(window: &Window) {
    for action in all() {
        let simple = gio::SimpleAction::new(action.name, None);
        simple.connect_activate(glib::clone!(
            #[weak]
            window,
            move |_, _| {
                if action.enabled.is_none_or(|on| on(&window)) {
                    (action.run)(&window)
                }
            }
        ));
        window.add_action(&simple);
    }
}

/// Greys out what the current selection or place can't do.
pub fn refresh(window: &Window) {
    for action in all() {
        if let (Some(on), Some(simple)) = (action.enabled, window.lookup_action(action.name).and_downcast::<gio::SimpleAction>()) {
            simple.set_enabled(on(window));
        }
    }
}
