//! Looking at files without opening them: the quick look over the window, and the pane at its side.

mod picture;
mod read;
mod text;

use crate::places;
use crate::settings;
use crate::ui;
use crate::window::{PaneExt, Window};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, pango};
use obsidra_core::{Cancel, Entry, Location, format};
use picture::Picture;
use read::Shown;
use std::cell::{Cell, OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Shows any one file. Both previews use it.
pub struct Viewer {
    pub widget: gtk::Box,
    stage: gtk::Stack,
    /// Hidden where the facts are told another way.
    pub facts: gtk::Label,
    now: RefCell<Option<Arc<Entry>>>,
    work: RefCell<Cancel>,
    playing: RefCell<Option<gtk::MediaFile>>,
    /// Only the big one starts playing by itself.
    autoplay: bool,
}

impl Viewer {
    pub fn new(autoplay: bool) -> Rc<Self> {
        let viewer = Rc::new(Viewer {
            widget: gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).vexpand(true).css_classes(["viewer"]).build(),
            stage: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).hexpand(true).vexpand(true).build(),
            facts: gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).css_classes(["soft", "caption", "facts"]).build(),
            now: RefCell::default(),
            work: RefCell::default(),
            playing: RefCell::default(),
            autoplay,
        });
        viewer.widget.append(&viewer.stage);
        viewer.widget.append(&viewer.facts);
        // Code colours belong to one theme.
        adw::StyleManager::default().connect_dark_notify(glib::clone!(#[weak] viewer, move |_| {
            let now = viewer.now.take();
            viewer.show(now);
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
        column.append(&gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).max_width_chars(36).css_classes(["soft"]).build());
        self.put(&column);
    }

    fn stop(&self) {
        self.work.replace(Cancel::default()).cancel();
        if let Some(media) = self.playing.take() {
            media.pause();
            media.clear();
        }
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
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = viewer)] self, async move {
            glib::timeout_future(Duration::from_millis(70)).await;
            if cancel.is_cancelled() {
                return;
            }
            let (send, receive) = async_channel::unbounded();
            let (work, stop) = (entry.clone(), cancel.clone());
            let facts = gio::spawn_blocking(move || read::read(&work, dark, &stop, &|shown| _ = send.send_blocking(shown)));
            let mut pages: Option<gtk::Box> = None;
            while let Ok(shown) = receive.recv().await {
                if cancel.is_cancelled() {
                    return;
                }
                viewer.draw(shown, &entry, &mut pages);
            }
            match facts.await {
                _ if cancel.is_cancelled() => {}
                Ok(facts) => viewer.facts.set_label(&facts.join("  \u{b7}  ")),
                Err(_) => viewer.message(None, "This file could not be shown"),
            }
        }));
    }

    fn draw(&self, shown: Shown, entry: &Arc<Entry>, pages: &mut Option<gtk::Box>) {
        let scroll = |child: &gtk::Widget| gtk::ScrolledWindow::builder().child(child).vexpand(true).hexpand(true).build();
        match shown {
            Shown::Picture(texture) => {
                let picture = Picture::new(vec![(texture, Duration::ZERO)]);
                picture.update_property(&[gtk::accessible::Property::Label(&entry.display_name())]);
                self.put(&picture);
            }
            Shown::Frames(frames) => self.put(&Picture::new(frames)),
            Shown::Text(styled) => self.put(&scroll(text::view(&styled).upcast_ref())),
            Shown::Page(texture) => {
                let column = pages.get_or_insert_with(|| {
                    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["pages"]).build();
                    self.put(&scroll(adw::Clamp::builder().maximum_size(900).child(&column).build().upcast_ref()));
                    column
                });
                column.append(&gtk::Picture::builder().paintable(&texture).css_classes(["page"]).build());
            }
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
            Shown::Media { video } => self.media(entry, video),
            Shown::Font => match font(&entry.path()) {
                Some(family) => self.put(&scroll(sample(&family).upcast_ref())),
                None => self.message(Some(&file_icon(&entry.display_name())), "This font can't be shown"),
            },
            Shown::Nothing(why) => self.message(Some(&if entry.is_dir() { gio::ThemedIcon::new("folder-symbolic").upcast() } else { file_icon(&entry.display_name()) }), why),
        }
    }

    fn media(&self, entry: &Entry, video: bool) {
        let media = gtk::MediaFile::for_filename(entry.path());
        let show = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).vexpand(true).build();
        if video {
            show.append(&gtk::Video::builder().media_stream(&media).autoplay(self.autoplay).hexpand(true).vexpand(true).build());
        } else {
            show.append(&gtk::Image::builder().icon_name("audio-x-generic-symbolic").pixel_size(96).vexpand(true).css_classes(["soft"]).build());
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

/// The icon of a file's kind, judged by its name alone.
pub fn file_icon(name: &str) -> gio::Icon {
    let (kind, _) = gio::content_type_guess(Some(name), None::<&[u8]>);
    gio::content_type_get_symbolic_icon(&kind)
}

fn sample(family: &str) -> gtk::Box {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).css_classes(["font-sample"]).build();
    column.append(&gtk::Label::builder().label(family).xalign(0.0).css_classes(["soft"]).build());
    let look = |size: i32| {
        let mut font = pango::FontDescription::new();
        font.set_family(family);
        font.set_absolute_size((size * pango::SCALE) as f64);
        font
    };
    let context = column.pango_context();
    let has = |c: char| context.load_font(&look(20)).is_some_and(|f| f.has_char(c));
    let lines: Vec<(i32, String)> = if has('a') && has('Q') {
        [(44, "Sphinx of black quartz"), (26, "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz"), (26, "0123456789 &?!@#%*()[]{}"), (18, "Sphinx of black quartz, judge my vow."), (13, "Sphinx of black quartz, judge my vow.")].map(|(s, t)| (s, t.into())).into()
    } else {
        // A font for another script, or for symbols, shows the characters it really has.
        let own: String = ('\u{370}'..'\u{ffff}').chain('!'..'\u{370}').filter(|c| !c.is_control() && has(*c)).take(80).collect();
        let first: String = own.chars().filter(|c| c.is_alphanumeric()).take(12).collect();
        vec![(44, first), (26, own.clone()), (18, own)]
    };
    for (size, text) in lines {
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrFontDesc::new(&look(size)));
        column.append(&gtk::Label::builder().label(text).attributes(&attributes).wrap(true).wrap_mode(pango::WrapMode::WordChar).xalign(0.0).build());
    }
    column
}

