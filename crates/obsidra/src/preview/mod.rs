//! Looking at files without opening them: the quick look over the window, and the pane at its side.

pub mod compare;
pub mod font;
mod pages;
mod picture;
mod read;
mod table;
pub mod text;
mod words;

use crate::pages::layout::Fit;
use crate::pages::view::Sheets;
use crate::places;
use crate::settings;
use crate::ui;
use crate::window::{PaneExt, Window};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::{Cancel, Entry, Location, format, subtitles};
use picture::Picture;
use read::Shown;
use std::cell::{Cell, OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Goes on by so many pages or differences.
pub type Turn = Rc<dyn Fn(i32)>;
type Told = Box<dyn Fn(bool)>;

/// Shows any one file. Both previews use it.
pub struct Viewer {
    pub widget: gtk::Box,
    stage: gtk::Stack,
    /// Hidden where the facts are told another way.
    pub facts: gtk::Label,
    /// Camera and place of a photo; folded away until asked for in the quick look.
    details: gtk::Grid,
    fold: gtk::Revealer,
    /// Told whether there are details.
    on_details: RefCell<Option<Told>>,
    /// Goes on to the next page or the next difference.
    turn: RefCell<Option<Turn>>,
    pages: RefCell<Option<Sheets>>,
    now: RefCell<Option<Arc<Entry>>>,
    work: RefCell<Cancel>,
    playing: RefCell<Option<gtk::MediaFile>>,
    /// Only the big one starts playing by itself.
    autoplay: bool,
}

impl Viewer {
    pub fn new(autoplay: bool) -> Rc<Self> {
        let viewer = Rc::new(Viewer {
            details: gtk::Grid::builder().column_spacing(16).row_spacing(5).css_classes(["details"]).build(),
            fold: gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideUp).transition_duration(180).reveal_child(!autoplay).visible(false).build(),
            on_details: RefCell::default(),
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
        let mut old = self.stage.first_child();
        let mut all = vec![];
        while let Some(w) = old {
            old = w.next_sibling();
            all.push(w);
        }
        all.truncate(all.len().saturating_sub(2));
        all.iter().for_each(|w| self.stage.remove(w));
    }

    fn message(&self, icon: Option<&gio::Icon>, text: &str) {
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).valign(gtk::Align::Center).halign(gtk::Align::Center).css_classes(["nothing"]).build();
        if let Some(icon) = icon {
            column.append(&gtk::Image::builder().gicon(icon).pixel_size(64).css_classes(["soft"]).build());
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
        self.tell(&[]);
        if let Some(media) = self.playing.take() {
            media.pause();
            media.clear();
        }
    }

    fn tell(&self, details: &[(&str, String)]) {
        while let Some(old) = self.details.first_child() {
            self.details.remove(&old);
        }
        for (row, (name, value)) in details.iter().enumerate() {
            self.details.attach(&gtk::Label::builder().label(*name).xalign(0.0).yalign(0.0).css_classes(["soft"]).build(), 0, row as i32, 1, 1);
            self.details.attach(&gtk::Label::builder().label(value).tooltip_text(value).xalign(0.0).hexpand(true).selectable(true).ellipsize(pango::EllipsizeMode::End).build(), 1, row as i32, 1, 1);
        }
        self.fold.set_visible(!details.is_empty());
        if let Some(told) = &*self.on_details.borrow() {
            told(!details.is_empty());
        }
    }

    /// Shows how two files differ.
    fn compare(self: &Rc<Self>, a: Arc<Entry>, b: Arc<Entry>) {
        self.now.take();
        self.stop();
        self.facts.set_label("");
        let cancel = self.work.borrow().clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = viewer)] self, async move {
            let names = [a.display_name().into_owned(), b.display_name().into_owned()];
            let stop = cancel.clone();
            let read = gio::spawn_blocking(move || compare::compare(&a, &b, &stop)).await;
            if cancel.is_cancelled() {
                return;
            }
            let Ok((both, facts)) = read else { return viewer.message(None, "These files could not be compared") };
            let (widget, turn) = compare::widget(both, [&names[0], &names[1]]);
            viewer.put(&widget);
            viewer.turn.replace(turn);
            viewer.facts.set_label(&facts.join("  \u{b7}  "));
        }));
    }

    /// Whether there was something to turn.
    fn turn(&self, by: i32) -> bool {
        let turn = self.turn.borrow().clone();
        turn.inspect(|t| t(by)).is_some()
    }

    /// Shows a file, or clears the stage. Holding an arrow key only loads where it stops.
    /// The same file once more, after something about it changed.
    pub fn again(self: &Rc<Self>) {
        let now = self.now.take();
        self.show(now);
    }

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
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = viewer)] self, async move {
            glib::timeout_future(Duration::from_millis(70)).await;
            if cancel.is_cancelled() {
                return;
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
                Ok(facts) => viewer.facts.set_label(&facts.join("  \u{b7}  ")),
                Err(_) => viewer.message(None, "This file could not be shown"),
            }
        }));
    }

    fn draw(&self, shown: Shown, entry: &Arc<Entry>) {
        let scroll = |child: &gtk::Widget| gtk::ScrolledWindow::builder().child(child).vexpand(true).hexpand(true).build();
        match shown {
            Shown::Picture(texture) => {
                let picture = Picture::new(vec![(texture, Duration::ZERO)]);
                picture.update_property(&[gtk::accessible::Property::Label(&entry.display_name())]);
                self.put(&picture);
            }
            Shown::Frames(frames) => self.put(&Picture::new(frames)),
            Shown::Text(styled) => self.put(&scroll(text::view(&styled).upcast_ref())),
            Shown::Pages { book, sizes, whole } => {
                // At the side a whole page would be too small to read.
                let (widget, turn, view) = pages::widget(book, sizes, if whole && self.autoplay { Fit::Page } else { Fit::Auto });
                self.put(&widget);
                self.turn.replace(Some(turn));
                self.pages.replace(Some(view));
            }
            Shown::Missing(what) => self.message(Some(&file_icon(&entry.display_name())), &what),
            Shown::Words { cover, title, words } => {
                let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
                if cover.is_some() || title.is_some() {
                    let head = gtk::Box::builder().spacing(20).css_classes(["book-head"]).build();
                    if let Some(cover) = cover {
                        let k = (170.0 / cover.height() as f64).min(200.0 / cover.width() as f64);
                        let (w, h) = ((cover.width() as f64 * k) as i32, (cover.height() as f64 * k) as i32);
                        head.append(&gtk::Picture::builder().paintable(&cover).width_request(w).height_request(h).halign(gtk::Align::Start).valign(gtk::Align::Center).css_classes(["page"]).build());
                    }
                    if let Some(title) = title {
                        head.append(&gtk::Label::builder().label(title).wrap(true).xalign(0.0).hexpand(true).valign(gtk::Align::Center).css_classes(["title-2"]).build());
                    }
                    column.append(&head);
                }
                column.append(&text::view(&words));
                self.put(&scroll(adw::Clamp::builder().maximum_size(760).child(&column).build().upcast_ref()));
            }
            Shown::Table(rows) => self.put(&table::widget(rows)),
            Shown::Details(details) => self.tell(&details),
            Shown::Names { rows, total } => {
                let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(7).css_classes(["names"]).build();
                for (name, dir) in &rows {
                    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                    let icon = if *dir { gio::ThemedIcon::new("folder-symbolic").upcast() } else { file_icon(name) };
                    line.append(&gtk::Image::builder().gicon(&icon).css_classes(["soft"]).build());
                    line.append(&gtk::Label::builder().label(name).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build());
                    list.append(&line);
                }
                if total > rows.len() {
                    list.append(&gtk::Label::builder().label(format!("and {}", format::count(total - rows.len(), "more", "more"))).xalign(0.0).css_classes(["soft"]).build());
                }
                if total == 0 { self.message(None, "Nothing in here") } else { self.put(&scroll(list.upcast_ref())) }
            }
            Shown::Media { video, cover, said } => self.media(entry, video, cover, said),
            Shown::Font => match self.widget.pango_context().font_map().and_then(|map| font::family(&entry.path(), &map)) {
                Some(family) => self.put(&scroll(font::sample(&family).upcast_ref())),
                None => self.message(Some(&file_icon(&entry.display_name())), "This font can't be shown"),
            },
            Shown::Nothing(why) => self.message(Some(&if entry.is_dir() { gio::ThemedIcon::new("folder-symbolic").upcast() } else { file_icon(&entry.display_name()) }), why),
        }
    }

    fn media(&self, entry: &Entry, video: bool, cover: Option<gdk::Texture>, said: Vec<(String, Vec<subtitles::Line>)>) {
        let media = gtk::MediaFile::for_filename(entry.path());
        let show = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).vexpand(true).build();
        if video {
            let film = gtk::Video::builder().media_stream(&media).autoplay(self.autoplay).hexpand(true).vexpand(true).build();
            show.append(&if said.is_empty() { film.upcast::<gtk::Widget>() } else { with_subtitles(&film, &media, said) });
        } else {
            match cover {
                Some(cover) => show.append(&adw::Clamp::builder().maximum_size(420).vexpand(true).css_classes(["album"]).child(&gtk::Picture::builder().paintable(&cover).valign(gtk::Align::Center).css_classes(["page"]).build()).build()),
                None => show.append(&gtk::Image::builder().icon_name("audio-x-generic-symbolic").pixel_size(96).vexpand(true).css_classes(["soft"]).build()),
            }
            show.append(&gtk::MediaControls::builder().media_stream(&media).margin_start(18).margin_end(18).margin_bottom(12).build());
            if self.autoplay {
                media.play();
            }
        }
        self.put(&show);
        let failed = glib::clone!(#[weak] show, move |m: &gtk::MediaFile| if m.error().is_some() {
            while let Some(child) = show.first_child() {
                show.remove(&child);
            }
            let what = if video { "This video can't be played here." } else { "This sound can't be played here." };
            show.append(&gtk::Label::builder()
                .label(format!("{what} GStreamer or the codec it needs is missing; your distribution offers them as gst-plugins-good, gst-plugins-bad and gst-libav."))
                .wrap(true).justify(gtk::Justification::Center).max_width_chars(40).vexpand(true).css_classes(["soft", "nothing"]).build());
        });
        failed(&media);
        media.connect_error_notify(failed);
        self.playing.replace(Some(media));
    }
}

