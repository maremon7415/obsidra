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

pub fn register(app: &adw::Application) {
    for action in all() {
        app.set_accels_for_action(&format!("win.{}", action.name), action.keys);
    }
}

pub fn install(window: &Window) {
    // Backspace, Delete, Ctrl+A and Ctrl+V belong to a text field while someone types in it.
    let typing = gtk::EventControllerKey::new();
    typing.set_propagation_phase(gtk::PropagationPhase::Capture);
    typing.connect_key_pressed(glib::clone!(
        #[weak]
        window,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |keys, _, _, _| match gtk::prelude::GtkWindowExt::focus(&window) {
            Some(field) if field.is::<gtk::Text>() || field.is::<gtk::TextView>() => keys.forward(&field).into(),
            _ => glib::Propagation::Proceed,
        }
    ));
    window.add_controller(typing);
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
