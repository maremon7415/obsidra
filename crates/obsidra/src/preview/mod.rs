//! Looking at files without opening them: the quick look over the window, and the pane at its side.

mod card;
pub mod compare;
pub mod font;
mod pages;
mod read;
mod sum;
pub mod text;

use obsidra_core::{t, tn};
use crate::icons::{self, Icon};
use crate::pages::layout::Fit;
use crate::pages::view::Sheets;
use crate::places;
use crate::settings;
use crate::ui;
use crate::viewer::media::engine;
use crate::viewer::{kinds, office};
use crate::viewer::picture::{Canvas, animate, load};
use crate::window::{PaneExt, Window};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::meta::{self, Medium, Need};
use obsidra_core::{Cancel, Entry, Location, format, subtitles, usage};
use card::Room;
pub use card::Sheet;
use read::Shown;
use sum::Sum;
use std::cell::{Cell, OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Goes on by so many pages or differences.
pub type Turn = Rc<dyn Fn(i32)>;
type Rows = Vec<(&'static str, String)>;
type Told = Box<dyn Fn(bool)>;
type Asked = Box<dyn Fn(Room)>;

/// Shows any one file. Both previews use it.
pub struct Viewer {
    pub widget: gtk::Box,
    stage: gtk::Stack,
    /// Hidden where the facts are told another way.
    pub facts: gtk::Label,
    /// Camera and place of a photo; folded away until asked for in the quick look.
    details: gtk::Grid,
    fold: gtk::Revealer,
    /// What the file itself says, and what there is to say about any file.
    told: RefCell<[Rows; 2]>,
    /// Told whether these facts are all there is to see.
    on_details: RefCell<Option<Told>>,
    /// Told how much room the contents would like.
    on_room: RefCell<Option<Asked>>,
    /// Goes on to the next page or the next difference.
    turn: RefCell<Option<Turn>>,
    pages: RefCell<Option<Sheets>>,
    now: RefCell<Option<Arc<Entry>>>,
    work: RefCell<Cancel>,
    playing: RefCell<Option<gtk::MediaStream>>,
    /// When a file was last asked for.
    before: Cell<Option<Instant>>,
    /// Only the big one starts playing by itself.
    autoplay: bool,
}

impl Viewer {
    pub fn new(autoplay: bool) -> Rc<Self> {
        let viewer = Rc::new(Viewer {
            details: gtk::Grid::builder().column_spacing(16).row_spacing(5).css_classes(["details"]).build(),
            fold: gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideUp).transition_duration(180).reveal_child(!autoplay).visible(false).build(),
            told: RefCell::default(),
            on_details: RefCell::default(),
            before: Cell::default(),
            on_room: RefCell::default(),
            turn: RefCell::default(),
            pages: RefCell::default(),
            widget: gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).vexpand(true).css_classes(["viewer"]).build(),
            stage: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).hexpand(true).vexpand(true).build(),
            facts: gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).css_classes(["soft", "caption", "facts"]).build(),
            now: RefCell::default(),
            work: RefCell::default(),
            playing: RefCell::default(),
            autoplay,
        });
        viewer.widget.append(&viewer.stage);
        viewer.stage.connect_transition_running_notify(glib::clone!(#[weak] viewer, move |stage| if !stage.is_transition_running() { viewer.clear(1) }));
        viewer.fold.set_child(Some(&viewer.details));
        viewer.widget.append(&viewer.fold);
        viewer.widget.append(&viewer.facts);
        // Code colours belong to one theme.
        adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak] viewer, move |_| {
            viewer.again();
        }));
        viewer
    }

    fn put(&self, child: &impl IsA<gtk::Widget>) {
        self.stage.add_child(child);
        self.stage.set_visible_child(child);
        // The one before stays until the crossfade is over.
        self.clear(if self.stage.is_transition_running() { 2 } else { 1 });
    }

    /// Lets go of all but the last `keep`: a photo takes tens of megabytes.
    fn clear(&self, keep: usize) {
        let mut all: Vec<gtk::Widget> = std::iter::successors(self.stage.first_child(), |w| w.next_sibling()).collect();
        all.truncate(all.len().saturating_sub(keep));
        all.iter().for_each(|w| self.stage.remove(w));
    }

    fn message(&self, icon: Option<Icon>, text: &str) {
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).valign(gtk::Align::Center).halign(gtk::Align::Center).css_classes(["nothing"]).build();
        if let Some(icon) = icon {
            column.append(&icons::image(icon, 96));
        }
        column.append(&gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).max_width_chars(42).css_classes(["soft"]).build());
        self.put(&column);
    }

    fn stop(&self) {
        self.work.replace(Cancel::default()).cancel();
        self.turn.take();
        // Its widget stays for a moment, but the processes behind it need not.
        if let Some(pages) = self.pages.take() {
            pages.stop();
        }
        self.told.take();
        self.tell();
        if let Some(media) = self.playing.take() {
            engine::close(&media, None);
        }
    }

    fn tell(&self) {
        while let Some(old) = self.details.first_child() {
            self.details.remove(&old);
        }
        let told = self.told.borrow();
        for (row, (name, value)) in told.iter().flatten().enumerate() {
            self.details.attach(&gtk::Label::builder().label(*name).xalign(0.0).yalign(0.0).css_classes(["soft"]).build(), 0, row as i32, 1, 1);
            self.details.attach(&gtk::Label::builder().label(value).tooltip_text(value).xalign(0.0).hexpand(true).selectable(true).ellipsize(pango::EllipsizeMode::End).build(), 1, row as i32, 1, 1);
        }
        self.fold.set_visible(told.iter().any(|t| !t.is_empty()));
    }

    /// Shows how two files differ.
    pub fn compare(self: &Rc<Self>, a: Arc<Entry>, b: Arc<Entry>, names: [String; 2]) {
        self.now.take();
        self.stop();
        self.facts.set_label("");
        self.ask_room(Room::TWO);
        self.only_facts(false);
        let cancel = self.work.borrow().clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = viewer)] self, async move {
            let stop = cancel.clone();
            let read = gio::spawn_blocking(move || compare::compare(&a, &b, &stop)).await;
            if cancel.is_cancelled() {
                return;
            }
            let Ok((both, facts)) = read else { return viewer.message(None, t!("These files could not be compared")) };
            let (widget, turn) = compare::widget(both, [&names[0], &names[1]]);
            viewer.put(&widget);
            viewer.turn.replace(turn);
            viewer.facts.set_label(&facts.join("  \u{b7}  "));
        }));
    }

    /// Whether there was something to turn.
    pub fn turn(&self, by: i32) -> bool {
        let turn = self.turn.borrow().clone();
        turn.inspect(|t| t(by)).is_some()
    }

    /// The same file once more, after something about it changed.
    pub fn again(self: &Rc<Self>) {
        let now = self.now.take();
        self.show(now);
    }

    /// Shows a file, or clears the stage. Holding an arrow key only loads where it stops.
    pub fn show(self: &Rc<Self>, entry: Option<Arc<Entry>>) {
        if *self.now.borrow() == entry {
            return;
        }
        self.now.replace(entry.clone());
        self.stop();
        let Some(entry) = entry else {
            self.facts.set_label("");
            self.put(&adw::Bin::new());
            return;
        };
        let cancel = self.work.borrow().clone();
        let dark = adw::StyleManager::default().is_dark();
        let hurried = self.before.replace(Some(Instant::now())).is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = viewer)] self, async move {
            // The first one has nothing to wait for.
            if hurried {
                glib::timeout_future(Duration::from_millis(70)).await;
                if cancel.is_cancelled() {
                    return;
                }
            }
            let (send, receive) = async_channel::unbounded();
            let (work, stop) = (entry.clone(), cancel.clone());
            let facts = gio::spawn_blocking(move || read::read(&work, dark, &stop, &|shown| _ = send.send_blocking(shown)));
            while let Ok(shown) = receive.recv().await {
                if cancel.is_cancelled() {
                    return;
                }
                viewer.draw(shown, &entry);
            }
            match facts.await {
                _ if cancel.is_cancelled() => {}
                Ok(facts) => {
                    viewer.facts.set_label(&facts.join("  \u{b7}  "));
                    if viewer.autoplay && entry.is_dir() && !entry.broken {
                        viewer.weigh(&entry, facts, cancel).await;
                    }
                }
                Err(_) => viewer.message(None, t!("This file could not be shown")),
            }
        }));
    }

    /// What a folder holds in all is counted while its names are looked at.
    async fn weigh(&self, entry: &Entry, mut facts: Vec<String>, cancel: Cancel) {
        let (path, stop) = (entry.path(), cancel.clone());
        let size = gio::spawn_blocking(move || {
            let size = std::sync::Mutex::new(None);
            let _ = usage::folder_sizes(&path, std::slice::from_ref(&path), &stop, &|_, bytes| *size.lock().unwrap() = Some(bytes));
            size.into_inner().unwrap()
        });
        if let Ok(Some(size)) = size.await && !cancel.is_cancelled() {
            facts.insert(facts.len().min(2), format::size(size));
            self.facts.set_label(&facts.join("  \u{b7}  "));
            if let Some(line) = self.told.borrow_mut()[1].iter_mut().find(|(what, _)| *what == t!("Type")) {
                *line = (line.0, format!("{}  \u{b7}  {}", line.1, crate::transfers::exact_size(size)));
            }
            self.tell();
        }
    }

    fn only_facts(&self, only: bool) {
        if let Some(told) = &*self.on_details.borrow() {
            told(only);
        }
    }

    fn ask_room(&self, room: Room) {
        if let Some(ask) = &*self.on_room.borrow() {
            ask(room);
        }
    }

    fn draw(self: &Rc<Self>, shown: Shown, entry: &Arc<Entry>) {
        let room = match &shown {
            Shown::Own(_) if icons::of(entry) == Icon::Palette => Some(Room::palette(entry.size)),
            _ => Room::of(&shown, self.widget.scale_factor()),
        };
        if let Some(room) = room {
            self.ask_room(room);
        }
        if !matches!(shown, Shown::Details(_) | Shown::About(_)) {
            self.only_facts(matches!(shown, Shown::Nothing(_) | Shown::Refused(_) | Shown::Missing(_)));
        }
        let scroll = |child: &gtk::Widget| gtk::ScrolledWindow::builder().child(child).vexpand(true).hexpand(true).build();
        match shown {
            Shown::Picture(loaded) => {
                let canvas = Canvas::new();
                canvas.update_property(&[gtk::accessible::Property::Label(&entry.display_name())]);
                canvas.show(loaded.base, loaded.size, loaded.alpha, loaded.how == load::How::Drawn);
                self.put(&canvas);
                animate(&canvas, entry, || true);
            }
            Shown::Refused(why) => self.message(Some(icons::of(entry)), &why),
            Shown::Text(styled) => self.put(&scroll(text::view(styled).upcast_ref())),
            Shown::Pages { book, sizes, whole } => {
                // At the side a whole page would be too small to read.
                let (widget, turn, view) = pages::widget(book, sizes, if whole && self.autoplay { Fit::Page } else { Fit::Auto });
                self.put(&widget);
                self.turn.replace(Some(turn));
                self.pages.replace(Some(view));
            }
            Shown::Missing(what) => self.message(Some(icons::of(entry)), &what),
            Shown::Office => {
                let (widget, turn) = office::glance(&entry.path());
                self.put(&widget);
                self.turn.replace(Some(turn));
            }
            Shown::Own(mime) => if let Some((widget, turn)) = kinds::glance(&entry.display_name(), &mime, entry.path()) {
                self.put(&widget);
                self.turn.replace(Some(turn));
            },
            Shown::Details(details) => {
                self.told.borrow_mut()[0] = details;
                self.tell();
            }
            // At the side there is a place for that already.
            Shown::About(about) => if self.autoplay {
                self.told.borrow_mut()[1] = about;
                self.tell();
            },
            Shown::Names { rows, total } => {
                let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(7).css_classes(["names"]).build();
                for (name, dir) in &rows {
                    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                    line.append(&icons::image(if *dir { Icon::Folder(None) } else { icons::named(name) }, 20));
                    line.append(&gtk::Label::builder().label(name).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build());
                    list.append(&line);
                }
                if total > rows.len() {
                    list.append(&gtk::Label::builder().label(tn!("and {n} more", "and {n} more", n = total - rows.len())).xalign(0.0).css_classes(["soft"]).build());
                }
                if total == 0 { self.message(None, t!("Nothing in here")) } else { self.put(&scroll(list.upcast_ref())) }
            }
            Shown::Media { video, cover, song, said } => self.media(entry, video, cover, song, said),
            Shown::Font(sample) => self.put(&scroll(sample.widget().upcast_ref())),
            Shown::Nothing(why) => self.message(Some(icons::of(entry)), why),
        }
    }

    fn media(self: &Rc<Self>, entry: &Entry, video: bool, cover: Option<gdk::Texture>, song: [Option<String>; 3], said: Vec<(String, Vec<subtitles::Line>)>) {
        // A film's widget tells it itself where it is seen.
        let media = engine::open(&entry.path(), None, 0);
        let show = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).vexpand(true).build();
        if video {
            engine::wait_with(&media, crate::thumbs::at_hand(entry));
            if self.autoplay {
                // Before GTK does it, which shows the sign for a film that stands until then.
                media.play();
            }
            let film = gtk::Video::builder().media_stream(&media).autoplay(self.autoplay).hexpand(true).vexpand(true).build();
            let film = if said.is_empty() { film.upcast::<gtk::Widget>() } else { with_subtitles(&film, &media, said) };
            if self.autoplay {
                show.append(&film);
            } else {
                // The pane is tall: without this there would be more black than film.
                let shape = gtk::AspectFrame::builder().ratio(16.0 / 9.0).obey_child(false).vexpand(true).child(&film).build();
                let fit = glib::clone!(#[weak] shape, move |m: &gtk::MediaStream| if m.intrinsic_width() > 0 && m.intrinsic_height() > 0 {
                    shape.set_ratio(m.intrinsic_width() as f32 / m.intrinsic_height() as f32);
                });
                fit(&media);
                media.connect_invalidate_size(fit);
                show.append(&shape);
            }
        } else if self.autoplay {
            show.append(&small_song(entry, cover, song));
            show.append(&gtk::MediaControls::builder().media_stream(&media).margin_start(14).margin_end(14).margin_bottom(8).build());
            media.play();
        } else {
            match cover {
                Some(cover) => show.append(&adw::Clamp::builder().maximum_size(420).vexpand(true).css_classes(["album"]).child(&gtk::Picture::builder().paintable(&cover).valign(gtk::Align::Center).css_classes(["page"]).build()).build()),
                None => {
                    let icon = icons::image(Icon::Audio, 128);
                    icon.set_vexpand(true);
                    show.append(&icon);
                },
            }
            show.append(&gtk::MediaControls::builder().media_stream(&media).margin_start(18).margin_end(18).margin_bottom(12).build());
        }
        self.put(&show);
        if video && self.autoplay {
            media.connect_invalidate_size(glib::clone!(#[weak(rename_to = viewer)] self, move |m| if m.intrinsic_width() > 0 {
                viewer.ask_room(Room::film((m.intrinsic_width(), m.intrinsic_height())));
            }));
        }
        let failed = glib::clone!(#[weak] show, move |m: &gtk::MediaStream| if m.error().is_some() {
            while let Some(child) = show.first_child() {
                show.remove(&child);
            }
            let what = if video { t!("This video can't be played here.") } else { t!("This sound can't be played here.") };
            show.append(&gtk::Label::builder()
                .label(t!("{what} The part that reads it may be missing; it comes with the package {package}.", what, package = crate::viewer::media::packages()))
                .wrap(true).justify(gtk::Justification::Center).max_width_chars(40).vexpand(true).css_classes(["soft", "nothing"]).build());
        });
        failed(&media);
        media.connect_error_notify(failed);
        self.playing.replace(Some(media));
    }
}