/// Lays the lines from subtitle files over the film, and a way to choose between them.
fn with_subtitles(film: &gtk::Video, media: &gtk::MediaFile, said: Vec<(String, Vec<subtitles::Line>)>) -> gtk::Widget {
    let line = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).halign(gtk::Align::Center).valign(gtk::Align::End).can_target(false).visible(false).css_classes(["film-line"]).build();
    let names: Vec<String> = std::iter::once("No subtitles".to_owned()).chain(said.iter().map(|(n, _)| if n.is_empty() { "Subtitles".into() } else { n.clone() })).collect();
    let choice = gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
    choice.set_selected(1);
    choice.set_halign(gtk::Align::End);
    choice.set_valign(gtk::Align::Start);
    choice.add_css_class("film-lines");
    choice.update_property(&[gtk::accessible::Property::Label("Subtitles")]);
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

/// The icon of a file's kind, judged by its name alone.
pub fn file_icon(name: &str) -> gio::Icon {
    let (kind, _) = gio::content_type_guess(Some(name), None::<&[u8]>);
    gio::content_type_get_symbolic_icon(&kind)
}

// ---- quick look

mod imp {
    use super::*;

    /// Dims the window and flies its card out of the selected row.
    pub struct Sheet {
        pub open: Cell<f64>,
        pub from: Cell<Option<graphene::Rect>>,
    }

