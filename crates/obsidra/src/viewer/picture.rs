//! Pictures: one at a time, the next ones ready before they are asked for.

mod about;
mod canvas;
pub(super) mod edit;
pub mod load;
pub mod pair;
mod picker;
mod strip;

use obsidra_core::t;
use super::{Can, Done, Frame, Group, Kind, Reader, Zoom, kind_of, text};
use crate::{settings, ui, wallpaper};
use adw::prelude::*;
pub use canvas::{Canvas, Ground, squares};
pub use load::texture;
use edit::Editor;
use gtk::{gdk, gio, glib};
use load::{How, Loaded, Part};
use obsidra_core::{Cancel, Entry, format, picture as file};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;
use picker::Picker;
use strip::Strip;

pub const KINDS: &[Kind] = &[Kind {
    group: Group::Pictures,
    ends: &[
        "jpg", "jpeg", "jpe", "png", "gif", "webp", "apng", "bmp", "tif", "tiff", "ico", "svg", "cur", "svgz", "heic", "heif", "hif", "avif", "jxl", "jp2", "j2k", "xpm", "xbm", "tga", "icb", "vda", "vst", "qoi", "ff", "ppm", "pgm", "pbm", "pnm", "pam", "pfm", "hdr", "exr", "dds", "icns", "psd", "psb", "xcf", "kra", "krz", "ora", "procreate",
        "sketch", "afphoto", "afdesign", "afpub", "af", "cdr", "xd", "cr2", "cr3", "crw", "nef", "nrw", "arw", "sr2", "srf", "dng", "orf", "rw2", "raf", "pef", "srw", "3fr", "erf", "iiq", "kdc", "mrw", "rwl", "x3f", "gpr", "dcr",
    ],
    mimes: &["image/"],
    make,
}];

/// Small versions that are kept: this one, two on the way, one back, and the one we came from.
const KEEP: usize = 5;
/// Decoded pixels a picture may hold on to while another one is looked at.
const SPARE: usize = 32 << 20;
/// How long each picture of a slide show stays.
const SLIDE: u32 = 4;

struct Picture {
    me: Weak<Picture>,
    frame: Weak<Frame>,
    /// Looking at it, or changing it.
    pages: gtk::Stack,
    body: gtk::Box,
    stage: gtk::Stack,
    canvas: Canvas,
    /// The canvas with what lies over it.
    over: gtk::Overlay,
    picker: RefCell<Option<Rc<Picker>>>,
    /// This picture beside another one, in place of everything else.
    beside: RefCell<Option<gtk::Widget>>,
    info: gtk::Revealer,
    details: gtk::Box,
    strip: Rc<Strip>,
    entry: RefCell<Arc<Entry>>,
    /// The one on the canvas; it lags behind `entry` while that is being read.
    shown: RefCell<Option<Loaded>>,
    /// Only a first impression is on the canvas.
    rough: Cell<bool>,
    ready: RefCell<VecDeque<(Arc<Entry>, Loaded)>>,
    /// What is being read, and what stops it.
    reading: RefCell<Vec<(Arc<Entry>, Cancel)>>,
    /// Which way the last step went.
    onward: Cell<bool>,
    /// Counts the pictures that were asked for, for work that comes back late.
    turn: Cell<u64>,
    /// Stops the reading of what is no longer looked at.
    cancel: RefCell<Cancel>,
    loading: Cell<bool>,
    view: Cell<u64>,
    slides: RefCell<Option<glib::SourceId>>,
    actions: gio::SimpleActionGroup,
    fullscreen: RefCell<Option<glib::SignalHandlerId>>,
    editor: RefCell<Option<Rc<Editor>>>,
    /// The buttons in the header, which are for looking.
    tools: gtk::Box,
}