/// Cover, title and artist side by side.
fn small_song(entry: &Entry, cover: Option<gdk::Texture>, [title, artist, album]: [Option<String>; 3]) -> gtk::Box {
    let line = |text: &str, class: &str| gtk::Label::builder().label(text).tooltip_text(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes([class]).build();
    let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).valign(gtk::Align::Center).hexpand(true).build();
    words.append(&line(&title.unwrap_or_else(|| Path::new(&entry.name).file_stem().unwrap_or_default().to_string_lossy().into_owned()), "title-3"));
    for more in [artist, album].into_iter().flatten() {
        words.append(&line(&more, "soft"));
    }
    let row = gtk::Box::builder().spacing(16).vexpand(true).css_classes(["small-song"]).build();
    match cover {
        Some(cover) => {
            let picture = gtk::Picture::builder().paintable(&cover).content_fit(gtk::ContentFit::Cover).css_classes(["page"]).overflow(gtk::Overflow::Hidden).build();
            // A picture asks for all of its own size.
            row.append(&adw::Clamp::builder().maximum_size(96).height_request(96).valign(gtk::Align::Center).child(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::External).vscrollbar_policy(gtk::PolicyType::External).width_request(96).height_request(96).child(&picture).build()).build());
        }
        None => row.append(&icons::image(Icon::Audio, 96)),
    }
    row.append(&words);
    row
}