    impl Default for Sheet {
        fn default() -> Self {
            Sheet { open: Cell::new(0.0), from: Cell::new(None) }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sheet {
        const NAME: &'static str = "ObsidraSheet";
        type Type = super::Sheet;
        type ParentType = adw::Bin;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Dialog);
        }
    }

    impl ObjectImpl for Sheet {}
    impl WidgetImpl for Sheet {
        #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let open = self.open.get() as f32;
            let full = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            let scrim = widget.style_context().lookup_color("scrim").unwrap_or(gdk::RGBA::BLACK);
            snapshot.append_color(&scrim.with_alpha(scrim.alpha() * open.clamp(0.0, 1.0)), &full);
            let Some(card) = widget.child() else { return };
            let Some(to) = card.compute_bounds(&*widget) else { return };
            let from = self.from.get().unwrap_or(graphene::Rect::new(to.x() + to.width() * 0.04, to.y() + to.height() * 0.04, to.width() * 0.92, to.height() * 0.92));
            // A row is far flatter than the card: it grows evenly from the row's middle instead of stretching.
            let start = (from.width() / to.width()).min(from.height() / to.height()).clamp(0.25, 0.96);
            let scale = start + (1.0 - start) * open;
            let mid = |a: f32, b: f32| a + (b - a) * open;
            let (x, y) = (mid(from.center().x(), to.center().x()), mid(from.center().y(), to.center().y()));
            snapshot.push_opacity((open as f64 * 1.6).clamp(0.0, 1.0));
            let place = gsk::Transform::new()
                .translate(&graphene::Point::new(x, y))
                .scale(scale, scale)
                .translate(&graphene::Point::new(-to.center().x(), -to.center().y()));
            snapshot.transform(Some(&place));
            widget.snapshot_child(&card, snapshot);
            snapshot.pop();
        }
    }
    impl BinImpl for Sheet {}
}

