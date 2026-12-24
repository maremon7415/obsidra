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
    [crate::window::ACTIONS, crate::pane::ACTIONS, crate::searches::ACTIONS, crate::transfers::ACTIONS, crate::tools::ACTIONS, crate::tools::repo::ACTIONS, crate::tools::handy::ACTIONS, crate::workspaces::ACTIONS].into_iter().flatten()
}

impl Action {
    /// The user's keys when they changed them, the built-in ones otherwise.
    /// The name in the language in use.
    pub fn title(&self) -> &'static str {
        obsidra_core::lang::tr(self.label)
    }

    pub fn keys_now(&self) -> Vec<String> {
        let ours = |k: &&str| match *k {
            // Back is where one came from.
            "<Alt>Left" if gtk::Widget::default_direction() == gtk::TextDirection::Rtl => "<Alt>Right".into(),
            "<Alt>Right" if gtk::Widget::default_direction() == gtk::TextDirection::Rtl => "<Alt>Left".into(),
            key => key.into(),
        };
        crate::settings::get().keys.get(self.name).cloned().unwrap_or_else(|| self.keys.iter().map(ours).collect())
    }

    /// The first key as people read it: "Ctrl+Shift+P".
    pub fn key_label(&self) -> Option<String> {
        let (key, mods) = gtk::accelerator_parse(self.keys_now().first()?)?;
        Some(key_label(key, mods))
    }
}

/// GTK writes "Shift+Ctrl+T"; everyone else, and every keyboard, says "Ctrl+Shift+T".
pub fn key_label(key: gtk::gdk::Key, mods: gtk::gdk::ModifierType) -> String {
    use gtk::gdk::ModifierType as M;
    let held = [(M::SUPER_MASK, "Super+"), (M::CONTROL_MASK, "Ctrl+"), (M::ALT_MASK, "Alt+"), (M::SHIFT_MASK, "Shift+")];
    let mut label: String = held.into_iter().filter(|(m, _)| mods.contains(*m)).map(|(_, name)| name).collect();
    label.push_str(&gtk::accelerator_get_label(key, M::empty()));
    label
}

pub fn register(app: &adw::Application) {
    for action in all() {
        let keys = action.keys_now();
        app.set_accels_for_action(&format!("win.{}", action.name), &keys.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

pub fn install(window: &Window) {
    for action in all().filter(|a| window.chooser().is_none() || crate::chooser::ACTIONS.contains(&a.name)) {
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