/// Makes a font file usable in this process only, and answers its family name.
fn font(path: &Path) -> Option<String> {
    use std::ffi::{CStr, CString, c_char, c_int, c_uchar, c_void};
    use std::os::unix::ffi::OsStrExt;
    #[link(name = "fontconfig")]
    unsafe extern "C" {
        fn FcConfigAppFontAddFile(config: *mut c_void, file: *const c_uchar) -> c_int;
        fn FcFreeTypeQuery(file: *const c_uchar, id: u32, blanks: *mut c_void, count: *mut c_int) -> *mut c_void;
        fn FcPatternGetString(pattern: *const c_void, object: *const c_char, n: c_int, out: *mut *mut c_uchar) -> c_int;
        fn FcPatternDestroy(pattern: *mut c_void);
    }
    #[link(name = "pangoft2-1.0")]
    unsafe extern "C" {
        fn pango_fc_font_map_config_changed(map: *mut pango::ffi::PangoFontMap);
        fn pango_fc_font_map_get_type() -> glib::ffi::GType;
    }
    let file = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `file` outlives the calls, the pattern is freed once, the family string is copied before
    // that, and the font map is only touched after checking that it is a fontconfig one.
    unsafe {
        let mut count = 0;
        let pattern = FcFreeTypeQuery(file.as_ptr().cast(), 0, std::ptr::null_mut(), &mut count);
        if pattern.is_null() {
            return None;
        }
        let mut name = std::ptr::null_mut();
        let family = (FcPatternGetString(pattern, c"family".as_ptr(), 0, &mut name) == 0).then(|| CStr::from_ptr(name.cast()).to_string_lossy().into_owned());
        FcPatternDestroy(pattern);
        if FcConfigAppFontAddFile(std::ptr::null_mut(), file.as_ptr().cast()) == 0 {
            return None;
        }
        let map = gtk::Label::new(None).pango_context().font_map()?;
        let raw: *mut pango::ffi::PangoFontMap = glib::translate::ToGlibPtr::to_glib_none(&map).0;
        if glib::gobject_ffi::g_type_check_instance_is_a(raw.cast(), pango_fc_font_map_get_type()) != 0 {
            pango_fc_font_map_config_changed(raw);
        }
        family
    }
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
            motion: OnceCell::new(),
            open: Cell::default(),
        });
        let head = gtk::Box::builder().spacing(6).css_classes(["quick-head"]).build();
        head.append(&quick.name);
        head.append(&quick.count);
        for (icon, label, by) in [("go-previous-symbolic", "Previous file", -1), ("go-next-symbolic", "Next file", 1)] {
            let button = ui::icon_button(icon, label);
            button.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.step(by)));
            head.append(&button);
        }
        let open = ui::icon_button("document-open-symbolic", "Open");
        open.connect_clicked(glib::clone!(#[weak] quick, move |_| quick.launch()));
        head.append(&open);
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
        keys.connect_key_pressed(glib::clone!(#[weak] quick, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, _| {
            match key {
                gdk::Key::Escape | gdk::Key::space => quick.close(),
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
        // The focused row is the one the pointer or the arrows chose.
        let row = gtk::prelude::GtkWindowExt::focus(&window).filter(|w| w.height() < 400).and_then(|w| w.compute_bounds(&window));
        self.widget.imp().from.set(row);
        self.open.set(true);
        self.widget.set_visible(true);
        self.show(first.clone());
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
        let (Some((at, all)), Some(window)) = (self.position(), self.window.upgrade()) else { return };
        if let Some(next) = at.checked_add_signed(by).filter(|n| *n < all.len()) {
            window.pane().select_rows(&[next as u32]);
            self.show(all[next].clone());
        }
    }

    fn launch(&self) {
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
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
    launcher.launch(Some(window), gio::Cancellable::NONE, glib::clone!(#[weak] window, move |done| {
        if let Err(e) = done && !e.matches(gtk::DialogError::Dismissed) {
            window.toast(&format!("No app opened this file: {}", e.message()));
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
