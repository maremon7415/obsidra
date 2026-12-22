//! Drives the app from a script, for tests and screenshots (debug builds only).
//!
//! OBSIDRA_SCRIPT="wait 500; shot /tmp/a.png; act palette; wait 300; shot /tmp/b.png; quit"
//!
//! act NAME      activate win.NAME          go PATH        navigate the active pane
//! select N..    select rows by position
//! text WORDS    type into the focused text  size W H      resize the window
//! dark | light  force the colour scheme    shot FILE      save the window as a PNG
//! enter         press Enter in it
//! key ACCEL     do what the key does
//! click LABEL   press the button or row that shows, or is called, LABEL
//! op copy|move|trash|delete A B..           start a file operation; the last path of copy and move is the target
//! pop FILE       save the open popover, which is a surface of its own and not part of "shot"
//! demo           a transfer that takes twelve seconds and touches nothing
//! wait MS                                   quit

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::Location;
use obsidra_core::ops::{Control, Report, Request};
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
                "click" => match find_button(window.upcast_ref(), rest) {
                    Some(button) if button.is_sensitive() => _ = button.activate(),
                    _ => eprintln!("script: no button {rest}"),
                },
                "op" => {
                    let (kind, paths) = rest.split_once(' ').expect("a kind and paths");
                    let mut paths: Vec<std::path::PathBuf> = paths.split_whitespace().map(Into::into).collect();
                    crate::transfers::start(&window, match kind {
                        "copy" => { let to = paths.pop().unwrap(); Request::Copy { sources: paths, to } }
                        "move" => { let to = paths.pop().unwrap(); Request::Move { sources: paths, to } }
                        "trash" => Request::Trash(paths),
                        _ => Request::Delete(paths),
                    });
                }
                "demo" => {
                    let work = |control: &Control, _: &crate::transfers::Ask| {
                        control.add_total(1204, 4_800_000_000);
                        while control.progress().files < 1204 && control.check().is_ok() {
                            control.advance(5, 20_000_000);
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Report::default()
                    };
                    crate::transfers::run_job(&window, "Copying 1,204 items".into(), "Photos \u{2192} Backup".into(), false, work, |_, _| {});
                }
                "size" => {
                    let (w, h) = rest.split_once(' ').expect("W H");
                    window.set_default_size(w.parse().unwrap(), h.parse().unwrap());
                }
                "dark" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark),
                "light" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight),
                "shot" => shot(window.upcast_ref(), rest).await,
                "key" => match gtk::accelerator_parse(rest) {
                    // Runs what a key is bound to, as the window's shortcuts would.
                    Some(wanted) => match crate::actions::all().find(|a| a.keys_now().iter().any(|k| gtk::accelerator_parse(k) == Some(wanted))) {
                        Some(a) => _ = WidgetExt::activate_action(&window, &format!("win.{}", a.name), None),
                        None => eprintln!("script: nothing on {rest}"),
                    },
                    None => eprintln!("script: bad key {rest}"),
                },
                "pop" => match find_popover(window.upcast_ref()) {
                    Some(popover) => shot(&popover, rest).await,
                    None => eprintln!("script: no popover is open"),
                },
                "quit" => window.application().expect("has an app").quit(),
                _ => eprintln!("script: unknown step {step}"),
            }
        }
    });
}

/// The last match wins: dialogs come after the window below them.
fn find_button(w: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    fn says(w: &gtk::Widget, name: &str) -> bool {
        w.downcast_ref::<gtk::Label>().is_some_and(|l| l.label() == name) || std::iter::successors(w.first_child(), |c| c.next_sibling()).any(|c| says(&c, name))
    }
    let is_button = w.is::<gtk::Button>() || w.is::<gtk::CheckButton>() || w.is::<gtk::MenuButton>() || w.is::<gtk::ListBoxRow>();
    let below = std::iter::successors(w.last_child(), |c| c.prev_sibling()).find_map(|c| find_button(&c, name));
    below.or_else(|| (is_button && w.is_mapped() && (w.tooltip_text().as_deref() == Some(name) || says(w, name))).then(|| w.clone()))
}

fn find_popover(w: &gtk::Widget) -> Option<gtk::Widget> {
    if w.is::<gtk::Popover>() && w.is_mapped() {
        return Some(w.clone());
    }
    std::iter::successors(w.first_child(), |c| c.next_sibling()).find_map(|c| find_popover(&c))
}

async fn shot(window: &gtk::Widget, file: &str) {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let (w, h) = (window.width(), window.height());
    // While something moves there is only a picture right after a frame, and without a viewer Broadway draws one a second.
    let mut node = None;
    for _ in 0..300 {
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, w as f64, h as f64);
        node = snapshot.to_node();
        if node.is_some() {
            break;
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    let Some(node) = node else { return eprintln!("script: nothing drawn yet") };
    let renderer = gsk::CairoRenderer::new();
    renderer.realize_for_display(&gdk::Display::default().unwrap()).unwrap();
    let texture = renderer.render_texture(node, Some(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32)));
    if let Err(e) = texture.save_to_png(file) {
        eprintln!("script: {file}: {e}");
    }
    renderer.unrealize();
}