fn make(frame: &Rc<Frame>, entry: &Arc<Entry>) -> Rc<dyn Reader> {
    let picture = Rc::new_cyclic(|me: &Weak<Picture>| Picture {
        me: me.clone(),
        frame: Rc::downgrade(frame),
        pages: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).build(),
        body: gtk::Box::builder().orientation(gtk::Orientation::Vertical).build(),
        stage: gtk::Stack::new(),
        canvas: Canvas::new(),
        over: gtk::Overlay::new(),
        picker: RefCell::default(),
        beside: RefCell::default(),
        info: gtk::Revealer::builder().hexpand(false).transition_type(gtk::RevealerTransitionType::SlideLeft).transition_duration(180).build(),
        details: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["picture-facts"]).build(),
        strip: Strip::new(frame),
        entry: RefCell::new(entry.clone()),
        shown: RefCell::default(),
        rough: Cell::default(),
        ready: RefCell::default(),
        reading: RefCell::default(),
        onward: Cell::new(true),
        turn: Cell::default(),
        cancel: RefCell::default(),
        loading: Cell::default(),
        view: Cell::default(),
        slides: RefCell::default(),
        actions: gio::SimpleActionGroup::new(),
        fullscreen: RefCell::default(),
        editor: RefCell::default(),
        tools: gtk::Box::builder().spacing(2).build(),
    });
    picture.over.set_child(Some(&picture.canvas));
    picture.stage.add_named(&picture.over, Some("picture"));
    picture.stage.add_named(&gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).build(), Some("wait"));
    picture.stage.add_named(&adw::StatusPage::builder().icon_name("image-missing-symbolic").build(), Some("why"));
    picture.info.set_child(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&picture.details).build()));
    let line = gtk::Box::builder().vexpand(true).build();
    line.append(&picture.stage);
    line.append(&picture.info);
    picture.body.append(&line);
    picture.body.append(&picture.strip.widget);
    picture.pages.add_child(&picture.body);
    picture.canvas.on_view(glib::clone!(#[weak] picture, move || picture.viewed()));
    picture.connect();
    picture.load();
    picture.show_strip();
    picture
}

/// For scripts that drive the app: points at a place, enlarges what is there, and clicks.
#[cfg(debug_assertions)]
pub fn point(root: &gtk::Widget, x: f64, y: f64, scale: Option<f64>, click: bool) {
    fn find(from: &gtk::Widget) -> Option<Canvas> {
        from.downcast_ref::<Canvas>().filter(|c| c.is_mapped()).cloned().or_else(|| std::iter::successors(from.first_child(), |w| w.next_sibling()).find_map(|w| find(&w)))
    }
    let Some(canvas) = find(root) else { return eprintln!("script: no picture") };
    if let Some(scale) = scale {
        canvas.enlarge(scale, (x, y));
    }
    for one in canvas.observe_controllers().iter::<glib::Object>().flatten() {
        if let Some(motion) = one.downcast_ref::<gtk::EventControllerMotion>() {
            motion.emit_by_name::<()>("motion", &[&x, &y]);
        }
        if let Some(press) = one.downcast_ref::<gtk::GestureClick>().filter(|g| click && g.button() < 2) {
            press.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
            press.emit_by_name::<()>("released", &[&1i32, &x, &y]);
        }
    }
}

/// Plays the frames of a picture that moves, for as long as the canvas is there and `on` says so.
pub fn animate(canvas: &Canvas, entry: &Entry, on: impl Fn() -> bool + 'static) {
    if !matches!(entry.extension().as_str(), "gif" | "webp" | "avif") || !ui::animations() {
        return;
    }
    let (out, frames) = async_channel::bounded(2);
    let path = entry.path();
    // Ends when nobody takes its frames any more.
    let _ = std::thread::Builder::new().name("animation".into()).spawn(move || if file::moves(&path) { load::play(&path, &out) });
    let canvas = canvas.downgrade();
    glib::spawn_future_local(async move {
        while let Ok((frame, stay)) = frames.recv().await {
            let Some(canvas) = canvas.upgrade().filter(|_| on()) else { return };
            canvas.set_frame(frame);
            in_sight(&canvas).await;
            drop(canvas);
            glib::timeout_future(stay).await;
        }
    });
}

/// Waits while nobody can see it: in another tab, or in a window that is covered.
async fn in_sight(canvas: &Canvas) {
    let window = canvas.root().and_downcast::<gtk::Window>();
    let hidden = || !canvas.is_mapped() || window.as_ref().is_some_and(|w| w.is_suspended());
    if !hidden() {
        return;
    }
    let (ring, bell) = async_channel::bounded(1);
    let rings = |ring: &async_channel::Sender<()>| {
        let ring = ring.clone();
        move || _ = ring.try_send(())
    };
    let map = canvas.connect_map({ let ring = rings(&ring); move |_| ring() });
    // Gone for good.
    let end = canvas.connect_destroy({ let ring = rings(&ring); move |_| ring() });
    let wake = window.as_ref().map(|w| w.connect_suspended_notify({ let ring = rings(&ring); move |_| ring() }));
    while hidden() && canvas.root().is_some() {
        let _ = bell.recv().await;
    }
    canvas.disconnect(map);
    canvas.disconnect(end);
    if let (Some(w), Some(id)) = (window, wake) {
        w.disconnect(id);
    }
}

impl Picture {
    fn frame(&self) -> Option<Rc<Frame>> {
        self.frame.upgrade()
    }

    fn cached(&self, entry: &Entry) -> Option<Loaded> {
        let mut ready = self.ready.borrow_mut();
        let at = ready.iter().position(|(e, _)| **e == *entry)?;
        // The one that was used last goes last.
        let one = ready.remove(at)?;
        ready.push_back(one.clone());
        Some(one.1)
    }

    fn keep(&self, entry: Arc<Entry>, loaded: Loaded) {
        let mut ready = self.ready.borrow_mut();
        ready.retain(|(e, _)| e.path() != entry.path());
        ready.push_back((entry, loaded));
        while ready.len() > KEEP {
            ready.pop_front();
        }
    }

    /// Reads the picture and puts it on the canvas. The one before stays until then.
    fn load(self: &Rc<Self>) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        self.cancel.replace(Cancel::default()).cancel();
        self.view.set(self.view.get() + 1);
        if let Some(before) = &*self.shown.borrow() {
            before.full.forget(SPARE);
        }
        let entry = self.entry.borrow().clone();
        let ready = self.cached(&entry);
        self.rough.set(false);
        self.loading.set(ready.is_none());
        if let Some(ready) = ready {
            self.show(ready);
            return self.ahead();
        }
        // What is already known of it is there after a few milliseconds.
        let of = entry.clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picture)] self, async move {
            let rough = gio::spawn_blocking(move || load::rough(&of.path(), of.modified)).await;
            if let Ok(Some(rough)) = rough && picture.turn.get() == turn && picture.loading.get() {
                picture.show(rough);
                picture.rough.set(true);
            }
        }));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picture)] self, async move {
            // Holding the key down only reads where it stops.
            if picture.shown.borrow().is_some() {
                glib::timeout_future(Duration::from_millis(40)).await;
            }
            if picture.turn.get() != turn {
                return;
            }
            glib::timeout_add_local_once(Duration::from_millis(350), glib::clone!(#[weak] picture, move || if picture.turn.get() == turn && picture.loading.get() && !picture.rough.get() {
                picture.stage.set_visible_child_name("wait");
            }));
            picture.read(entry);
        }));
    }

    /// Reads one, unless that is already going on, and shows it if it is still the one to look at.
    fn read(self: &Rc<Self>, entry: Arc<Entry>) {
        if self.cached(&entry).is_some() || self.reading.borrow().iter().any(|(e, _)| *e == entry) {
            return;
        }
        let cancel = Cancel::default();
        self.reading.borrow_mut().push((entry.clone(), cancel.clone()));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picture)] self, async move {
            let (path, stop) = (entry.path(), cancel.clone());
            let read = gio::spawn_blocking(move || if stop.is_cancelled() { Err(String::new()) } else { load::base(&path, &stop) }).await;
            picture.reading.borrow_mut().retain(|(e, _)| *e != entry);
            let awaited = picture.loading.get() && *picture.entry.borrow() == entry;
            if let Ok(Ok(loaded)) = &read {
                if !awaited {
                    loaded.full.forget(SPARE);
                }
                picture.keep(entry.clone(), loaded.clone());
            } else if cancel.is_cancelled() {
                // It was let go and is wanted again.
                if awaited {
                    picture.read(entry);
                }
                return;
            }
            if !awaited {
                return;
            }
            picture.loading.set(false);
            match read {
                Ok(Ok(loaded)) => picture.show(loaded),
                Ok(Err(why)) => picture.fail(&why),
                Err(_) => picture.fail(t!("Something went wrong while it was read.")),
            }
            picture.ahead();
        }));
    }

    /// Two on the way and one back, all at once, so that they are there when they are asked for.
    fn ahead(self: &Rc<Self>) {
        let Some(frame) = self.frame() else { return };
        let (all, at) = frame.neighbours();
        let way = if self.onward.get() { [1, 2, -1] } else { [-1, -2, 1] };
        let next: Vec<_> = way.into_iter().filter_map(|by| all.get(at.checked_add_signed(by)?).cloned()).collect();
        let here = self.entry.borrow().clone();
        self.reading.borrow().iter().filter(|(e, _)| *e != here && !next.contains(e)).for_each(|(_, c)| c.cancel());
        next.into_iter().for_each(|e| self.read(e));
    }

    fn fail(&self, why: &str) {
        self.shown.take();
        if let Some(page) = self.stage.child_by_name("why").and_downcast::<adw::StatusPage>() {
            page.set_title(t!("No picture to show"));
            page.set_description(Some(&glib::markup_escape_text(why)));
        }
        self.stage.set_visible_child_name("why");
        self.told();
    }

    fn show(self: &Rc<Self>, loaded: Loaded) {
        let entry = self.entry.borrow().clone();
        if let Some(editor) = &*self.editor.borrow() {
            editor.load(&loaded);
        }
        self.canvas.update_property(&[gtk::accessible::Property::Label(&entry.display_name())]);
        // The first impression becomes the picture itself, and whoever has begun to zoom stays there.
        if self.rough.take() && self.shown.borrow().as_ref().is_some_and(|s| s.size == loaded.size) {
            self.canvas.better(loaded.base.clone(), loaded.alpha);
        } else {
            self.canvas.show(loaded.base.clone(), loaded.size, loaded.alpha, loaded.how == How::Drawn);
        }
        self.stage.set_visible_child_name("picture");
        if let Some(picker) = self.picker.borrow().as_ref().filter(|_| !self.loading.get()) {
            picker.load(entry.path(), loaded.clone());
        }
        self.shown.replace(Some(loaded));
        self.told();
        self.tell_details();
        let turn = self.turn.get();
        if self.loading.get() {
            return;
        }
        animate(&self.canvas, &entry, glib::clone!(#[weak(rename_to = picture)] self, #[upgrade_or] false, move || {
            let on = picture.turn.get() == turn;
            if on && let Some(shown) = &mut *picture.shown.borrow_mut() {
                // One frame can't be made sharper than another.
                shown.how = How::Small;
            }
            on
        }));
    }

    /// Something else of the picture is on the screen: makes it sharp once that has settled.
    fn viewed(self: &Rc<Self>) {
        self.told();
        let view = self.view.get() + 1;
        self.view.set(view);
        // With all its pixels in memory a new part only takes a moment.
        let settled = if self.shown.borrow().as_ref().is_some_and(|s| s.full.at_hand().is_some()) { 25 } else { 90 };
        glib::timeout_add_local_once(Duration::from_millis(settled), glib::clone!(#[weak(rename_to = picture)] self, move || if picture.view.get() == view {
            picture.sharpen(view);
        }));
    }

    fn sharpen(self: &Rc<Self>, view: u64) {
        let Some(shown) = self.shown.borrow().clone() else { return };
        let Some((want, needed)) = self.canvas.lacks(&shown) else { return };
        let path = self.entry.borrow().path();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picture)] self, async move {
            let turn = picture.turn.get();
            let cancel = picture.cancel.borrow().clone();
            let part = gio::spawn_blocking(move || load::part(&path, &shown, want, needed, &cancel)).await;
            // For another view it may still be the better one, but not for another picture.
            if picture.turn.get() != turn {
                return;
            }
            if let Ok(Some((part, texture))) = part {
                picture.canvas.set_sharp(part, texture);
            }
            if picture.view.get() != view {
                picture.viewed();
            }
        }));
    }

    /// The window asks for the line at the bottom again.
    fn told(&self) {
        if let Some(frame) = self.frame() {
            frame.refresh();
        }
    }

    fn tell_details(self: &Rc<Self>) {
        if !self.info.reveals_child() {
            return;
        }
        let turn = self.turn.get();
        let entry = self.entry.borrow().clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picture)] self, async move {
            let shown = picture.shown.borrow().clone().filter(|_| !picture.loading.get());
            let told = about::ask(entry.clone(), shown).await;
            if picture.turn.get() == turn && let Some(told) = told {
                about::show(&picture.details, &picture.frame, &entry, told);
            }
        }));
    }

    /// Takes colours out of the picture until it is called again.
    fn pick(self: &Rc<Self>) {
        if let Some(picker) = self.picker.take() {
            picker.end(&self.over);
            return self.told();
        }
        let Some(shown) = self.shown.borrow().clone().filter(|_| self.editor.borrow().is_none()) else { return };
        let picker = Picker::new(&self.frame, &self.canvas, &self.over, glib::clone!(#[weak(rename_to = picture)] self, move || picture.pick()));
        picker.load(self.entry.borrow().path(), shown);
        self.picker.replace(Some(picker));
        self.canvas.grab_focus();
        self.told();
    }

    /// Beside the next one, or the one before at the end of the folder.
    fn compare(self: &Rc<Self>) {
        let (Some(frame), Some(shown)) = (self.frame(), self.shown.borrow().clone().filter(|_| !self.loading.get() && self.editor.borrow().is_none())) else { return };
        if self.stop_comparing() {
            return;
        }
        let (all, at) = frame.neighbours();
        let Some(other) = all.get(at + 1).or_else(|| all.get(at.checked_sub(1)?)).cloned() else { return frame.toast(t!("There is only one picture in this folder")) };
        let (here, turn, ready) = (self.entry.borrow().clone(), self.turn.get(), self.cached(&other));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picture)] self, async move {
            let path = other.path();
            let read = match ready {
                Some(ready) => Some(ready),
                None => gio::spawn_blocking(move || load::base(&path, &Cancel::default()).ok()).await.ok().flatten(),
            };
            let Some(read) = read else { return frame.toast(t!("These files could not be compared")) };
            if picture.turn.get() != turn {
                return;
            }
            let (widget, by) = pair::widget([(here.path(), shown), (other.path(), read)], [&here.display_name(), &other.display_name()]);
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(#[weak] picture, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
                match key {
                    gdk::Key::Escape | gdk::Key::v => _ = picture.stop_comparing(),
                    gdk::Key::Left => by(-1),
                    gdk::Key::Right => by(1),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }));
            widget.add_controller(keys);
            widget.set_focusable(true);
            picture.pages.add_child(&widget);
            picture.pages.set_visible_child(&widget);
            picture.tools.set_visible(false);
            widget.grab_focus();
            picture.beside.replace(Some(widget));
            picture.told();
        }));
    }

    /// Whether there was something to stop.
    fn stop_comparing(&self) -> bool {
        let Some(widget) = self.beside.take() else { return false };
        self.tools.set_visible(true);
        self.pages.set_visible_child(&self.body);
        self.canvas.grab_focus();
        self.pages.remove(&widget);
        self.told();
        true
    }

    fn set_ground(&self, ground: Ground) {
        settings::update(|s| s.viewer_ground = ground);
        self.canvas.queue_draw();
        if let Some(action) = self.actions.lookup_action("ground").and_downcast::<gio::SimpleAction>() {
            action.set_state(&ground.word().to_variant());
        }
    }

    fn show_strip(&self) {
        let Some(frame) = self.frame() else { return };
        let (all, at) = frame.neighbours();
        self.strip.widget.set_visible(settings::get().viewer_strip && all.len() > 1 && !frame.window.is_fullscreen());
        self.strip.set(&all, at);
    }

    // ---- what the user can do

    fn connect(self: &Rc<Self>) {
        // Local: at the window GTK's own arrow keys, which move the focus, would come first.
        let keys = gtk::ShortcutController::new();
        let add = |name: &str, key: &str, run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[weak(rename_to = picture)] self, move |_, _| run(&picture)));
            self.actions.add_action(&action);
            if !key.is_empty() {
                keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(gtk::NamedAction::new(&format!("read.{name}")))));
            }
        };
        add("fit", "f", |p| p.canvas.glide_to_fit());
        add("real", "1", |p| p.canvas.real_size());
        add("left", "<Shift>r", |p| p.turn(-1));
        add("right", "r", |p| p.turn(1));
        add("edit", "e", Self::edit);
        add("save-turned", "", Self::save_turned);
        add("copy", "<Ctrl>c", Self::copy);
        add("wallpaper", "", |p| if let Some(frame) = p.frame() {
            wallpaper::set_to(frame.window.upcast_ref(), p.entry.borrow().path());
        });
        add("info", "i", |p| {
            p.info.set_reveal_child(!p.info.reveals_child());
            p.tell_details();
        });
        add("pick", "c", Self::pick);
        add("compare", "v", Self::compare);
        add("next-ground", "b", |p| {
            let at = Ground::ALL.iter().position(|g| *g == settings::get().viewer_ground).unwrap_or(0);
            p.set_ground(Ground::ALL[(at + 1) % Ground::ALL.len()]);
        });
        add("strip", "t", |p| {
            settings::update(|s| s.viewer_strip = !s.viewer_strip);
            p.show_strip();
        });
        add("slides", "F5", |p| if p.slides.borrow().is_some() { p.stop_slides() } else { p.start_slides() });
        add("source", "", |p| if let Some(frame) = p.frame() {
            frame.show_as(text::make);
        });
        add("next", "Right|space|Page_Down", |p| p.step(1));
        add("back", "Left|BackSpace|Page_Up", |p| p.step(-1));
        add("first", "Home", |p| p.go(|_, _| 0));
        add("last", "End", |p| p.go(|_, all| all - 1));
        let ground = gio::SimpleAction::new_stateful("ground", Some(glib::VariantTy::STRING), &settings::get().viewer_ground.word().to_variant());
        ground.connect_activate(glib::clone!(#[weak(rename_to = picture)] self, move |_, word| if let Some(ground) = Ground::ALL.into_iter().find(|g| word.and_then(|w| w.str()) == Some(g.word())) {
            picture.set_ground(ground);
        }));
        self.actions.add_action(&ground);
        for (key, action) in [("Delete", "view.trash"), ("plus|equal|KP_Add", "view.zoom-in"), ("minus|KP_Subtract", "view.zoom-out"), ("0", "view.zoom-reset")] {
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(gtk::NamedAction::new(action))));
        }
        self.body.add_controller(keys);
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed(glib::clone!(#[weak(rename_to = picture)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            if key != gdk::Key::Escape || picture.picker.borrow().is_none() {
                return glib::Propagation::Proceed;
            }
            picture.pick();
            glib::Propagation::Stop
        }));
        self.body.add_controller(escape);
        ui::on_context(&self.canvas, glib::clone!(#[weak(rename_to = picture)] self, move |at| {
            let run = |action: &'static str| -> Box<dyn Fn()> {
                let canvas = picture.canvas.clone();
                Box::new(move || _ = canvas.activate_action(action, None))
            };
            type Item = (&'static str, Box<dyn Fn()>);
            let mut items: Vec<Item> = vec![(t!("Edit"), run("read.edit")), (t!("Copy picture"), run("read.copy")), (t!("Turn right"), run("read.right")), (t!("Turn left"), run("read.left"))];
            if wallpaper::known() {
                items.push((t!("Set as wallpaper"), run("read.wallpaper")));
            }
            items.extend([ui::gap(), (t!("Show in folder"), run("view.folder")), (t!("Move to trash"), run("view.trash"))]);
            ui::popup(&picture.canvas, at, items);
        }));
        if let Some(frame) = self.frame() {
            let id = frame.window.connect_fullscreened_notify(glib::clone!(#[weak(rename_to = picture)] self, move |window| {
                if !window.is_fullscreen() {
                    picture.stop_slides();
                }
                picture.show_strip();
            }));
            self.fullscreen.replace(Some(id));
        }
    }

    /// Crop, draw on it, change its light.
    fn edit(self: &Rc<Self>) {
        let (Some(frame), Some(shown)) = (self.frame(), self.shown.borrow().clone()) else { return };
        if self.editor.borrow().is_some() {
            return;
        }
        if self.picker.borrow().is_some() {
            self.pick();
        }
        self.stop_slides();
        if frame.window.is_fullscreen() {
            frame.window.set_fullscreened(false);
        }
        let editor = Editor::new(&frame, self.entry.borrow().path(), &shown, glib::clone!(#[weak(rename_to = picture)] self, move || picture.stop_editing()));
        self.pages.add_child(&editor.widget);
        self.pages.set_visible_child(&editor.widget);
        self.tools.set_visible(false);
        self.editor.replace(Some(editor.clone()));
        editor.begin();
        self.told();
    }

    fn stop_editing(&self) {
        let Some(editor) = self.editor.take() else { return };
        editor.stop();
        self.tools.set_visible(true);
        self.pages.set_visible_child(&self.body);
        self.canvas.grab_focus();
        let pages = self.pages.downgrade();
        // It fades away first.
        glib::timeout_add_local_once(Duration::from_millis(140), move || if let Some(pages) = pages.upgrade() { pages.remove(&editor.widget) });
        self.told();
    }

    fn editor(&self) -> Option<Rc<Editor>> {
        self.editor.borrow().clone()
    }

    fn step(&self, by: isize) {
        self.go(|at, all| at.saturating_add_signed(by).min(all - 1));
    }

    fn go(&self, to: impl Fn(usize, usize) -> usize) {
        let Some(frame) = self.frame() else { return };
        let (all, at) = frame.neighbours();
        if all.is_empty() {
            return;
        }
        let next = to(at, all.len());
        if next != at {
            self.onward.set(next > at);
            frame.go_to(Some(next));
        }
    }

    fn turn(&self, by: i32) {
        self.canvas.turn(by);
        if let Some(frame) = self.frame() {
            frame.make_menu();
        }
    }

    /// Writes into the file what was only turned on the screen.
    fn save_turned(self: &Rc<Self>) {
        let Some(frame) = self.frame() else { return };
        let (turns, path) = (self.canvas.turned(), self.entry.borrow().path());
        if turns == 0 {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = picture)] self, async move {
            let from = path.clone();
            let done = gio::spawn_blocking(move || {
                // Three to the right are one to the left.
                let (count, clockwise) = if turns == 3 { (1, false) } else { (turns, true) };
                (0..count).try_for_each(|_| file::turn(&from, clockwise, &Cancel::default()).map(|_| ()))
            }).await;
            match done {
                Ok(Ok(())) => frame.toast(t!("The picture is saved the way you turned it")),
                Ok(Err(e)) => frame.toast(&t!("The picture was not changed. {e}", e)),
                Err(_) => frame.toast(t!("The picture was not changed")),
            }
            if picture.entry.borrow().path() == path {
                picture.changed();
            }
        }));
    }

    fn copy(self: &Rc<Self>) {
        let Some(frame) = self.frame() else { return };
        let (path, clipboard) = (self.entry.borrow().path(), self.canvas.clipboard());
        let (base, full) = (self.canvas.base(), self.shown.borrow().as_ref().map(|s| s.full.clone()).unwrap_or_default());
        glib::spawn_future_local(async move {
            let of = path.clone();
            let whole = gio::spawn_blocking(move || load::copy(&of, &full)).await.ok().flatten();
            let Some(texture) = whole.or(base) else { return };
            // Programs for pictures take the pixels, folders take the file.
            let files = gdk::FileList::from_array(&[gio::File::for_path(&path)]);
            let both = gdk::ContentProvider::new_union(&[gdk::ContentProvider::for_value(&texture.to_value()), gdk::ContentProvider::for_value(&files.to_value())]);
            match clipboard.set_content(Some(&both)) {
                Ok(()) => frame.toast(t!("Copied the picture")),
                Err(_) => frame.toast(t!("The picture could not be copied")),
            }
        });
    }

    fn start_slides(self: &Rc<Self>) {
        let Some(frame) = self.frame() else { return };
        if frame.neighbours().0.len() < 2 {
            return frame.toast(t!("There is only one picture in this folder"));
        }
        frame.window.set_fullscreened(true);
        let id = glib::timeout_add_seconds_local(SLIDE, glib::clone!(#[weak(rename_to = picture)] self, #[upgrade_or] glib::ControlFlow::Break, move || {
            picture.go(|at, all| (at + 1) % all);
            glib::ControlFlow::Continue
        }));
        self.slides.replace(Some(id));
        frame.stay_awake(true);
    }

    fn stop_slides(&self) {
        if let Some(id) = self.slides.take() {
            id.remove();
            if let Some(frame) = self.frame() {
                frame.stay_awake(false);
            }
        }
    }
}

