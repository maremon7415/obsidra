//! The terminal panel under the files, one for each tab. The shell and the pane follow each other.

mod quote;
pub use quote::{name_of, quote};
mod vte;

use obsidra_core::t;
use crate::settings;
use crate::ui::{self, MenuItem};
use crate::window::{Tab, Window};
use adw::prelude::*;
use gtk::{gdk, glib, pango};
use obsidra_core::Location;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use vte::Terminal;

const LOWEST: i32 = 110;

/// What is known about where the shell is.
#[derive(Default)]
struct Follow {
    /// The folder the shell and the pane last agreed on, by the name the pane has for it.
    agreed: PathBuf,
    /// The shell's own folder, with links resolved by the kernel.
    real: Option<PathBuf>,
    /// A `cd` on its way.
    sent: Option<(PathBuf, Instant)>,
}

struct Shell {
    terminal: Terminal,
    name: String,
    pid: Cell<i32>,
    /// The prompt has been drawn.
    ready: Cell<bool>,
    /// Something was typed that Enter has not sent yet. A `cd` would run together with it.
    typing: Cell<bool>,
    /// Enter was pressed since the last `cd`. The line may have been an unfinished one, such as an open quotation
    /// mark, that the shell still waits to see the end of: a `cd` would become part of that command.
    entered: Cell<bool>,
    look_due: Cell<bool>,
    follow: RefCell<Follow>,
}

impl Shell {
    /// The shell waits at its prompt: it has the keyboard and reads single keys, as line editors do.
    // shortcut: a `read` typed at a fish prompt looks the same, fine until a shell can tell us itself.
    fn at_prompt(&self) -> bool {
        self.pid.get() > 0 && self.ready.get() && self.terminal.foreground() == Some((self.pid.get(), true))
    }

    /// The program that has the keyboard instead of the shell.
    fn program(&self) -> Option<String> {
        let (group, _) = self.terminal.foreground().filter(|(group, _)| *group != self.pid.get() && self.pid.get() > 0)?;
        // /proc answers from memory. A program may have ended in this very moment.
        let name = std::fs::read_to_string(format!("/proc/{group}/comm")).ok()?;
        Some(name.trim().to_owned())
    }
}

pub struct Console {
    pub widget: gtk::Revealer,
    tab: glib::WeakRef<Tab>,
    body: gtk::Box,
    holder: adw::Bin,
    place: gtk::Label,
    running: gtk::Label,
    shell: RefCell<Option<Rc<Shell>>>,
}

