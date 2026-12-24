//! Drives the app from a script, for tests and screenshots (debug builds only).
//!
//! OBSIDRA_SCRIPT="wait 500; shot /tmp/a.png; act palette; wait 300; shot /tmp/b.png; quit"
//!
//! act GROUP.NAME [VALUE]   any action from the focus, with a value as text, like "act read.speed 2.0"
//! act NAME      activate win.NAME          go PLACE      navigate the active pane: a path, home, trash, zip FILE, find WORDS, everywhere WORDS
//! select N..    select rows by position
//! text WORDS    type into the focused text  size W H      resize the window
//! dark | light  force the colour scheme    shot FILE      save the window as a PNG
//! rtl | ltr     lay everything out from the right, as for Arabic, or from the left
//! enter         press Enter in it
//! key ACCEL     do what the key does
//! click LABEL   press the button or row that shows, or is called, LABEL
//! op copy|move|trash|delete|rename|mkdir A B..  start a file operation; the last path of copy and move is the target
//! pop FILE       save the open popover, which is a surface of its own and not part of "shot"
//! demo           a transfer that takes twelve seconds and touches nothing
//! wait MS                                   quit
//! menu X Y      right-click there
//! press KEY     press KEY in the listing, like <Shift>Down   tap X Y [KEYS]   click there in the listing
//! band X Y X Y  draw a rubber band            band end       let it go
//! run NAME [V]  run listing.NAME with a value, like "run group Date"
//! names A|B     select by name              filter TEXT   narrow the listing
//! scroll N      scroll N pixels a frame, print frame times
//! down N         scroll the open dialog N pixels
//! say            print the place and the selection  sh COMMAND  run a command
//! term WORDS     type them and Enter into the terminal      typed WORDS   the same without Enter, as from the keyboard
//! termsay        print where the terminal is and what runs   insert A B    drop these files on the terminal
//! view PATH      open a file in Obsidra itself, whatever the settings say
//! on the file window, press KEY goes to the key handlers from the focus outwards, and typed WORDS into its text
//! viewtime PATH  the same, and print how long until the window and then the file are drawn
//! cursor L C [L C]  put the cursor there in the text, or select          clip   print the clipboard
//! list FILE      save the list of all files here and below; its ending says in which form
//! film MS        watch the film that plays for so long: pictures drawn, work for each of them, processor time, the decoder
//! over PART      put the pointer over the line of that film, 0 to 1
//! pull PART      pull the line there;   give FILE   as if it were dropped on the film;   player   print where it is
//! stall          print the longest time since the last "stall" that nothing on the interface thread could run
//! memory         print how much memory the app holds
//! on view        act, shot, click, text, enter, pop, down now mean the file window opened last;   on main   back again
//! pages WHAT     in the reader opened last: ready (waits for sharp pages), say, print FILE, extract NUMBERS FILE, or one of its actions
//! audit          print every control and mark of all open windows that shows only an icon and does not say what it is,
//!                and every icon that is not from our set
//! words          print every text and tooltip of all open windows, "cut" before those with too little room: shows what lacks a translation
//! icons FILE     draw the sheet of all icons
//! time PLACE    navigate as "go" does and print how long until the rows are in and drawn

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use obsidra_core::Location;
use obsidra_core::ops::{Control, Report, Request};
use std::time::Duration;