impl Reader for Picture {
    fn widget(&self) -> gtk::Widget {
        self.pages.clone().upcast()
    }

    fn can(&self) -> Can {
        let here = self.shown.borrow().is_some();
        let editing = self.editor.borrow().is_some();
        // On paper goes what is in the file, so not while something else is on the screen.
        Can { zoom: here && self.beside.borrow().is_none(), print: here && !editing, type_in: editing, ..Default::default() }
    }

    fn print(&self) {
        let (Some(frame), Some(shown)) = (self.frame(), self.shown.borrow().clone()) else { return };
        let (path, cancel) = (self.entry.borrow().path(), self.cancel.borrow().clone());
        glib::spawn_future_local(async move {
            let (w, h) = (f64::from(shown.size.0), f64::from(shown.size.1));
            // 300 dots an inch on A4.
            let fine = 3508.0 / w.max(h);
            let fine = if shown.how == How::Drawn { fine } else { fine.min(1.0) };
            let of = shown.clone();
            let sharp = gio::spawn_blocking(move || load::part(&path, &of, Part { x: 0.0, y: 0.0, w, h }, fine, &cancel)).await;
            let picture = sharp.ok().flatten().map_or(shown.base, |p| p.1);
            super::print::picture(&frame, &picture, shown.size, shown.how == How::Drawn);
        });
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        let button = |icon: &str, name: &str, action: &str| {
            let button = ui::icon_button(icon, name);
            button.set_action_name(Some(action));
            button
        };
        for one in [button("document-edit-symbolic", t!("Edit: crop, draw, light (E)"), "read.edit"), button("object-rotate-right-symbolic", t!("Turn right (R)"), "read.right"), button("color-select-symbolic", t!("Pick colours (C)"), "read.pick"), button("media-playback-start-symbolic", t!("Slide show (F5)"), "read.slides"), button("dialog-information-symbolic", t!("About this picture (I)"), "read.info")] {
            self.tools.append(&one);
        }
        vec![self.tools.clone().upcast()]
    }