impl Console {
    pub fn new(tab: &Tab) -> Rc<Self> {
        let place = gtk::Label::builder().xalign(0.0).single_line_mode(true).hexpand(true).ellipsize(pango::EllipsizeMode::Start).css_classes(["soft"]).build();
        let running = gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).max_width_chars(24).valign(gtk::Align::Center).css_classes(["console-program"]).visible(false).build();
        let bar = gtk::Box::builder().spacing(8).css_classes(["console-bar"]).build();
        bar.append(&gtk::Image::from_icon_name("utilities-terminal-symbolic"));
        bar.append(&place);
        bar.append(&running);
        let close = ui::icon_button("window-close-symbolic", t!("Hide the terminal"));
        bar.append(&close);
        let holder = adw::Bin::builder().vexpand(true).build();
        let slab = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["slab", "console"]).overflow(gtk::Overflow::Hidden).vexpand(true).build();
        slab.append(&bar);
        slab.append(&holder);
        let grip = gtk::Box::builder().css_classes(["grip", "level"]).height_request(8).build();
        grip.set_cursor_from_name(Some("row-resize"));
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).height_request(settings::get().terminal_height.max(LOWEST)).build();
        body.append(&grip);
        body.append(&slab);
        let widget = gtk::Revealer::builder().child(&body).transition_type(gtk::RevealerTransitionType::SlideUp).transition_duration(220).vexpand(false).build();
        let console = Rc::new(Console { widget, tab: tab.downgrade(), body, holder, place, running, shell: RefCell::default() });

        let drag = gtk::GestureDrag::new();
        // The grip moves with the edge it drags, so each offset adds to the height it has by now.
        drag.connect_drag_update(glib::clone!(#[weak] console, move |_, _, y| {
            let most = console.tab.upgrade().map_or(LOWEST, |t| t.height() - 160).max(LOWEST);
            console.body.set_height_request((console.body.height() - y as i32).clamp(LOWEST, most));
        }));
        drag.connect_drag_end(glib::clone!(#[weak] console, move |_, _, _| settings::update(|s| s.terminal_height = console.body.height_request())));
        grip.add_controller(drag);
        close.connect_clicked(glib::clone!(#[weak] console, move |_| console.show(false)));

        settings::on_change(glib::clone!(#[weak] console, #[upgrade_or] false, move |_| {
            console.dress();
            true
        }));
        let dark = adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak] console, move |_| {
            // The new colours can be read once a frame has been styled with them.
            glib::timeout_add_local_once(Duration::from_millis(60), move || console.dress());
        }));
        let dark = Cell::new(Some(dark));
        console.widget.connect_destroy(move |_| if let Some(id) = dark.take() {
            adw::StyleManager::default().disconnect(id);
        });
        console
    }

    pub fn is_open(&self) -> bool {
        self.widget.reveals_child()
    }

    pub fn has_focus(&self) -> bool {
        self.widget.focus_child().is_some()
    }

    pub fn show(self: &Rc<Self>, open: bool) {
        let had_focus = self.has_focus();
        if open && self.shell.borrow().is_none() {
            self.start();
        }
        self.widget.set_reveal_child(open);
        if open {
            // A split or a smaller window may have taken the room it had.
            let most = self.tab.upgrade().map_or(0, |t| t.height()) - 160;
            if most > LOWEST && self.body.height_request() > most {
                self.body.set_height_request(most);
            }
            self.focus();
        } else if had_focus && let Some(tab) = self.tab.upgrade() {
            tab.focus_content();
        }
        if let Some(window) = self.window() {
            window.queue_status();
        }
    }

    pub fn focus(&self) {
        if let Some(shell) = &*self.shell.borrow() {
            shell.terminal.widget.grab_focus();
        }
    }

    /// The program that would be cut off if the terminal closed now.
    pub fn program(&self) -> Option<String> {
        self.shell.borrow().as_ref()?.program()
    }

    fn window(&self) -> Option<Window> {
        self.widget.root().and_downcast()
    }

    fn start(self: &Rc<Self>) {
        let Some(terminal) = Terminal::new() else { return self.holder.set_child(Some(&missing())) };
        let program = std::env::var_os("SHELL").filter(|s| !s.is_empty()).or_else(|| terminal.user_shell()).unwrap_or_else(|| "/bin/sh".into());
        let folder = self.tab.upgrade().and_then(|t| t.pane().location().folder().map(Path::to_owned)).unwrap_or_else(glib::home_dir);
        let widget = &terminal.widget;
        widget.set_property("scrollback-lines", 10_000u32);
        widget.set_property("audible-bell", false);
        widget.set_property("pointer-autohide", true);
        widget.set_hexpand(true);
        widget.update_property(&[gtk::accessible::Property::Label(t!("Terminal"))]);
        let scroll = gtk::ScrolledWindow::builder().child(widget).hscrollbar_policy(gtk::PolicyType::Never).build();
        self.holder.set_child(Some(&scroll));
        self.place.set_label(&crate::places::short(&folder));
        let shell = Rc::new(Shell {
            name: quote::name_of(&program),
            terminal: terminal.clone(),
            pid: Cell::default(),
            ready: Cell::default(),
            typing: Cell::default(),
            entered: Cell::default(),
            look_due: Cell::default(),
            follow: RefCell::new(Follow { agreed: folder.clone(), ..Follow::default() }),
        });
        self.shell.replace(Some(shell.clone()));
        self.dress();

        widget.connect_local("contents-changed", false, glib::clone!(#[weak(rename_to = console)] self, #[upgrade_or] None, move |_| {
            console.look_soon();
            None
        }));
        widget.connect_local("child-exited", false, glib::clone!(#[weak(rename_to = console)] self, #[upgrade_or] None, move |_| {
            // Not inside its own signal.
            glib::idle_add_local_once(move || console.ended());
            None
        }));
        self.accept_files(widget);
        let middle = gtk::GestureClick::builder().button(2).propagation_phase(gtk::PropagationPhase::Capture).build();
        middle.connect_pressed(glib::clone!(#[weak] shell, move |_, _, _, _| shell.typing.set(true)));
        widget.add_controller(middle);
        ui::on_context(widget, glib::clone!(#[weak(rename_to = console)] self, move |at| console.menu(at)));
        terminal.spawn(&program, &folder, glib::clone!(#[weak(rename_to = console)] self, #[weak] shell, move |done| match done {
            Ok(pid) => {
                shell.pid.set(pid);
                console.look_soon();
            }
            Err(why) => {
                console.shell.take();
                console.holder.set_child(Some(&note(t!("The shell did not start"), &why)));
            }
        }));
    }

    /// The shell is gone: the panel closes, and opens with a new one next time.
    fn ended(self: &Rc<Self>) {
        let focus = self.has_focus();
        self.widget.set_reveal_child(false);
        self.shell.take();
        self.running.set_visible(false);
        if focus && let Some(tab) = self.tab.upgrade() {
            tab.focus_content();
        }
        if let Some(window) = self.window() {
            window.queue_status();
        }
    }

    /// Font and colours.
    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    fn dress(&self) {
        let shell = self.shell.borrow();
        let Some(terminal) = shell.as_ref().map(|s| &s.terminal) else { return };
        terminal.set_font(Some(settings::get().terminal_font.as_deref().unwrap_or("Monospace 11")));
        let style = self.holder.style_context();
        let named = |name: &str| style.lookup_color(name).unwrap_or(gdk::RGBA::BLACK);
        terminal.set_colors(&named("view_fg_color"), &named("view_bg_color"), &std::array::from_fn(|i| named(&format!("term_{i}"))), &named("accent_color"));
    }

    // ---- keys, menu, drops

    /// A key pressed while the terminal has the focus. The shell gets all of them, except the copy and paste
    /// every terminal has, and the keys that lead out of it.
    pub fn key(&self, keys: &gtk::EventControllerKey, key: gdk::Key, mods: gdk::ModifierType) -> glib::Propagation {
        use gdk::ModifierType as M;
        let Some(shell) = self.shell.borrow().clone() else { return glib::Propagation::Proceed };
        let held = mods & gtk::accelerator_get_default_mod_mask();
        let leads_out = |name: &str| {
            crate::actions::all().find(|a| a.name == name).is_some_and(|a| a.keys_now().iter().filter_map(gtk::accelerator_parse).any(|(k, m)| k == key.to_lower() && m == held))
        };
        if ["terminal", "focus-terminal"].into_iter().any(leads_out) {
            return glib::Propagation::Proceed;
        }
        if held == M::CONTROL_MASK | M::SHIFT_MASK && key.to_lower() == gdk::Key::c {
            shell.terminal.copy();
            return glib::Propagation::Stop;
        }
        if held == M::CONTROL_MASK | M::SHIFT_MASK && key.to_lower() == gdk::Key::v {
            shell.typing.set(true);
            shell.terminal.paste();
            return glib::Propagation::Stop;
        }
        let sends = [gdk::Key::Return, gdk::Key::KP_Enter].contains(&key) || (held == M::CONTROL_MASK && [gdk::Key::c, gdk::Key::u, gdk::Key::d].contains(&key.to_lower()));
        let modifier = keys.current_event().and_then(|e| e.downcast::<gdk::KeyEvent>().ok()).is_some_and(|e| e.is_modifier());
        if !modifier {
            shell.typing.set(!sends);
            shell.entered.set(shell.entered.get() || sends);
        }
        if keys.forward(&shell.terminal.widget) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
    }

    fn menu(self: &Rc<Self>, at: Option<(f64, f64)>) {
        let Some(shell) = self.shell.borrow().clone() else { return };
        let mut items: Vec<MenuItem> = vec![];
        if shell.terminal.has_selection() {
            let terminal = shell.terminal.clone();
            items.push((t!("Copy"), Box::new(move || terminal.copy())));
        }
        let from = Rc::downgrade(&shell);
        items.push((t!("Paste"), Box::new(move || if let Some(shell) = from.upgrade() {
            shell.typing.set(true);
            shell.terminal.paste();
        })));
        items.push((t!("Hide the terminal"), Box::new(glib::clone!(#[weak(rename_to = console)] self, move || console.show(false)))));
        ui::popup(&shell.terminal.widget, at, items);
    }

    fn accept_files(self: &Rc<Self>, widget: &gtk::Widget) {
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.connect_drop(glib::clone!(#[weak(rename_to = console)] self, #[upgrade_or] false, move |_, value, _, _| {
            let paths: Vec<PathBuf> = value.get::<gdk::FileList>().map(|l| l.files().iter().filter_map(|f| f.path()).collect()).unwrap_or_default();
            console.insert(&paths)
        }));
        widget.add_controller(drop);
    }

    /// Types the paths, quoted for this shell, without running anything.
    pub fn insert(&self, paths: &[PathBuf]) -> bool {
        let Some(shell) = self.shell.borrow().clone() else { return false };
        let words: Option<Vec<String>> = paths.iter().map(|p| quote::quote(&shell.name, p)).collect();
        let Some(words) = words.filter(|w| !w.is_empty()) else {
            if let Some(window) = self.window() {
                window.toast(t!("This shell has no way to write that name"));
            }
            return false;
        };
        shell.typing.set(true);
        shell.terminal.feed(format!("{} ", words.join(" ")).as_bytes());
        shell.terminal.widget.grab_focus();
        true
    }

    /// Runs a file, or a program with it, once the shell waits for a command.
    pub fn run(self: &Rc<Self>, with: Option<&str>, path: &Path) {
        let (with, path) = (with.map(|w| format!("{w} ")), path.to_owned());
        self.enter(move |shell| Some(format!("{}{}", with.unwrap_or_default(), quote::quote(&shell.name, &path)?)));
    }

    /// Runs a typed command line in `folder`.
    pub fn run_line(self: &Rc<Self>, line: String, folder: PathBuf) {
        self.enter(move |shell| {
            // The shell may be somewhere else, when it is not made to follow the pane.
            let here = std::fs::read_link(format!("/proc/{}/cwd", shell.pid.get())).ok();
            if here.is_some() && here == folder.canonicalize().ok() {
                return Some(line);
            }
            Some(format!("cd {} && {line}", quote::quote(&shell.name, &folder)?))
        });
    }

    fn enter(self: &Rc<Self>, line: impl FnOnce(&Shell) -> Option<String> + 'static) {
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = console)] self, async move {
            // A shell that was started just now reads its settings first.
            for _ in 0..60 {
                if console.shell.borrow().as_ref().is_none_or(|s| s.at_prompt() || s.program().is_some()) {
                    break;
                }
                glib::timeout_future(Duration::from_millis(50)).await;
            }
            let (Some(shell), Some(window)) = (console.shell.borrow().clone(), console.window()) else { return };
            if let Some(program) = shell.program() {
                return window.toast(&t!("“{program}” is still running in the terminal", program));
            }
            if shell.typing.get() {
                return window.toast(t!("The terminal has an unfinished line. Finish or clear it first."));
            }
            let Some(line) = line(&shell) else { return window.toast(t!("This shell has no way to write that name")) };
            shell.entered.set(true);
            shell.terminal.feed(format!("{line}\r").as_bytes());
        }));
    }

    #[cfg(debug_assertions)] // For the script.
    pub fn act(&self, verb: &str, text: &str) {
        let Some(shell) = self.shell.borrow().clone() else { return println!("terminal: closed") };
        match verb {
            "term" => {
                shell.entered.set(true);
                shell.terminal.feed(format!("{text}\r").as_bytes());
            }
            "typed" => {
                shell.typing.set(true);
                shell.terminal.feed(text.as_bytes());
            }
            "insert" => _ = self.insert(&text.split_whitespace().map(PathBuf::from).collect::<Vec<_>>()),
            _ => println!("terminal: {} at {}, runs {:?}, prompt {}", shell.name, self.place.label(), shell.program(), shell.at_prompt()),
        }
    }

    // ---- following

    /// The active pane shows another folder: the shell goes there, when it is free to.
    pub fn pane_moved(self: &Rc<Self>) {
        let Some(shell) = self.shell.borrow().clone() else { return };
        let Some(Location::Path(folder)) = self.tab.upgrade().map(|t| t.pane().location()) else { return };
        if !settings::get().terminal_follows_pane || shell.typing.get() || shell.follow.borrow().sent.is_some() || shell.follow.borrow().agreed == folder || !shell.at_prompt() {
            return;
        }
        let Some(word) = quote::quote(&shell.name, &folder) else { return };
        if shell.entered.replace(false) {
            // Ctrl+C at a prompt only drops what is unfinished. Then everything is looked at afresh.
            shell.terminal.feed(b"\x03");
            glib::timeout_add_local_once(Duration::from_millis(150), glib::clone!(#[weak(rename_to = console)] self, move || console.pane_moved()));
            return;
        }
        // The space in front keeps it out of the history of most shells.
        shell.terminal.feed(format!(" cd {word}\r").as_bytes());
        shell.follow.borrow_mut().sent = Some((folder, Instant::now()));
        self.look_soon();
    }

    fn look_soon(self: &Rc<Self>) {
        let Some(shell) = self.shell.borrow().clone() else { return };
        if !shell.look_due.replace(true) {
            glib::timeout_add_local_once(Duration::from_millis(120), glib::clone!(#[weak(rename_to = console)] self, #[weak] shell, move || {
                shell.look_due.set(false);
                console.look(&shell);
            }));
        }
    }

    /// Finds out where the shell is now and what runs in it. /proc knows this for every shell, also for those
    /// that do not announce their folder, and never mistakes a folder on another computer for one here.
    fn look(self: &Rc<Self>, shell: &Rc<Shell>) {
        if shell.pid.get() == 0 {
            return;
        }
        shell.ready.set(true);
        let program = shell.program();
        self.running.set_visible(program.is_some());
        self.running.set_label(&program.unwrap_or_default());
        let Ok(now) = std::fs::read_link(format!("/proc/{}/cwd", shell.pid.get())) else { return };
        let mut follow = shell.follow.borrow_mut();
        let moved = follow.real.as_ref().is_some_and(|old| *old != now);
        follow.real = Some(now.clone());
        if let Some((folder, since)) = &follow.sent {
            // Not moved after a while: the same folder under another name, or one the shell may not enter.
            if moved || since.elapsed() > Duration::from_millis(1500) {
                follow.agreed = folder.clone();
                follow.sent = None;
                drop(follow);
                self.place.set_label(&crate::places::short(&now));
                // The pane may have gone on in the meantime.
                self.pane_moved();
            } else {
                drop(follow);
                self.look_soon();
            }
            return;
        }
        self.place.set_label(&crate::places::short(&now));
        if !moved {
            return;
        }
        follow.agreed = now.clone();
        drop(follow);
        // A folder that was deleted under the shell is no place to go.
        if settings::get().pane_follows_terminal && !now.as_os_str().to_string_lossy().ends_with(" (deleted)") && let Some(tab) = self.tab.upgrade() {
            tab.pane().navigate(&Location::Path(now));
        }
    }
}

fn note(title: &str, text: &str) -> gtk::Widget {
    adw::StatusPage::builder().title(title).description(glib::markup_escape_text(text)).css_classes(["compact"]).build().upcast()
}

fn missing() -> gtk::Widget {
    note(
        t!("The terminal needs one more package"),
        t!("Install VTE for GTK 4, then open the terminal again.\nArch: vte4\nDebian and Ubuntu: libvte-2.91-gtk4-0\nFedora: vte291-gtk4"),
    )
}