glib::wrapper! {
    pub struct Sheet(ObjectSubclass<imp::Sheet>) @extends adw::Bin, gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub struct Quick {
    window: glib::WeakRef<Window>,
    pub widget: Sheet,
    viewer: Rc<Viewer>,
    name: gtk::Label,
    count: gtk::Label,
    before: gtk::Button,
    after: gtk::Button,
    open_button: gtk::Button,
    /// Two files are being compared.
    two: Cell<bool>,
    motion: OnceCell<adw::TimedAnimation>,
    open: Cell<bool>,
}

impl Quick {
    pub fn new(window: &Window) -> Rc<Self> {
        let sheet: Sheet = glib::Object::builder().property("visible", false).property("focusable", true).build();
        sheet.update_property(&[gtk::accessible::Property::Label("Quick look")]);
        let quick = Rc::new(Quick {
            window: window.downgrade(),
            widget: sheet,
            viewer: Viewer::new(true),
            name: gtk::Label::builder().ellipsize(pango::EllipsizeMode::Middle).xalign(0.0).hexpand(true).css_classes(["heading"]).build(),
            count: gtk::Label::builder().css_classes(["soft"]).build(),
            before: ui::icon_button("go-previous-symbolic", "Previous file"),
            after: ui::icon_button("go-next-symbolic", "Next file"),
            open_button: ui::icon_button("document-open-symbolic", "Open"),
            two: Cell::default(),
            motion: OnceCell::new(),
            open: Cell::default(),
        });
        let head = gtk::Box::builder().spacing(6).css_classes(["quick-head"]).build();
        head.append(&quick.name);
        head.append(&quick.count);
        for (button, by) in [(&quick.before, -1), (&quick.after, 1)] {
            button.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.step(by)));
            head.append(button);
        }
        let details = gtk::ToggleButton::builder().icon_name("document-properties-symbolic").tooltip_text("Picture details (I)").css_classes(["flat"]).visible(false).build();
        details.update_property(&[gtk::accessible::Property::Label("Picture details")]);
        details.bind_property("active", &quick.viewer.fold, "reveal-child").sync_create().build();
        quick.viewer.on_details.replace(Some(Box::new(glib::clone!(#[weak] details, move |any| details.set_visible(any)))));
        head.append(&details);
        quick.open_button.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.launch()));
        head.append(&quick.open_button);
        let close = ui::icon_button("window-close-symbolic", "Close");
        close.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.close()));
        head.append(&close);
        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).overflow(gtk::Overflow::Hidden).css_classes(["quick"]).build();
        card.append(&head);
        card.append(&quick.viewer.widget);
        quick.widget.set_child(Some(&card));

        let motion = adw::TimedAnimation::builder()
            .widget(&quick.widget)
            .duration(220)
            .easing(adw::Easing::EaseOutCubic)
            .target(&adw::CallbackAnimationTarget::new(glib::clone!(#[weak(rename_to = sheet)] quick.widget, move |v| {
                sheet.imp().open.set(v);
                sheet.queue_draw();
            })))
            .build();
        motion.connect_done(glib::clone!(#[weak] quick, move |_| if !quick.open.get() { quick.widget.set_visible(false) }));
        let _ = quick.motion.set(motion);

        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(#[weak] quick, #[weak] card, move |_, _, x, y| {
            if card.compute_bounds(&quick.widget).is_some_and(|b| !b.contains_point(&graphene::Point::new(x as f32, y as f32))) {
                quick.close();
            }
        }));
        quick.widget.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(#[weak] quick, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            match key {
                gdk::Key::c if mods.contains(gdk::ModifierType::CONTROL_MASK) => match &*quick.viewer.pages.borrow() {
                    Some(pages) if pages.has_picked() => pages.copy(&pages.clipboard()),
                    _ => return glib::Propagation::Proceed,
                },
                gdk::Key::Escape | gdk::Key::space => quick.close(),
                gdk::Key::Page_Up if quick.viewer.turn(-1) => {}
                gdk::Key::Page_Down if quick.viewer.turn(1) => {}
                gdk::Key::i if details.is_visible() => details.set_active(!details.is_active()),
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
        self.fly(&window);
        self.show(first.clone());
    }

    /// Shows how the two selected files differ.
    pub fn compare(&self) {
        let Some(window) = self.window.upgrade() else { return };
        let picked = window.pane().selected();
        let [a, b] = &picked[..] else { return };
        self.head(true);
        self.name.set_label(&format!("{} and {}", a.display_name(), b.display_name()));
        self.count.set_label("");
        self.viewer.compare(a.clone(), b.clone());
        if !self.is_open() {
            self.fly(&window);
        }
    }

    /// The buttons mean something else for two files.
    fn head(&self, two: bool) {
        self.two.set(two);
        self.open_button.set_visible(!two);
        for (button, one, both) in [(&self.before, "Previous file", "Previous difference"), (&self.after, "Next file", "Next difference")] {
            let name = if two { both } else { one };
            button.set_tooltip_text(Some(name));
            button.update_property(&[gtk::accessible::Property::Label(name)]);
        }
    }

    fn fly(&self, window: &Window) {
        // The focused row is the one the pointer or the arrows chose.
        let row = gtk::prelude::GtkWindowExt::focus(window).filter(|w| w.height() < 400).and_then(|w| w.compute_bounds(window));
        self.widget.imp().from.set(row);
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
        motion.set_value_from(self.widget.imp().open.get());
        motion.set_value_to(to);
        motion.set_duration(if to > 0.5 { 220 } else { 150 });
        motion.play();
    }

    fn show(&self, entry: Arc<Entry>) {
        self.head(false);
        self.name.set_label(&entry.display_name());
        self.viewer.show(Some(entry));
        if let Some((at, all)) = self.position() {
            self.count.set_label(&format!("{} of {}", at + 1, all.len()));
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
    let path = path.to_owned();
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let file = path.clone();
        match gio::spawn_blocking(move || obsidra_core::list::entry_for(&file)).await.ok().flatten() {
            Some(entry) => crate::pane::open_files(window, vec![Arc::new(entry)]).await,
            None => window.toast(&format!("“{}” is no longer there", path.file_name().unwrap_or_default().to_string_lossy())),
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
        });
        side.foot.append(&side.name);
        side.foot.append(&side.place);
        let slab = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(300).overflow(gtk::Overflow::Hidden).css_classes(["slab", "side-preview"]).build();
        slab.append(&side.viewer.widget);
        slab.append(&side.foot);
        side.widget.set_child(Some(&slab));
        side.widget.set_hexpand(false);
        side.widget.set_hexpand_set(true);
        settings::on_change(glib::clone!(#[weak] side, #[upgrade_or] false, move |s| {
            let Some(window) = side.window.upgrade() else { return false };
            side.show(s.show_preview && !window.is_narrow());
            true
        }));
        side.show(settings::get().show_preview);
        side
    }

    pub fn show(&self, on: bool) {
        if on == self.widget.reveals_child() {
            return;
        }
        self.widget.set_reveal_child(on);
        match self.window.upgrade().and_then(|w| w.try_pane()).filter(|_| on) {
            Some(pane) => self.follow(&pane.selected()),
            None => self.viewer.show(None),
        }
    }

    pub fn follow(&self, picked: &[Arc<Entry>]) {
        if !self.widget.reveals_child() {
            return;
        }
        self.foot.set_visible(!picked.is_empty());
        match picked {
            [one] => {
                self.name.set_label(&one.display_name());
                self.place.set_label(&places::short(&one.dir));
                self.viewer.show(Some(one.clone()));
            }
            _ => {
                self.viewer.show(None);
                self.viewer.message(None, if picked.is_empty() { "Select a file to see it here" } else { "Select one file to see it here" });
                self.name.set_label(&if picked.is_empty() { String::new() } else { format::count(picked.len(), "item", "items") });
                self.place.set_label("");
            }
        }
    }
}
