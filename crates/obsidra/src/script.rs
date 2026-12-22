//! Drives the app from a script, for tests and screenshots (debug builds only).
//!
//! OBSIDRA_SCRIPT="wait 500; shot /tmp/a.png; act palette; wait 300; shot /tmp/b.png; quit"
//!
//! act NAME      activate win.NAME          go PATH        navigate the active pane
//! select N..    select rows by position
//! text WORDS    type into the focused text  size W H      resize the window
//! dark | light  force the colour scheme    shot FILE      save the window as a PNG
//! wait MS                                   quit
//! menu X Y      right-click there
//! names A|B     select by name              filter TEXT   narrow the listing
//! scroll N      scroll N pixels a frame, print frame times
//! git Mname|?name   mark files as git would
//! time PATH     navigate and print how long until the rows are in and drawn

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
                "size" => {
                    let (w, h) = rest.split_once(' ').expect("W H");
                    window.set_default_size(w.parse().unwrap(), h.parse().unwrap());
                }
                "menu" => {
                    let (x, y) = rest.split_once(' ').expect("X Y");
                    crate::menu::popup(&window.pane(), x.parse().unwrap(), y.parse().unwrap());
                }
                "names" => window.pane().select_names(&rest.split('|').map(Into::into).collect::<Vec<_>>()),
                // How long the interface thread works for one frame while scrolling.
                "scroll" => {
                    let step: f64 = rest.parse().expect("pixels a frame");
                    let (pane, clock) = (window.pane(), window.frame_clock().expect("shown"));
                    let started = std::rc::Rc::new(std::cell::Cell::new(None));
                    let work = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
                    let begin = clock.connect_before_paint(glib::clone!(#[strong] started, move |_| started.set(Some(std::time::Instant::now()))));
                    let end = clock.connect_after_paint(glib::clone!(#[strong] work, move |_| work.borrow_mut().extend(started.take().map(|t| t.elapsed().as_micros()))));
                    while work.borrow().len() < 40 {
                        pane.scroll_by(step);
                        glib::timeout_future(Duration::from_millis(8)).await;
                    }
                    clock.disconnect(begin);
                    clock.disconnect(end);
                    let mut all = work.take();
                    all.sort();
                    println!("40 frames: middle {} us, 95% {} us, slowest {} us", all[20], all[37], all[39]);
                }
                "git" => window.pane().set_git_status(rest.split('|').filter_map(|m| Some((m.get(1..)?.into(), m.chars().next()?))).collect()),
                "filter" => window.pane().set_filter(rest),
                "time" => {
                    let (done, loaded) = async_channel::bounded(1);
                    let start = std::time::Instant::now();
                    let pane = window.pane();
                    let id = pane.connect_local("loaded", false, move |_| {
                        let _ = done.try_send(start.elapsed());
                        None
                    });
                    pane.navigate(&Location::Path(rest.into()));
                    let rows = loaded.recv().await;
                    pane.disconnect(id);
                    glib::idle_add_local_full(glib::Priority::LOW, move || {
                        println!("{} rows: in after {rows:?}, idle after {:?}", pane.entry_count(), start.elapsed());
                        glib::ControlFlow::Break
                    });
                }
                "dark" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark),
                "light" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight),
                "shot" => {
                    // Between two frames there is nothing to copy.
                    for _ in 0..40 {
                        if shot(&window, rest) {
                            break;
                        }
                        glib::timeout_future(Duration::from_millis(25)).await;
                    }
                }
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