pub fn run(window: &Window) {
    let Ok(script) = std::env::var("OBSIDRA_SCRIPT") else { return };
    // "@FILE" is read anew for every window: a service opens many.
    let script = script.strip_prefix('@').map(|f| std::fs::read_to_string(f).unwrap_or_default()).unwrap_or(script);
    let window = window.clone();
    glib::spawn_future_local(async move {
        // Steps are timed from the first frame, however busy the machine is.
        while window.width() == 0 {
            glib::timeout_future(Duration::from_millis(20)).await;
        }
        let mut here: gtk::Window = window.clone().upcast();
        for step in script.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
            match verb {
                "wait" => glib::timeout_future(Duration::from_millis(rest.parse().expect("milliseconds"))).await,
                "act" if rest.contains('.') => {
                    let (name, value) = rest.split_once(' ').map_or((rest, None), |(n, v)| (n, glib::Variant::parse(None, v).ok()));
                    let from = gtk::prelude::GtkWindowExt::focus(&here).unwrap_or(here.clone().upcast());
                    from.activate_action(name, value.as_ref()).unwrap_or_else(|e| eprintln!("script: {rest}: {e}"));
                }
                "act" => WidgetExt::activate_action(&here, &format!("{}.{rest}", if here == window { "win" } else { "view" }), None).unwrap_or_else(|e| eprintln!("script: {rest}: {e}")),
                "go" => window.pane().navigate(&place(rest)),
                "select" => {
                    let rows: Vec<u32> = rest.split_whitespace().map(|n| n.parse().expect("row")).collect();
                    window.pane().select_rows(&rows);
                }
                "text" => match gtk::prelude::GtkWindowExt::focus(&here).and_then(|w| w.dynamic_cast::<gtk::Editable>().ok()) {
                    Some(field) => field.set_text(rest),
                    None => eprintln!("script: no text field has the focus"),
                },
                "enter" => _ = gtk::prelude::GtkWindowExt::focus(&here).inspect(|w| if let Some(t) = w.downcast_ref::<gtk::Text>() { t.emit_activate() } else { _ = w.activate() }),
                "click" => match find_button(here.upcast_ref(), rest) {
                    Some(button) if button.is_sensitive() => {
                        // A desktop without a mouse takes a popover that wants to be closed by a click away at once.
                        button.downcast_ref::<gtk::MenuButton>().and_then(|b| b.popover()).inspect(|p| p.set_autohide(false));
                        _ = button.activate();
                    }
                    _ => eprintln!("script: no button {rest}"),
                },
                // Opens the menu of a row or button as the Menu key does.
                "context" => match find_button(here.upcast_ref(), rest) {
                    Some(on) => for keys in on.observe_controllers().iter::<glib::Object>().flatten().filter_map(|c| c.downcast::<gtk::ShortcutController>().ok()) {
                        for shortcut in keys.iter::<glib::Object>().flatten().filter_map(|s| s.downcast::<gtk::Shortcut>().ok()) {
                            if shortcut.trigger().is_some_and(|t| t.to_str().contains("Menu")) {
                                _ = shortcut.action().map(|a| a.activate(gtk::ShortcutActionFlags::empty(), &on, None));
                            }
                        }
                    },
                    None => eprintln!("script: nothing called {rest}"),
                },
                "op" => {
                    let (kind, paths) = rest.split_once(' ').expect("a kind and paths");
                    let mut paths: Vec<std::path::PathBuf> = paths.split_whitespace().map(Into::into).collect();
                    crate::transfers::start(&window, match kind {
                        "copy" => { let to = paths.pop().unwrap(); Request::Copy { sources: paths, to } }
                        "move" => { let to = paths.pop().unwrap(); Request::Move { sources: paths, to } }
                        "trash" => Request::Trash(paths),
                        "rename" => { let to = paths.pop().unwrap(); Request::Rename(vec![(paths.pop().unwrap(), to)]) }
                        "mkdir" => Request::NewFolder(paths.pop().unwrap()),
                        _ => Request::Delete(paths),
                    });
                }
                "term" | "typed" | "insert" | "termsay" if here == window => match window.tab().console() {
                    Some(console) => console.act(verb, rest),
                    None => eprintln!("script: no terminal"),
                },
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
                "rtl" => gtk::Widget::set_default_direction(gtk::TextDirection::Rtl),
                "ltr" => gtk::Widget::set_default_direction(gtk::TextDirection::Ltr),
                "size" => {
                    let (w, h) = rest.split_once(' ').expect("W H");
                    here.set_default_size(w.parse().unwrap(), h.parse().unwrap());
                }
                "menu" => {
                    let (x, y) = rest.split_once(' ').expect("X Y");
                    crate::menu::popup(&window.pane(), x.parse().unwrap(), y.parse().unwrap());
                }
                "press" if here != window => {
                    let Some((key, mods)) = gtk::accelerator_parse(rest) else { continue };
                    let chain = std::iter::successors(gtk::prelude::GtkWindowExt::focus(&here), |w| w.parent());
                    let handlers = chain.flat_map(|w| w.observe_controllers().iter::<glib::Object>().flatten().filter_map(|c| c.downcast::<gtk::EventControllerKey>().ok()).collect::<Vec<_>>());
                    let taken = handlers.filter(|c| c.propagation_phase() != gtk::PropagationPhase::None).any(|c| c.emit_by_name::<bool>("key-pressed", &[&gtk::glib::translate::IntoGlib::into_glib(key), &0u32, &mods]));
                    let bound = || std::iter::successors(gtk::prelude::GtkWindowExt::focus(&here), |w| w.parent()).any(|w| {
                        let all = w.observe_controllers().iter::<glib::Object>().flatten().filter_map(|c| c.downcast::<gtk::ShortcutController>().ok()).collect::<Vec<_>>();
                        let run = all.iter().flat_map(|c| c.iter::<glib::Object>().flatten()).filter_map(|s| s.downcast::<gtk::Shortcut>().ok()).find(|s| s.trigger().is_some_and(|t| hits(&t, key, mods)));
                        run.and_then(|s| s.action()).is_some_and(|a| a.activate(gtk::ShortcutActionFlags::empty(), &w, None))
                    });
                    if !taken && !bound() {
                        let own = match rest { "<Control>z" => "text.undo", "<Control><Shift>z" => "text.redo", "<Control>c" => "clipboard.copy", "<Control>v" => "clipboard.paste", "<Control>a" => "selection.select-all", _ => "" };
                        if gtk::prelude::GtkWindowExt::focus(&here).is_none_or(|w| w.activate_action(own, None).is_err()) {
                            eprintln!("script: nobody took {rest}");
                        }
                    }
                }
                "typed" if here != window => match gtk::prelude::GtkWindowExt::focus(&here).and_downcast::<gtk::TextView>() {
                    Some(text) => _ = text.buffer().insert_interactive_at_cursor(rest, text.is_editable()),
                    None => eprintln!("script: no text has the focus"),
                },
                "cursor" => if let Some(text) = gtk::prelude::GtkWindowExt::focus(&here).and_downcast::<gtk::TextView>() {
                    let at: Vec<i32> = rest.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                    let place = |i: usize| text.buffer().iter_at_line_offset(at[i], at[i + 1]).expect("a place in the text");
                    let from = place(0);
                    text.buffer().select_range(&from, &if at.len() > 3 { place(2) } else { from });
                },
                "clip" => println!("clipboard: {:?}", here.clipboard().read_text_future().await),
                "press" => match gtk::accelerator_parse(rest) {
                    Some((key, mods)) => _ = window.pane().board().key(key, mods),
                    None => eprintln!("script: bad key {rest}"),
                },
                "tap" => {
                    let at: Vec<&str> = rest.split_whitespace().collect();
                    let mods = at.get(2).map_or(gdk::ModifierType::empty(), |m| gtk::accelerator_parse(format!("{m}a")).expect("modifiers").1);
                    let board = window.pane().board().clone();
                    board.press(1, at[0].parse().unwrap(), at[1].parse().unwrap(), mods, false);
                    board.release();
                }
                "band" => {
                    let at: Vec<f64> = rest.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                    match at[..] {
                        [x, y, to_x, to_y] => {
                            window.pane().board().band_begin(x, y, false);
                            window.pane().board().band_move(to_x, to_y);
                        }
                        _ => window.pane().board().band_end(),
                    }
                }
                "run" => {
                    let (name, value) = rest.split_once(' ').map_or((rest, None), |(n, v)| (n, Some(v.to_variant())));
                    let pane = window.pane();
                    pane.refresh_choices();
                    WidgetExt::activate_action(&pane, &format!("listing.{name}"), value.as_ref()).unwrap_or_else(|e| eprintln!("script: {rest}: {e}"));
                }
                "names" => window.pane().select_names(&rest.split('|').map(Into::into).collect::<Vec<_>>()),
                // How long the interface thread works for one frame while scrolling.
                "scroll" => {
                    let step: f64 = rest.parse().expect("pixels a frame");
                    let (pane, clock) = (window.pane(), here.frame_clock().expect("shown"));
                    // In a window of its own, what is scrolled there.
                    let other = if here.is::<crate::window::Window>() { None } else { find_scroll(here.upcast_ref()) };
                    let wheel = if other.is_none() { find_wheel(here.upcast_ref()) } else { None };
                    let started = std::rc::Rc::new(std::cell::Cell::new(None));
                    let work = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
                    let begin = clock.connect_before_paint(glib::clone!(#[strong] started, move |_| started.set(Some(std::time::Instant::now()))));
                    let end = clock.connect_after_paint(glib::clone!(#[strong] work, move |_| work.borrow_mut().extend(started.take().map(|t| t.elapsed().as_micros()))));
                    for frame in 0..20 {
                        let t = std::time::Instant::now();
                        match (&other, &wheel) {
                            (Some(all), _) => all.vadjustment().set_value(all.vadjustment().value() + step),
                            // A page that scrolls by itself: so many steps of the wheel.
                            (_, Some(wheel)) => _ = wheel.emit_by_name::<bool>("scroll", &[&0.0, &(step / 60.0)]),
                            _ => pane.scroll_by(step),
                        }
                        let bound = t.elapsed().as_micros();
                        while work.borrow().len() <= frame {
                            glib::timeout_future(Duration::from_millis(4)).await;
                        }
                        work.borrow_mut()[frame] += bound;
                        work.borrow_mut().truncate(frame + 1);
                    }
                    clock.disconnect(begin);
                    clock.disconnect(end);
                    let mut all = work.take();
                    all.sort();
                    println!("20 frames: middle {} us, slowest {} us", all[10], all[19]);
                }
                "say" => {
                    let pane = window.pane();
                    let picked: Vec<_> = pane.selected().iter().map(|e| e.display_name().into_owned()).collect();
                    println!("{:?}, {} rows, selected {picked:?}", pane.location(), pane.entry_count());
                }
                "sh" => _ = std::process::Command::new("sh").args(["-c", rest]).status(),
                "filter" => window.pane().set_filter(rest),
                "time" => {
                    let (done, loaded) = async_channel::bounded(1);
                    let start = std::time::Instant::now();
                    let pane = window.pane();
                    let id = pane.connect_local("loaded", false, move |_| {
                        let _ = done.try_send(start.elapsed());
                        None
                    });
                    pane.navigate(&place(rest));
                    let rows = loaded.recv().await;
                    pane.disconnect(id);
                    glib::idle_add_local_full(glib::Priority::LOW, move || {
                        println!("{} rows: in after {rows:?}, idle after {:?}", pane.entry_count(), start.elapsed());
                        glib::ControlFlow::Break
                    });
                }
                "dark" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark),
                "light" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight),
                "shot" => shot(here.upcast_ref(), rest).await,
                "key" => match gtk::accelerator_parse(rest) {
                    // Runs what a key is bound to, as the window's shortcuts would.
                    Some(wanted) => match crate::actions::all().find(|a| a.keys_now().iter().any(|k| gtk::accelerator_parse(k) == Some(wanted))) {
                        Some(a) => _ = WidgetExt::activate_action(&window, &format!("win.{}", a.name), None),
                        None => match crate::settings::get().commands.iter().position(|o| gtk::accelerator_parse(&o.key) == Some(wanted)) {
                            Some(own) => crate::commands::run_own(&window, own),
                            None => eprintln!("script: nothing on {rest}"),
                        },
                    },
                    None => eprintln!("script: bad key {rest}"),
                },
                "pop" => match find_popover(here.upcast_ref()) {
                    Some(popover) => shot(&popover, rest).await,
                    None => eprintln!("script: no popover is open"),
                },
                "prefs" => crate::prefs::present_at(&window, rest),
                "down" => if let Some(all) = find_scroll(here.upcast_ref()) { all.vadjustment().set_value(rest.parse().unwrap_or(f64::MAX)) },
                // Chooses an entry of the open menu that came from outside, by its name.
                "outside" => crate::commands::choose(&window, rest),
                "pages" => crate::viewer::pdf::drive(rest).await,
                "view" => match obsidra_core::list::entry_for(std::path::Path::new(rest)) {
                    Some(entry) => crate::viewer::open(&window.application().expect("has an app"), std::sync::Arc::new(entry), vec![]),
                    None => eprintln!("script: no file {rest}"),
                },
                "viewtime" => {
                    let start = std::time::Instant::now();
                    let Some(entry) = obsidra_core::list::entry_for(std::path::Path::new(rest)) else { continue };
                    crate::viewer::open(&window.application().expect("has an app"), std::sync::Arc::new(entry), vec![]);
                    let Some(frame) = crate::viewer::last() else { continue };
                    let next = || async { glib::timeout_future(Duration::from_millis(1)).await };
                    while frame.window.frame_clock().is_none_or(|c| c.frame_counter() < 1) || frame.window.width() == 0 {
                        next().await;
                    }
                    let shown = start.elapsed();
                    while !frame.has_contents() && start.elapsed() < Duration::from_secs(20) {
                        next().await;
                    }
                    let read = start.elapsed();
                    let drawn = frame.window.frame_clock().map(|c| c.frame_counter());
                    frame.window.queue_draw();
                    while frame.window.frame_clock().map(|c| c.frame_counter()) == drawn {
                        next().await;
                    }
                    println!("{rest}: window {shown:?}, file read {read:?}, drawn {:?}", start.elapsed());
                }
                "list" => crate::tools::save_list_now(&window, rest.into()),
                "film" => crate::viewer::media::watch(&here, Duration::from_millis(rest.parse().expect("milliseconds"))).await,
                // In a picture: X Y, how many times enlarged (0 leaves it), and "click".
                "aim" => {
                    let at: Vec<&str> = rest.split_whitespace().collect();
                    let number = |i: usize| at.get(i).and_then(|n| n.parse::<f64>().ok());
                    crate::viewer::picture::point(here.upcast_ref(), number(0).unwrap_or(0.0), number(1).unwrap_or(0.0), number(2).filter(|n| *n > 0.0), at.contains(&"click"));
                }
                "over" => crate::viewer::media::point(rest.parse().expect("0 to 1")),
                "pull" | "give" | "player" => crate::viewer::media::player(verb, rest),
                "stall" => println!("longest stall: {:?}", stall()),
                "memory" => println!("memory: {}", std::fs::read_to_string("/proc/self/status").unwrap_or_default().lines().filter(|l| l.starts_with("VmRSS") || l.starts_with("RssAnon")).collect::<Vec<_>>().join(", ").replace(['\t', ' '], "")),
                "on" => here = match crate::viewer::last().filter(|_| rest == "view") {
                    Some(frame) => frame.window.clone().upcast(),
                    // Any other window by its title, such as "Presentation".
                    None => window.application().expect("has an app").windows().into_iter().find(|w| w.title().is_some_and(|t| t == rest)).unwrap_or(window.clone().upcast()),
                },
                "audit" => {
                    let tops = gtk::Window::list_toplevels();
                    let found: usize = tops.iter().filter(|w| w.is_mapped()).map(|w| audit(w, &w.widget_name(), false)).sum();
                    println!("audit: {found} to fix");
                }
                "words" => gtk::Window::list_toplevels().iter().filter(|w| w.is_mapped()).for_each(words),
                "icons" => icon_sheet(rest),
                "quit" => window.application().expect("has an app").quit(),
                _ => eprintln!("script: unknown step {step}"),
            }
        }
    });
}

/// What listens to the wheel on a page of text that is drawn by itself.
fn find_wheel(top: &gtk::Widget) -> Option<gtk::EventControllerScroll> {
    if top.has_css_class("paper") {
        return top.observe_controllers().iter::<glib::Object>().flatten().find_map(|c| c.downcast().ok());
    }
    std::iter::successors(top.first_child(), |w| w.next_sibling()).filter(|w| w.is_mapped()).find_map(|w| find_wheel(&w))
}

/// The longest gap between two beats of a clock that runs with all other work of the main loop.
fn stall() -> Duration {
    thread_local! {
        static BEAT: std::cell::Cell<Option<(std::time::Instant, Duration)>> = const { std::cell::Cell::new(None) };
    }
    let now = std::time::Instant::now();
    let Some((last, longest)) = BEAT.get() else {
        BEAT.set(Some((now, Duration::ZERO)));
        glib::timeout_add_local_full(Duration::from_millis(2), glib::Priority::DEFAULT, || {
            let (last, longest) = BEAT.get().expect("set before");
            BEAT.set(Some((std::time::Instant::now(), longest.max(last.elapsed()))));
            glib::ControlFlow::Continue
        });
        return Duration::ZERO;
    };
    BEAT.set(Some((now, Duration::ZERO)));
    longest.max(last.elapsed())
}

fn hits(trigger: &gtk::ShortcutTrigger, key: gdk::Key, mods: gdk::ModifierType) -> bool {
    if let Some(both) = trigger.downcast_ref::<gtk::AlternativeTrigger>() {
        return hits(&both.first(), key, mods) || hits(&both.second(), key, mods);
    }
    trigger.downcast_ref::<gtk::KeyvalTrigger>().is_some_and(|t| t.keyval() == key && t.modifiers() == mods)
}

fn place(name: &str) -> Location {
    let here = std::env::args_os().nth(1).unwrap_or_default().into();
    match name.split_once(' ').unwrap_or((name, "")) {
        ("home", _) => Location::Home,
        ("trash", _) => Location::Trash,
        ("zip", file) => Location::Archive { file: file.into(), inner: "".into() },
        ("below", folder) => Location::Below(if folder.is_empty() { here } else { folder.into() }),
        ("find", words) => Location::Search { root: here, query: words.into(), contents: false, how: Default::default() },
        ("everywhere", words) => Location::Search { root: here, query: words.into(), contents: false, how: obsidra_core::search::How { everywhere: true, ..Default::default() } },
        _ => Location::Path(name.into()),
    }
}

/// The last match wins: dialogs come after the window below them.
fn find_button(w: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    fn says(w: &gtk::Widget, name: &str) -> bool {
        w.downcast_ref::<gtk::Label>().is_some_and(|l| l.text() == name) || std::iter::successors(w.first_child(), |c| c.next_sibling()).any(|c| says(&c, name))
    }
    let is_button = w.is::<gtk::Button>() || w.is::<gtk::CheckButton>() || w.is::<gtk::MenuButton>() || w.is::<gtk::ListBoxRow>();
    let below = std::iter::successors(w.last_child(), |c| c.prev_sibling()).find_map(|c| find_button(&c, name));
    below.or_else(|| (is_button && w.is_mapped() && (w.tooltip_text().as_deref() == Some(name) || says(w, name))).then(|| w.clone()))
}

/// The scrolled page of the dialog on top.
fn find_scroll(w: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    let below = std::iter::successors(w.last_child(), |c| c.prev_sibling()).find_map(|c| find_scroll(&c));
    below.or_else(|| w.downcast_ref::<gtk::ScrolledWindow>().filter(|s| s.is_mapped() && s.vadjustment().upper() > s.vadjustment().page_size()).cloned())
}

fn find_popover(w: &gtk::Widget) -> Option<gtk::Widget> {
    if w.is::<gtk::Popover>() && w.is_mapped() {
        return Some(w.clone());
    }
    std::iter::successors(w.first_child(), |c| c.next_sibling()).find_map(|c| find_popover(&c))
}

/// Whether there are words to read in it.
fn has_words(w: &gtk::Widget) -> bool {
    let own = w.downcast_ref::<gtk::Label>().is_some_and(|l| !l.label().is_empty()) || w.is::<gtk::Text>() || w.is::<gtk::DropDown>();
    own || std::iter::successors(w.first_child(), |c| c.next_sibling()).any(|c| c.get_visible() && !c.is::<gtk::Popover>() && has_words(&c))
}

/// How many widgets below `w` do not say what they are. `told` is inside of something that does.
fn audit(w: &gtk::Widget, at: &str, told: bool) -> usize {
    let at = format!("{at} > {}{}", w.type_().name().trim_start_matches("Gtk"), w.css_classes().iter().map(|c| format!(".{c}")).collect::<String>());
    let mut found = 0;
    let mut say = |what: String| {
        found += 1;
        println!("audit: {what}: {}", at.chars().rev().take(260).collect::<Vec<_>>().into_iter().rev().collect::<String>());
    };
    let control = w.is::<gtk::Button>() || w.is::<gtk::MenuButton>() || w.is::<gtk::ListBoxRow>() || w.is::<gtk::FlowBoxChild>() || w.type_().name() == "GtkModelButton";
    let tip = w.tooltip_text().is_some_and(|t| !t.is_empty());
    let mut told = told || tip;
    // What is not on the screen now gets its words from `ui::name_toolkit_buttons` when it appears.
    let later = !w.is_mapped() && w.downcast_ref::<gtk::Button>().and_then(crate::ui::icon_of).is_some_and(|i| crate::ui::meaning(&i).is_some());
    if control && !later && !has_words(w) {
        // A cell around a control leaves the talking to it.
        let holder = (w.is::<gtk::FlowBoxChild>() || w.is::<gtk::ListBoxRow>()) && !w.is_focusable();
        if !told && !holder {
            say("no tooltip".into());
        }
        if tip && !gtk::test_accessible_has_property(w, gtk::AccessibleProperty::Label) && !gtk::test_accessible_has_relation(w, gtk::AccessibleRelation::LabelledBy) {
            say("no accessible name".into());
        }
        told |= !holder;
    }
    if let Some(image) = w.downcast_ref::<gtk::Image>() {
        let names = match (image.icon_name(), image.gicon().and_downcast::<gtk::gio::ThemedIcon>()) {
            (Some(name), _) => vec![name],
            (None, Some(themed)) => themed.names(),
            _ => vec![],
        };
        if !names.is_empty() && names[0] != "image-missing" {
            let names: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
            let found = gtk::IconTheme::for_display(&gdk::Display::default().unwrap()).lookup_icon(names[0], &names[1..], 16, 1, w.direction(), gtk::IconLookupFlags::empty());
            let uri = found.file().map(|f| f.uri().to_string()).unwrap_or_default();
            if !uri.starts_with("resource:///io/github/maremon7415/") {
                say(format!("{} is from {uri}", names[0]));
            }
        }
        // Parts of a control that has words, not marks of their own.
        let part = w.has_css_class("dropdown-arrow") || w.has_css_class("expander-row-arrow") || w.parent().is_some_and(|p| p.is::<gtk::Switch>() || p.has_css_class("prefixes") || p.type_().name() == "AdwIndicatorBin") || names.first().is_some_and(|n| n.starts_with("go-next"));
        // Large ones are pictures of the thing, next to its name.
        let part = part || w.width() >= 48;
        if !told && !part && w.is_mapped() && image.storage_type() != gtk::ImageType::Empty && !w.parent().is_some_and(|p| has_words(&p)) {
            say("a mark without a tooltip".into());
        }
    }
    let below: Vec<_> = std::iter::successors(w.first_child(), |c| c.next_sibling()).collect();
    found + below.iter().map(|c| audit(c, &at, told)).sum::<usize>()
}

fn words(w: &gtk::Widget) {
    if let Some(label) = w.downcast_ref::<gtk::Label>().filter(|l| !l.label().is_empty() && l.is_mapped()) {
        println!("{}: {}", if label.layout().is_ellipsized() { "cut" } else { "word" }, label.text().replace('\n', " / "));
    }
    if let Some(tip) = w.tooltip_text().filter(|t| !t.is_empty()) {
        println!("tip: {}", tip.replace('\n', " / "));
    }
    std::iter::successors(w.first_child(), |c| c.next_sibling()).for_each(|c| words(&c));
}

/// All icons of the app on dark and on light: symbolic ones at 16 and 32, files and folders at 16, 24 and 64.
fn icon_sheet(file: &str) {
    const WIDTH: f32 = 1360.0;
    let theme = gtk::IconTheme::for_display(&gdk::Display::default().unwrap());
    let mut names: Vec<String> = theme.icon_names().into_iter().map(Into::into).filter(|n: &String| n.ends_with("-symbolic")).collect();
    names.retain(|n| theme.lookup_icon(n, &[], 16, 1, gtk::TextDirection::Ltr, gtk::IconLookupFlags::empty()).file().is_some_and(|f| f.uri().contains("maremon7415")));
    names.sort();
    let kinds = crate::icons::every();
    let snapshot = gtk::Snapshot::new();
    let move_to = |x: f32, y: f32| {
        snapshot.save();
        snapshot.translate(&graphene::Point::new(x, y));
    };
    let (across, wide) = ((WIDTH as usize - 32) / 64, (WIDTH as usize - 32) / 120);
    let half = 48.0 + names.len().div_ceil(across) as f32 * 48.0 + kinds.len().div_ceil(wide) as f32 * 84.0;
    for (dark, top) in [(true, 0.0), (false, half)] {
        let of = |c: &str| gdk::RGBA::parse(c).unwrap();
        let (ground, ink) = if dark { (of("#171a1e"), of("#e8ebe9")) } else { (of("#fdfdfd"), of("#1b1f22")) };
        snapshot.append_color(&ground, &graphene::Rect::new(0.0, top, WIDTH, half));
        for (i, name) in names.iter().enumerate() {
            let (x, y) = (16.0 + (i % across) as f32 * 64.0, top + 16.0 + (i / across) as f32 * 48.0);
            for (size, dx, dy) in [(16, 0.0, 8.0), (32, 22.0, 0.0)] {
                move_to(x + dx, y + dy);
                let icon = theme.lookup_icon(name, &[], size, 1, gtk::TextDirection::Ltr, gtk::IconLookupFlags::empty());
                gtk::prelude::SymbolicPaintableExt::snapshot_symbolic(&icon, &snapshot, size as f64, size as f64, &[ink, of("#d9534a"), of("#d29b2e"), of("#4a9d5b")]);
                snapshot.restore();
            }
        }
        let below = top + 32.0 + names.len().div_ceil(across) as f32 * 48.0;
        for (i, kind) in kinds.iter().enumerate() {
            let (x, y) = (16.0 + (i % wide) as f32 * 120.0, below + (i / wide) as f32 * 84.0);
            for (size, dx, dy) in [(64, 0.0, 0.0), (24, 68.0, 0.0), (16, 68.0, 36.0)] {
                let texture = crate::icons::texture(*kind, size, &of("#2f9c86"), dark);
                snapshot.append_texture(&texture, &graphene::Rect::new(x + dx, y + dy, size as f32, size as f32));
            }
        }
    }
    let node = snapshot.to_node().expect("icons");
    save(node, WIDTH, half * 2.0, file);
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
    save(node, w as f32, h as f32, file);
}

fn save(node: gsk::RenderNode, w: f32, h: f32, file: &str) {
    let renderer = gsk::CairoRenderer::new();
    renderer.realize_for_display(&gdk::Display::default().unwrap()).unwrap();
    let texture = renderer.render_texture(node, Some(&graphene::Rect::new(0.0, 0.0, w, h)));
    if let Err(e) = texture.save_to_png(file) {
        eprintln!("script: {file}: {e}");
    }
    renderer.unrealize();
}
