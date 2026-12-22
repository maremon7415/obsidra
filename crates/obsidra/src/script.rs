//! Drives the app from a script, for tests and screenshots (debug builds only).
//!
//! OBSIDRA_SCRIPT="wait 500; shot /tmp/a.png; act palette; wait 300; shot /tmp/b.png; quit"
//!
//! act NAME      activate win.NAME          go PATH        navigate the active pane
//! select N..    select rows by position
//! text WORDS    type into the focused text  size W H      resize the window
//! dark | light  force the colour scheme    shot FILE      save the window as a PNG
//! click TEXT    press the button or row that says TEXT (label or tooltip)
//! still         turn animations off (with no viewer connected, broadway draws too few frames for them)
//! wait MS                                   quit

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::Location;
use std::time::Duration;

pub fn run(window: &Window) {
    let Ok(script) = std::env::var("OBSIDRA_SCRIPT") else { return };
    let window = window.clone();
    glib::spawn_future_local(async move {
        for step in script.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
            match verb {
                "wait" => glib::timeout_future(Duration::from_millis(rest.parse().expect("milliseconds"))).await,
                "act" => WidgetExt::activate_action(&window, &format!("win.{rest}"), None).unwrap_or_else(|e| eprintln!("script: {rest}: {e}")),
                "go" => window.pane().navigate(&Location::Path(rest.into())),
                "select" => {
                    let rows: Vec<u32> = rest.split_whitespace().map(|n| n.parse().expect("row")).collect();
                    window.pane().select_rows(&rows);
                }
                "text" => match gtk::prelude::GtkWindowExt::focus(&window).and_then(|w| w.dynamic_cast::<gtk::Editable>().ok()) {
                    Some(field) => field.set_text(rest),
                    None => eprintln!("script: no text field has the focus"),
                },
                "click" => {
                    if !click(window.upcast_ref(), rest) {
                        eprintln!("script: nothing says {rest}");
                    }
                }
                "size" => {
                    let (w, h) = rest.split_once(' ').expect("W H");
                    window.set_default_size(w.parse().unwrap(), h.parse().unwrap());
                }
                "dark" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark),
                "light" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight),
                "still" => gtk::Settings::default().expect("a display").set_gtk_enable_animations(false),
                "shot" => shot(&window, rest),
                "quit" => window.application().expect("has an app").quit(),
                _ => eprintln!("script: unknown step {step}"),
            }
        }
    });
}

/// Presses the innermost button, tick box or row that shows `text`.
fn click(at: &gtk::Widget, text: &str) -> bool {
    let mut child = at.last_child();
    while let Some(c) = child {
        if c.is_mapped() && click(&c, text) {
            return true;
        }
        child = c.prev_sibling();
    }
    let says = at.downcast_ref::<gtk::Label>().is_some_and(|l| l.label() == text) || at.tooltip_text().is_some_and(|t| t == text);
    let mut target = says.then(|| at.clone());
    while let Some(t) = target {
        if t.is::<gtk::Button>() || t.is::<gtk::CheckButton>() || t.is::<gtk::ListBoxRow>() {
            return t.activate();
        }
        target = t.parent();
    }
    false
}

fn shot(window: &Window, file: &str) {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let (w, h) = (window.width(), window.height());
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, w as f64, h as f64);
    let Some(node) = snapshot.to_node() else { return eprintln!("script: nothing drawn yet") };
    let renderer = gsk::CairoRenderer::new();
    renderer.realize_for_display(&gdk::Display::default().unwrap()).unwrap();
    let texture = renderer.render_texture(node, Some(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32)));
    if let Err(e) = texture.save_to_png(file) {
        eprintln!("script: {file}: {e}");
    }
    renderer.unrealize();
}