/// Lays the lines from subtitle files over the film, and a way to choose between them.
fn with_subtitles(film: &gtk::Video, media: &gtk::MediaStream, said: Vec<(String, Vec<subtitles::Line>)>) -> gtk::Widget {
    let line = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).halign(gtk::Align::Center).valign(gtk::Align::End).can_target(false).visible(false).css_classes(["film-line"]).build();
    let names: Vec<String> = std::iter::once(t!("No subtitles").to_owned()).chain(said.iter().map(|(n, _)| if n.is_empty() { t!("Subtitles").into() } else { n.clone() })).collect();
    let choice = gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
    choice.set_selected(1);
    choice.set_halign(gtk::Align::End);
    choice.set_valign(gtk::Align::Start);
    choice.add_css_class("film-lines");
    choice.update_property(&[gtk::accessible::Property::Label(t!("Subtitles"))]);
    let now = glib::clone!(#[weak] line, #[weak] choice, #[weak] media, move || {
        let lines = (choice.selected() as usize).checked_sub(1).and_then(|i| said.get(i));
        let text = lines.and_then(|(_, l)| subtitles::at(l, media.timestamp() / 1000));
        line.set_visible(text.is_some());
        if let Some(text) = text && line.text() != text {
            line.set_label(text);
        }
    });
    media.connect_timestamp_notify(glib::clone!(#[strong] now, move |_| now()));
    choice.connect_selected_notify(move |_| now());
    let over = gtk::Overlay::builder().child(film).build();
    over.add_overlay(&line);
    over.add_overlay(&choice);
    over.upcast()
}

/// Whether there is more to see than text or bytes.
pub fn knows(name: &str, mime: &str) -> bool {
    read::knows(name, mime)
}

// ---- quick look

pub struct Quick {
    window: glib::WeakRef<Window>,
    pub widget: Sheet,
    viewer: Rc<Viewer>,
    icon: adw::Bin,
    name: gtk::Label,
    count: gtk::Label,
    before: gtk::Button,
    after: gtk::Button,
    open_button: gtk::Button,
    details: gtk::ToggleButton,
    /// Whether the user wants to see the facts, also below what shows more than them.
    wants_details: Cell<bool>,
    /// Two files are being compared.
    two: Cell<bool>,
    motion: OnceCell<adw::TimedAnimation>,
    open: Cell<bool>,
}

impl Quick {
    pub fn new(window: &Window) -> Rc<Self> {
        let viewer = Viewer::new(true);
        let head = gtk::Box::builder().spacing(6).css_classes(["quick-head"]).build();
        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).overflow(gtk::Overflow::Hidden).css_classes(["quick"]).build();
        card.append(&head);
        card.append(&viewer.widget);
        let sheet = Sheet::new(&card, vec![head.clone().upcast(), viewer.fold.clone().upcast(), viewer.facts.clone().upcast()]);
        sheet.update_property(&[gtk::accessible::Property::Label(t!("Quick look"))]);
        viewer.on_room.replace(Some(Box::new(glib::clone!(#[weak] sheet, move |room| sheet.ask(room)))));
        let details = gtk::ToggleButton::builder().icon_name("document-properties-symbolic").tooltip_text(t!("Details (I)")).css_classes(["flat"]).build();
        details.update_property(&[gtk::accessible::Property::Label(t!("Details"))]);
        details.bind_property("active", &viewer.fold, "reveal-child").sync_create().build();
        let quick = Rc::new(Quick {
            window: window.downgrade(),
            widget: sheet,
            viewer,
            icon: adw::Bin::new(),
            details,
            wants_details: Cell::default(),
            name: gtk::Label::builder().ellipsize(pango::EllipsizeMode::Middle).xalign(0.0).hexpand(true).css_classes(["heading"]).build(),
            count: gtk::Label::builder().css_classes(["soft"]).build(),
            before: ui::icon_button("go-previous-symbolic", t!("Previous file")),
            after: ui::icon_button("go-next-symbolic", t!("Next file")),
            open_button: ui::icon_button("document-open-symbolic", t!("Open")),
            two: Cell::default(),
            motion: OnceCell::new(),
            open: Cell::default(),
        });
        head.append(&quick.icon);
        head.append(&quick.name);
        head.append(&quick.count);
        for (button, by) in [(&quick.before, -1), (&quick.after, 1)] {
            button.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.step(by)));
            head.append(button);
        }
        quick.details.connect_clicked(glib::clone!(#[weak] quick, move |b| quick.wants_details.set(b.is_active())));
        quick.viewer.on_details.replace(Some(Box::new(glib::clone!(#[weak] quick, move |only| quick.details.set_active(only || quick.wants_details.get())))));
        head.append(&quick.details);
        quick.open_button.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.launch()));
        head.append(&quick.open_button);
        let close = ui::icon_button("window-close-symbolic", t!("Close"));
        close.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.close()));
        head.append(&close);

        let motion = adw::TimedAnimation::builder()
            .widget(&quick.widget)
            .duration(220)
            .easing(adw::Easing::EaseOutCubic)
            .target(&adw::CallbackAnimationTarget::new(glib::clone!(#[weak(rename_to = sheet)] quick.widget, move |v| sheet.set_open(v))))
            .build();
        motion.connect_done(glib::clone!(#[weak] quick, move |_| if !quick.open.get() { quick.widget.set_visible(false) }));
        let _ = quick.motion.set(motion);

        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(#[weak] quick, move |_, _, x, y| if !quick.widget.holds(x, y) {
            quick.close();
        }));
        quick.widget.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak] quick, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            match ui::ahead(&quick.widget, key) {
                gdk::Key::c if mods.contains(gdk::ModifierType::CONTROL_MASK) => match &*quick.viewer.pages.borrow() {
                    Some(pages) if pages.has_picked() => pages.copy(&pages.clipboard()),
                    _ => return glib::Propagation::Proceed,
                },
                gdk::Key::Escape | gdk::Key::space => quick.close(),
                gdk::Key::Page_Up if quick.viewer.turn(-1) => {}
                gdk::Key::Page_Down if quick.viewer.turn(1) => {}
                gdk::Key::i if quick.details.is_visible() => quick.details.emit_clicked(),
                gdk::Key::Left | gdk::Key::Up => quick.step(-1),
                gdk::Key::Right | gdk::Key::Down => quick.step(1),
                gdk::Key::Return | gdk::Key::KP_Enter => quick.launch(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        quick.widget.add_controller(keys);
        quick
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    pub fn toggle(&self) {
        if self.is_open() {
            return self.close();
        }
        let Some(window) = self.window.upgrade() else { return };
        let picked = window.pane().selected();
        let Some(first) = picked.first() else { return };
        self.widget.ask(Room::guess(first, self.widget.scale_factor()));
        self.fly(&window);
        self.show(first.clone());
    }

    /// Shows how the two selected files differ.
    pub fn compare(&self) {
        let Some(window) = self.window.upgrade() else { return };
        let picked = window.pane().selected();
        let [a, b] = &picked[..] else { return };
        self.head(true);
        self.name.set_label(&t!("{one} and {other}", one = a.display_name(), other = b.display_name()));
        self.count.set_label("");
        self.viewer.compare(a.clone(), b.clone(), [a.display_name().into_owned(), b.display_name().into_owned()]);
        if !self.is_open() {
            self.fly(&window);
        }
    }

    /// The buttons mean something else for two files.
    fn head(&self, two: bool) {
        self.two.set(two);
        self.open_button.set_visible(!two);
        self.details.set_visible(!two);
        self.icon.set_visible(!two);
        for (button, one, both) in [(&self.before, t!("Previous file"), t!("Previous difference")), (&self.after, t!("Next file"), t!("Next difference"))] {
            let name = if two { both } else { one };
            button.set_tooltip_text(Some(name));
            button.update_property(&[gtk::accessible::Property::Label(name)]);
        }
    }

    fn fly(&self, window: &Window) {
        // The focused row is the one the pointer or the arrows chose.
        let row = gtk::prelude::GtkWindowExt::focus(window).filter(|w| w.height() < 400).and_then(|w| w.compute_bounds(window));
        self.widget.come_from(row);
        self.open.set(true);
        self.widget.set_visible(true);
        self.widget.grab_focus();
        self.run(1.0);
    }

    pub fn close(&self) {
        if !self.open.replace(false) {
            return;
        }
        self.viewer.show(None);
        self.run(0.0);
        if let Some(window) = self.window.upgrade() {
            window.pane().focus_list();
        }
    }

    fn run(&self, to: f64) {
        let motion = self.motion.get().unwrap();
        // Starts from wherever it is, so closing halfway through opening doesn't jump.
        motion.set_value_from(self.widget.open());
        motion.set_value_to(to);
        motion.set_duration(if to > 0.5 { 220 } else { 150 });
        motion.play();
    }

    fn show(&self, entry: Arc<Entry>) {
        self.head(false);
        self.name.set_label(&entry.display_name());
        self.name.set_tooltip_text(Some(&entry.display_name()));
        self.icon.set_child(Some(&icons::image(icons::of(&entry), 20)));
        self.viewer.show(Some(entry));
        if let Some((at, all)) = self.position() {
            self.count.set_label(&t!("{now} of {all}", now = at + 1, all = all.len()));
        }
    }

    fn position(&self) -> Option<(usize, Vec<Arc<Entry>>)> {
        let all = self.window.upgrade()?.pane().shown();
        let now = self.viewer.now.borrow().clone()?;
        Some((all.iter().position(|e| *e == now)?, all))
    }

    fn step(&self, by: isize) {
        if self.two.get() {
            self.viewer.turn(by as i32);
            return;
        }
        let (Some((at, all)), Some(window)) = (self.position(), self.window.upgrade()) else { return };
        if let Some(next) = at.checked_add_signed(by).filter(|n| *n < all.len()) {
            window.pane().select_rows(&[next as u32]);
            self.show(all[next].clone());
        }
    }

    fn launch(&self) {
        if self.two.get() {
            return;
        }
        let (Some(window), Some(entry)) = (self.window.upgrade(), self.viewer.now.borrow().clone()) else { return };
        self.close();
        if entry.is_dir() { window.go(&Location::Path(entry.path())) } else { open_file(&window, &entry.path()) }
    }

    /// The selection changed behind the sheet.
    pub fn follow(&self, picked: &[Arc<Entry>]) {
        if self.is_open() && let [one] = picked && self.viewer.now.borrow().as_ref() != Some(one) {
            self.show(one.clone());
        }
    }
}

pub fn open_file(window: &Window, path: &Path) {
    if let Some(chooser) = window.chooser() {
        return chooser.take(window, vec![path.into()]);
    }
    let path = path.to_owned();
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let file = path.clone();
        match gio::spawn_blocking(move || obsidra_core::list::entry_for(&file)).await.ok().flatten() {
            Some(entry) => crate::pane::open_files(window, vec![Arc::new(entry)]).await,
            None => window.toast(&t!("“{name}” is no longer there", name = path.file_name().unwrap_or_default().to_string_lossy())),
        }
    }));
}

// ---- the pane at the side

pub struct SidePreview {
    window: glib::WeakRef<Window>,
    pub widget: gtk::Revealer,
    viewer: Rc<Viewer>,
    name: gtk::Label,
    place: gtk::Label,
    foot: gtk::Box,
    /// The folder or the files that were summed up last, and how often something was asked for.
    summed: RefCell<Option<(String, bool, Sum)>>,
    asked: Cell<u64>,
}

impl SidePreview {
    pub fn new(window: &Window) -> Rc<Self> {
        let label = |class: &str| gtk::Label::builder().wrap(true).wrap_mode(pango::WrapMode::WordChar).lines(3).ellipsize(pango::EllipsizeMode::Middle).xalign(0.0).css_classes([class]).build();
        let side = Rc::new(SidePreview {
            window: window.downgrade(),
            widget: gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideLeft).transition_duration(220).build(),
            viewer: Viewer::new(false),
            name: label("heading"),
            place: label("soft"),
            foot: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).css_classes(["side-foot"]).build(),
            summed: RefCell::default(),
            asked: Cell::default(),
        });
        side.foot.append(&side.name);
        side.foot.append(&side.place);
        let slab = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(300).overflow(gtk::Overflow::Hidden).css_classes(["slab", "side-preview"]).build();
        slab.append(&side.viewer.widget);
        slab.append(&side.foot);
        // A film or a long line of facts asks for its own width, which would push the list aside.
        side.widget.set_child(Some(&adw::Clamp::builder().maximum_size(300).tightening_threshold(300).child(&slab).build()));
        side.widget.set_hexpand(false);
        side.widget.set_hexpand_set(true);
        settings::on_change(glib::clone!(#[weak] side, #[upgrade_or] false, move |_| {
            let Some(window) = side.window.upgrade() else { return false };
            window.show_side(true);
            true
        }));
        side.show(settings::get().show_preview, false);
        side
    }

    /// Slides in or out when people ask for it, and is simply there or not when they go to another place.
    pub fn show(self: &Rc<Self>, on: bool, sliding: bool) {
        if on == self.widget.reveals_child() {
            return;
        }
        self.widget.set_transition_duration(if sliding { 220 } else { 0 });
        self.widget.set_reveal_child(on);
        match self.window.upgrade().and_then(|w| w.try_pane()).filter(|_| on) {
            Some(pane) => self.follow(&pane.selected()),
            None => {
                self.summed.take();
                self.viewer.show(None);
            }
        }
    }

    pub fn follow(self: &Rc<Self>, picked: &[Arc<Entry>]) {
        if !self.widget.reveals_child() {
            return;
        }
        self.asked.set(self.asked.get() + 1);
        self.foot.set_visible(picked.len() == 1);
        match picked {
            [one] => {
                self.summed.take();
                self.name.set_label(&one.display_name());
                self.place.set_label(&places::short(&one.dir));
                self.viewer.show(Some(one.clone()));
            }
            _ => {
                self.viewer.show(None);
                self.sum_up(picked.to_vec());
            }
        }
    }

    /// Says what was chosen comes to, or what the folder holds when nothing was.
    fn sum_up(self: &Rc<Self>, picked: Vec<Arc<Entry>>) {
        let asked = self.asked.get();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = side)] self, async move {
            // A rubber band changes the choice with every step of the pointer.
            glib::timeout_future(Duration::from_millis(90)).await;
            let Some(pane) = side.window.upgrade().and_then(|w| w.try_pane()).filter(|_| side.asked.get() == asked) else { return };
            let (name, folder) = (pane.location().title(), picked.is_empty());
            let all = if folder { pane.shown() } else { picked };
            let Ok(sum) = gio::spawn_blocking(move || Sum::of(&all)).await else { return };
            let now = Some((name, folder, sum));
            if side.asked.get() != asked || *side.summed.borrow() == now {
                return;
            }
            // A folder that is being filled changes all the time: its numbers change in place.
            let same = matches!((&*side.summed.borrow(), &now), (Some(a), Some(b)) if a.0 == b.0 && a.1 == b.1);
            side.viewer.stage.set_transition_type(if same { gtk::StackTransitionType::None } else { gtk::StackTransitionType::Crossfade });
            match &now {
                Some((name, folder, sum)) if sum.items() > 0 => side.viewer.put(&sum::page(sum, name, *folder)),
                _ => side.viewer.message(None, t!("Select a file to see it here")),
            }
            side.viewer.stage.set_transition_type(gtk::StackTransitionType::Crossfade);
            side.summed.replace(now);
        }));
    }
}