    fn facts(&self) -> String {
        if let Some(editor) = self.editor() {
            return editor.facts();
        }
        let shown = self.shown.borrow();
        let Some(shown) = &*shown else { return String::new() };
        let zoom = (self.canvas.sharpness() * 100.0).round();
        format!("{} × {}  ·  {}  ·  {zoom} %", shown.size.0, shown.size.1, format::size(self.entry.borrow().size))
    }

    fn unsaved(&self) -> bool {
        self.editor().is_some_and(|e| e.unsaved())
    }

    fn save(&self, done: Done) {
        match self.editor() {
            Some(editor) => editor.save(done),
            None => done(true),
        }
    }

    fn save_to(&self, to: PathBuf, done: Done) -> Option<Done> {
        let Some(editor) = self.editor() else { return Some(done) };
        editor.save_to(to, done, false);
        None
    }

    fn copy_name(&self) -> Option<OsString> {
        self.editor().map(|e| e.copy_name())
    }

    fn forget(&self) {
        self.stop_editing();
    }

    fn zoom(&self, how: Zoom) {
        if let Some(editor) = self.editor() {
            return editor.zoom(how);
        }
        match how {
            Zoom::In => self.canvas.zoom_by(1.3),
            Zoom::Out => self.canvas.zoom_by(1.0 / 1.3),
            Zoom::Reset if self.canvas.is_fit() => self.canvas.real_size(),
            Zoom::Reset => self.canvas.glide_to_fit(),
        }
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        let menu = gio::Menu::new();
        menu.append(Some(t!("Edit")), Some("read.edit"));
        menu.append(Some(t!("Copy picture")), Some("read.copy"));
        if wallpaper::known() {
            menu.append(Some(t!("Set as wallpaper")), Some("read.wallpaper"));
        }
        let turn = gio::Menu::new();
        turn.append(Some(t!("Turn left")), Some("read.left"));
        turn.append(Some(t!("Turn right")), Some("read.right"));
        if self.canvas.turned() != 0 && file::can_turn(&self.entry.borrow().display_name()) {
            turn.append(Some(t!("Save it turned")), Some("read.save-turned"));
        }
        let look = gio::Menu::new();
        look.append(Some(t!("Show all of it")), Some("read.fit"));
        look.append(Some(t!("Real size")), Some("read.real"));
        look.append(Some(t!("Row of small pictures")), Some("read.strip"));
        look.append(Some(t!("Compare with the next picture")), Some("read.compare"));
        if self.shown.borrow().as_ref().is_some_and(|s| s.alpha) {
            let grounds = gio::Menu::new();
            for (ground, name) in Ground::ALL.into_iter().zip([t!("Squares"), t!("Light"), t!("Dark")]) {
                grounds.append(Some(name), Some(&format!("read.ground::{}", ground.word())));
            }
            look.append_submenu(Some(t!("Behind clear parts")), &grounds);
        }
        if self.entry.borrow().extension() == "svg" {
            look.append(Some(t!("Edit the source")), Some("read.source"));
        }
        let all = gio::Menu::new();
        for part in [&menu, &turn, &look] {
            all.append_section(None, part);
        }
        Some((all, self.actions.clone()))
    }

