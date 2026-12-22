//! Drives the app from a script, for tests and screenshots (debug builds only).
//!
//! OBSIDRA_SCRIPT="wait 500; shot /tmp/a.png; act palette; wait 300; shot /tmp/b.png; quit"
//!
//! act NAME      activate win.NAME          go PATH        navigate the active pane
//! select N..    select rows by position
//! text WORDS    type into the focused text  size W H      resize the window
//! dark | light  force the colour scheme    shot FILE      save the window as a PNG
//! enter         press Enter in it
//! wait MS       key ACCEL (what it runs)    quit

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::Location;
use std::time::Duration;

pub fn run(window: &Window) {
    let Ok(script) = std::env::var("OBSIDRA_SCRIPT") else { return };
    let window = window.clone();
    glib::spawn_future_local(async move {
        // Steps are timed from the first frame, however busy the machine is.
        while window.width() == 0 {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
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
                "enter" => _ = gtk::prelude::GtkWindowExt::focus(&window).inspect(|w| if let Some(t) = w.downcast_ref::<gtk::Text>() { t.emit_activate() } else { _ = w.activate() }),
                "size" => {
                    let (w, h) = rest.split_once(' ').expect("W H");
                    window.set_default_size(w.parse().unwrap(), h.parse().unwrap());
                }
                "dark" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark),
                "light" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight),
                "shot" => {
                    for _ in 0..50 {
                        if shot(&window, rest) {
                            break;
                        }
                        glib::timeout_future(Duration::from_millis(40)).await;
                    }
                }
                "key" => match gtk::accelerator_parse(rest) {
                    // Runs what a key is bound to, as the window's shortcuts would.
                    Some(wanted) => match crate::actions::all().find(|a| a.keys_now().iter().any(|k| gtk::accelerator_parse(k) == Some(wanted))) {
                        Some(a) => _ = WidgetExt::activate_action(&window, &format!("win.{}", a.name), None),
                        None => eprintln!("script: nothing on {rest}"),
                    },
                    None => eprintln!("script: bad key {rest}"),
                },
                "quit" => window.application().expect("has an app").quit(),
                _ => eprintln!("script: unknown step {step}"),
            }
        }
    });
}

fn shot(window: &Window, file: &str) -> bool {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let (w, h) = (window.width(), window.height());
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, w as f64, h as f64);
    let Some(node) = snapshot.to_node() else { return false };
    let renderer = gsk::CairoRenderer::new();
    renderer.realize_for_display(&gdk::Display::default().unwrap()).unwrap();
    let texture = renderer.render_texture(node, Some(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32)));
    if let Err(e) = texture.save_to_png(file) {
        eprintln!("script: {file}: {e}");
    }
    renderer.unrealize();
    true
}