    fn go_on(&self, entry: &Arc<Entry>) -> bool {
        let mime = crate::icons::mime(entry);
        let Some(me) = self.me.upgrade().filter(|_| kind_of(&entry.display_name(), &mime).is_some_and(|k| k.group == Group::Pictures)) else { return false };
        self.stop_editing();
        self.stop_comparing();
        self.entry.replace(entry.clone());
        me.load();
        true
    }

    fn neighbours(&self) {
        self.show_strip();
    }

    fn changed(&self) {
        let Some(me) = self.me.upgrade() else { return };
        let path = self.entry.borrow().path();
        self.ready.borrow_mut().retain(|(e, _)| e.path() != path);
        glib::spawn_future_local(async move {
            let of = path.clone();
            // Its size and date are new, and with them its small picture.
            if let Ok(Some(new)) = gio::spawn_blocking(move || obsidra_core::list::entry_for(&of)).await
                && me.entry.borrow().path() == path
            {
                let new = Arc::new(new);
                me.strip.renew(&new);
                me.entry.replace(new);
                me.load();
            }
        });
    }

    fn leave(&self) {
        self.stop_editing();
        self.cancel.borrow().cancel();
        self.reading.borrow().iter().for_each(|(_, c)| c.cancel());
        self.turn.set(self.turn.get() + 1);
        self.view.set(self.view.get() + 1);
        self.stop_slides();
        self.strip.leave();
        if let (Some(id), Some(frame)) = (self.fullscreen.take(), self.frame()) {
            frame.window.disconnect(id);
        }
    }
}
