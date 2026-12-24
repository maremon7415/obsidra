//! Sound and films, with controls of our own, and the other files of the folder as what comes next.

pub mod engine;
mod film;
mod line;
mod mpv;
mod tongues;

use obsidra_core::t;
use super::small::Dress;
use super::{Can, Frame, Group, Kind, Reader, kind_of};
use crate::{session, settings, thumbs, ui};
use adw::prelude::*;
use engine::Engine;
use gtk::{gdk, gio, glib, pango};
use line::Line;
use obsidra_core::film::{Part, Way};
use obsidra_core::{Cancel, Entry, meta, subtitles};
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const KINDS: &[Kind] = &[Kind {
    group: Group::Media,
    ends: &["mp4", "m4v", "mkv", "webm", "avi", "mov", "mpg", "mpeg", "wmv", "flv", "ogv", "3gp", "m2ts", "mts", "vob", "mp3", "flac", "ogg", "oga", "opus", "wav", "m4a", "m4b", "aac", "wma", "aiff", "aif", "alac", "ape", "mka", "mid", "midi"],
    mimes: &["video/", "audio/"],
    make,
}];

const SPEEDS: [f64; 10] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0, 4.0];
/// How long the controls stay over a film when the pointer rests.
const REST: Duration = Duration::from_millis(2600);
/// How long a word about what was just done stays.
const WORD: Duration = Duration::from_millis(1100);
/// The line stands still for so long before the film goes to exactly that place.
const SETTLE: Duration = Duration::from_millis(140);
/// Films and recordings longer than this, in seconds, go on where they were left.
const LONG: (u32, u32) = (5 * 60, 20 * 60);
/// Subtitles are moved by so many milliseconds at a time.
const SHIFT: i64 = 100;
const SECOND: i64 = 1_000_000;

struct Player {
    me: Weak<Player>,
    frame: Weak<Frame>,
    body: gtk::Box,
    over: gtk::Overlay,
    stage: gtk::Stack,
    film: gtk::Picture,
    /// The song's own page: its cover, or a note in its place, and its words.
    page: gtk::Box,
    art: gtk::Box,
    cover: gtk::Picture,
    note: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    words: gtk::Label,
    bar: gtk::Box,
    play: gtk::Button,
    line: Rc<Line>,
    /// What was just done: "Speed 1.5 ×".
    told: gtk::Label,
    told_at: Cell<Option<Instant>>,
    /// What the film is made of.
    panel: gtk::Grid,
    /// A part of it is being saved.
    job: gtk::Box,
    job_bar: gtk::ProgressBar,
    job_stop: RefCell<Cancel>,
    time: gtk::Label,
    louder: gtk::Scale,
    mute: gtk::Button,
    speed: gtk::MenuButton,
    tracks: gtk::MenuButton,
    chapters: gtk::MenuButton,
    tools: gtk::MenuButton,
    again: gtk::ToggleButton,
    list: gtk::ListBox,
    aside: gtk::Revealer,
    entry: RefCell<Arc<Entry>>,
    media: RefCell<Option<gtk::MediaStream>>,
    /// Where it is seen, which it is told again when it is over.
    surface: RefCell<Option<gdk::Surface>>,
    engine: RefCell<Option<Engine>>,
    handlers: RefCell<Vec<glib::SignalHandlerId>>,
    said: RefCell<Vec<(String, Vec<subtitles::Line>)>>,
    /// Which of them is shown.
    saying: Cell<Option<usize>>,
    /// Subtitles come so many milliseconds later.
    late: Cell<i64>,
    /// What the menu of tracks was made from.
    offered: RefCell<Vec<(String, i32)>>,
    rate: Cell<f64>,
    /// Where it is on its way to, and whether another jump has to follow the one that is under way.
    aim: Cell<Option<i64>>,
    later: Cell<bool>,
    /// Goes there exactly once the line stands still.
    settle: RefCell<Option<glib::SourceId>>,
    /// The marked beginning and end of a part, and the part that we have to send the player back to the beginning of.
    part: Cell<(Option<i64>, Option<i64>)>,
    round: Cell<Option<Part>>,
    way: Cell<Way>,
    turned: Cell<i32>,
    /// Which opening of the panel with facts is the last.
    facts: Cell<u32>,
    /// We move the line, not the user.
    quiet: Cell<bool>,
    turn: Cell<u64>,
    stirred: Cell<Option<Instant>>,
    resting: Cell<bool>,
    /// How the controls are shown: at all, and over a film. None while they are away for good.
    barred: Cell<Option<(bool, bool)>>,
    actions: gio::SimpleActionGroup,
}

/// The endings of subtitle files. GStreamer gets those that are read by ourselves.
const WORDS: [&str; 6] = ["srt", "vtt", "ass", "ssa", "sub", "sup"];

/// A line of a menu with its key at the end.
fn entry_with_key(label: &str, action: &str, key: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), Some(action));
    if !key.is_empty() {
        item.set_attribute_value("accel", Some(&key.to_variant()));
    }
    item
}

/// The height of the list where it stands below the player.
const LIST: i32 = 280;

fn speed_menu() -> gio::Menu {
    let speeds = gio::Menu::new();
    for speed in SPEEDS {
        let item = gio::MenuItem::new(Some(&if speed == 1.0 { t!("Usual speed").to_owned() } else { format!("{speed} ×") }), None);
        item.set_action_and_target_value(Some("read.speed"), Some(&speed.to_variant()));
        speeds.append_item(&item);
    }
    speeds
}

fn clock(time: i64) -> String {
    meta::length((time.max(0) / SECOND) as u32)
}

/// The package that plays everything, by the name of this system.
pub fn packages() -> &'static str {
    let id = [glib::os_info("ID"), glib::os_info("ID_LIKE")].into_iter().flatten().collect::<Vec<_>>().join(" ").to_lowercase();
    match () {
        _ if id.contains("debian") || id.contains("ubuntu") || id.contains("suse") => "libmpv2",
        _ if id.contains("fedora") || id.contains("rhel") => "mpv-libs",
        _ => "mpv",
    }
}

fn is_film(entry: &Entry) -> bool {
    crate::icons::mime(entry).starts_with("video/")
}

fn make(frame: &Rc<Frame>, entry: &Arc<Entry>) -> Rc<dyn Reader> {
    let label = |classes: &[&str]| gtk::Label::builder().css_classes(classes.to_vec()).build();
    let menu = |icon: &str, tip: &str| {
        let button = gtk::MenuButton::builder().icon_name(icon).tooltip_text(tip).css_classes(["flat"]).direction(gtk::ArrowType::Up).valign(gtk::Align::Center).build();
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        button
    };
    let scale = |name: &str| {
        let scale = gtk::Scale::builder().orientation(gtk::Orientation::Horizontal).draw_value(false).focusable(false).build();
        scale.update_property(&[gtk::accessible::Property::Label(name)]);
        scale
    };
    let again = gtk::ToggleButton::builder().icon_name("media-playlist-repeat-symbolic").tooltip_text(t!("Play it again and again (R)")).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).build();
    again.update_property(&[gtk::accessible::Property::Label(t!("Play it again and again"))]);
    let player = Rc::new_cyclic(|me| Player {
        me: me.clone(),
        frame: Rc::downgrade(frame),
        body: gtk::Box::builder().focusable(true).css_classes(["player"]).build(),
        over: gtk::Overlay::new(),
        stage: gtk::Stack::builder().hexpand(true).vexpand(true).build(),
        film: gtk::Picture::builder().css_classes(["film"]).build(),
        page: gtk::Box::builder().css_classes(["song"]).build(),
        art: gtk::Box::new(gtk::Orientation::Vertical, 0),
        cover: gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).build(),
        note: gtk::Image::builder().icon_name("audio-x-generic-symbolic").css_classes(["soft"]).build(),
        title: gtk::Label::builder().wrap(true).wrap_mode(pango::WrapMode::WordChar).lines(2).ellipsize(pango::EllipsizeMode::End).max_width_chars(44).build(),
        artist: gtk::Label::builder().wrap(true).wrap_mode(pango::WrapMode::WordChar).lines(2).ellipsize(pango::EllipsizeMode::End).max_width_chars(50).css_classes(["soft"]).build(),
        words: gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).halign(gtk::Align::Center).valign(gtk::Align::End).css_classes(["said"]).visible(false).can_target(false).build(),
        bar: gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::End).css_classes(["player-bar"]).build(),
        play: ui::icon_button("media-playback-start-symbolic", t!("Play or pause (Space)")),
        line: Line::new(),
        told: gtk::Label::builder().css_classes(["osd", "player-told"]).halign(gtk::Align::Center).valign(gtk::Align::Start).ellipsize(pango::EllipsizeMode::End).visible(false).can_target(false).build(),
        told_at: Cell::default(),
        panel: gtk::Grid::builder().css_classes(["osd", "player-facts"]).halign(gtk::Align::Start).valign(gtk::Align::Start).row_spacing(4).column_spacing(14).visible(false).can_target(false).build(),
        job: gtk::Box::builder().spacing(10).css_classes(["osd", "player-job"]).halign(gtk::Align::End).valign(gtk::Align::Start).visible(false).build(),
        job_bar: gtk::ProgressBar::builder().valign(gtk::Align::Center).width_request(140).build(),
        job_stop: RefCell::default(),
        time: label(&["player-time", "caption"]),
        louder: scale(t!("Volume")),
        mute: ui::icon_button("audio-volume-high-symbolic", t!("Sound off or on (M)")),
        speed: menu("power-profile-performance-symbolic", t!("Speed")),
        tracks: menu("media-view-subtitles-symbolic", t!("Subtitles and sound")),
        chapters: menu("user-bookmarks-symbolic", t!("Chapters (N, B)")),
        tools: menu("edit-cut-symbolic", t!("Pictures and parts of it")),
        again,
        list: gtk::ListBox::builder().css_classes(["player-list"]).build(),
        // While it is shut it takes no room only in the direction it slides, and the film is beside it.
        aside: gtk::Revealer::builder().hexpand(false).vexpand(false).css_classes(["player-aside"]).transition_type(gtk::RevealerTransitionType::SlideLeft).transition_duration(180).build(),
        entry: RefCell::new(entry.clone()),
        media: RefCell::default(),
        surface: RefCell::default(),
        engine: RefCell::default(),
        handlers: RefCell::default(),
        said: RefCell::default(),
        saying: Cell::default(),
        late: Cell::default(),
        offered: RefCell::default(),
        rate: Cell::new(1.0),
        aim: Cell::default(),
        later: Cell::default(),
        settle: RefCell::default(),
        part: Cell::default(),
        round: Cell::default(),
        way: Cell::new(Way::Copy),
        turned: Cell::default(),
        facts: Cell::default(),
        quiet: Cell::default(),
        turn: Cell::default(),
        stirred: Cell::default(),
        resting: Cell::default(),
        barred: Cell::default(),
        actions: gio::SimpleActionGroup::new(),
    });
    #[cfg(debug_assertions)]
    LAST.set(Rc::downgrade(&player));
    player.build();
    player.connect();
    player.load();
    player.fill_list();
    player
}

impl Player {
    fn build(self: &Rc<Self>) {
        // A cover asks for all of its own size; what lies over something else gets what that has.
        let art = gtk::Overlay::builder().child(&self.art).halign(gtk::Align::Center).valign(gtk::Align::Center).overflow(gtk::Overflow::Hidden).css_classes(["cover"]).build();
        art.add_overlay(&self.note);
        art.add_overlay(&self.cover);
        let named = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).valign(gtk::Align::Center).build();
        named.append(&self.title);
        named.append(&self.artist);
        self.page.append(&art);
        self.page.append(&named);
        self.set_flat(false);
        // Decoded pictures go to the screen without a stop in our own window where the desktop can do that.
        let direct = gtk::GraphicsOffload::new(Some(&self.film));
        if direct.find_property("black-background").is_some() {
            direct.set_property("black-background", true);
        }
        self.stage.add_named(&direct, Some("film"));
        self.stage.add_named(&self.page, Some("song"));
        self.stage.add_named(&adw::StatusPage::builder().icon_name("dialog-warning-symbolic").build(), Some("why"));

        let row = gtk::Box::builder().spacing(4).build();
        let louder = gtk::Box::builder().spacing(0).build();
        self.louder.set_range(0.0, 1.0);
        self.louder.set_width_request(92);
        louder.append(&self.mute);
        louder.append(&self.louder);
        self.play.add_css_class("player-play");
        let button = |icon: &str, name: &str, action: &str| {
            let button = ui::icon_button(icon, name);
            button.set_action_name(Some(action));
            button
        };
        let some = |all: &[&gtk::Widget]| {
            let some = gtk::Box::builder().spacing(4).build();
            all.iter().for_each(|w| some.append(*w));
            some
        };
        let jumps = some(&[button("media-seek-backward-symbolic", t!("10 seconds back (J)"), "read.back").upcast_ref(), button("media-seek-forward-symbolic", t!("10 seconds on (L)"), "read.on").upcast_ref()]);
        let choices = some(&[self.speed.upcast_ref(), self.chapters.upcast_ref(), self.tracks.upcast_ref()]);
        let lists = some(&[self.again.upcast_ref(), button("view-list-symbolic", t!("Other files of this folder (P)"), "read.list").upcast_ref()]);
        row.append(&self.play);
        row.append(&jumps);
        row.append(&self.time);
        row.append(&gtk::Box::builder().hexpand(true).build());
        row.append(&louder);
        row.append(&choices);
        row.append(&self.tools);
        row.append(&lists);
        row.append(&button("view-fullscreen-symbolic", t!("Full screen (F)"), "view.fullscreen"));
        self.bar.append(&self.line.widget);
        self.bar.append(&row);

        self.over.set_child(Some(&self.stage));
        self.build_job();
        for one in [self.words.upcast_ref::<gtk::Widget>(), self.panel.upcast_ref(), self.job.upcast_ref(), self.told.upcast_ref(), self.bar.upcast_ref(), self.line.hint.upcast_ref()] {
            self.over.add_overlay(one);
        }
        self.aside.set_child(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(LIST).child(&self.list).build()));
        // In a small window the menu, the keys and the wheel do what has no button there.
        let fits = adw::BreakpointBin::builder().width_request(300).height_request(150).hexpand(true).vexpand(true).child(&self.over).build();
        let (less, least): (Vec<gtk::Widget>, Vec<gtk::Widget>) = (vec![jumps.upcast(), self.louder.clone().upcast(), lists.upcast()], vec![choices.upcast()]);
        for (when, small, tiny, flat) in [
            ("max-height: 400px", false, false, true),
            ("max-width: 640px", true, false, false),
            ("max-width: 640px and max-height: 400px", true, false, true),
            ("max-width: 420px", true, true, false),
            ("max-width: 420px and max-height: 400px", true, true, true),
        ] {
            let point = adw::Breakpoint::new(adw::BreakpointCondition::parse(when).expect("a valid condition"));
            for one in less.iter().filter(|_| small).chain(least.iter().filter(|_| tiny)) {
                point.add_setter(one, "visible", Some(&false.to_value()));
            }
            if flat {
                point.connect_apply(glib::clone!(#[weak(rename_to = player)] self, move |_| player.set_flat(true)));
                point.connect_unapply(glib::clone!(#[weak(rename_to = player)] self, move |_| player.set_flat(false)));
            }
            fits.add_breakpoint(point);
        }
        self.body.append(&fits);
        self.body.append(&self.aside);
        self.louder.set_value(settings::get().viewer_volume);
    }

    /// The words of a song stand beside its cover where there is no height for them below it.
    fn set_flat(&self, flat: bool) {
        let side = if flat { 88 } else { 260 };
        self.art.set_size_request(side, side);
        self.note.set_pixel_size(side / 3);
        self.page.set_orientation(if flat { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical });
        self.page.set_spacing(if flat { 16 } else { 14 });
        self.title.set_hexpand(flat);
        self.page.set_valign(if flat { gtk::Align::Fill } else { gtk::Align::Center });
        self.page.set_halign(if flat { gtk::Align::Fill } else { gtk::Align::Center });
        for (label, big) in [(&self.title, true), (&self.artist, false)] {
            label.set_xalign(if flat { 0.0 } else { 0.5 });
            label.set_justify(if flat { gtk::Justification::Left } else { gtk::Justification::Center });
            if big {
                label.set_css_classes(&[if flat { "title-4" } else { "title-2" }]);
            }
        }
        if flat { self.page.add_css_class("flat-song") } else { self.page.remove_css_class("flat-song") }
    }

    fn frame(&self) -> Option<Rc<Frame>> {
        self.frame.upgrade()
    }

    fn media(&self) -> Option<gtk::MediaStream> {
        self.media.borrow().clone()
    }

    fn stop(&self) {
        self.turn.set(self.turn.get() + 1);
        self.keep_place();
        self.engine.take();
        if let Some(settle) = self.settle.take() {
            settle.remove();
        }
        if let Some(media) = self.media.take() {
            self.handlers.take().into_iter().for_each(|h| media.disconnect(h));
            self.film.set_paintable(None::<&gdk::Paintable>);
            engine::close(&media, self.surface.take().as_ref());
        }
        if let Some(frame) = self.frame() {
            frame.stay_awake(false);
        }
    }

    /// Remembers where a long one is left before its end.
    fn keep_place(&self) {
        let Some(media) = self.media().filter(|m| m.is_prepared()) else { return };
        let (now, all) = ((self.now() / SECOND) as u32, (media.duration() / SECOND) as u32);
        if all >= if media.has_video() { LONG.0 } else { LONG.1 } {
            let on_the_way = now > 30 && now + (all / 30).max(30) < all && !media.is_ended();
            session::leave_at(&self.entry.borrow().path(), on_the_way.then_some(now));
        }
    }

    fn load(self: &Rc<Self>) {
        self.stop();
        let turn = self.turn.get();
        let entry = self.entry.borrow().clone();
        let film = is_film(&entry);
        self.said.take();
        self.saying.set(None);
        self.late.set(0);
        self.aim.set(None);
        self.later.set(false);
        self.round.set(None);
        self.part.set((None, None));
        self.turned.set(0);
        self.line.clear();
        self.words.set_visible(false);
        self.title.set_label(&entry.display_name());
        self.artist.set_label("");
        self.cover.set_visible(false);
        self.note.set_visible(true);
        self.chapters.set_visible(false);
        self.stage.set_visible_child_name(if film { "film" } else { "song" });
        self.set_kind(film);
        if engine::ready() {
            self.start(&entry, film);
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            if !engine::ready() {
                _ = gio::spawn_blocking(engine::prepare).await;
                if player.turn.get() != turn {
                    return;
                }
                player.start(&entry, film);
            }
            // mpv shows them itself.
            let words = film && player.engine.borrow().as_ref().is_none_or(|e| e.mpv().is_none());
            let read = gio::spawn_blocking(move || {
                let path = entry.path();
                let said: Vec<_> = if words { subtitles::beside(&path).into_iter().take(20).filter_map(|(label, file)| {
                    let lines = subtitles::read(&words_of(&file));
                    (!lines.is_empty()).then_some((label, lines))
                }).collect() } else { vec![] };
                let cover = if film { None } else { thumbs::cover(&path).as_ref().map(super::picture::texture) };
                let known = if film { None } else {
                    meta::learn(std::slice::from_ref(&entry), meta::Need::MEDIA, None, &Cancel::default());
                    meta::known(&entry, meta::Need::MEDIA)
                };
                (said, cover, known)
            }).await;
            let Ok((said, cover, meta)) = read else { return };
            if player.turn.get() != turn {
                return;
            }
            if !said.is_empty() {
                player.saying.set(Some(0));
                player.said.replace(said);
                player.fill_tracks();
                // Those beside the film were put there on purpose; both at once can't be read.
                if let Some(engine) = &*player.engine.borrow() {
                    engine.set_words(None);
                }
            }
            if let Some(cover) = cover {
                player.cover.set_paintable(Some(&cover));
                player.cover.set_visible(true);
                player.note.set_visible(false);
            }
            if let Some(meta) = meta {
                if let Some(title) = &meta.title {
                    player.title.set_label(title);
                }
                player.artist.set_label(&[&meta.artist, &meta.album].into_iter().flatten().map(|s| &**s).collect::<Vec<_>>().join("  ·  "));
            }
        }));
    }

    fn start(self: &Rc<Self>, entry: &Entry, film: bool) {
        if let Some(frame) = self.frame() {
            // The window may not have been on the screen yet.
            WidgetExt::realize(&frame.window);
            self.surface.replace(frame.window.surface());
        }
        let path = entry.path();
        let from = session::left_at(&path).map_or(0, |s| i64::from(s) * SECOND);
        let media = engine::open(&path, self.surface.borrow().as_ref(), from);
        media.set_volume(cubic(self.louder.value()));
        media.set_loop(self.again.is_active());
        if film {
            engine::wait_with(&media, entry);
            self.film.set_paintable(Some(&media));
        }
        let engine = Engine::of(&media);
        if let Some(engine) = &engine {
            engine.keep_pitch();
            if self.rate.get() != 1.0 {
                engine.set_speed(self.rate.get());
            }
            if let Some(mpv) = engine.mpv() {
                mpv.on_news(glib::clone!(#[weak(rename_to = player)] self, move || {
                    player.fill_tracks();
                    player.fill_chapters();
                }));
            }
        }
        self.speed.set_visible(engine.is_some());
        self.engine.replace(engine);
        let hooks = vec![
            media.connect_timestamp_notify(glib::clone!(#[weak(rename_to = player)] self, move |_| player.moved())),
            media.connect_duration_notify(glib::clone!(#[weak(rename_to = player)] self, move |_| player.moved())),
            media.connect_playing_notify(glib::clone!(#[weak(rename_to = player)] self, move |_| player.playing())),
            media.connect_seeking_notify(glib::clone!(#[weak(rename_to = player)] self, move |m| if !m.is_seeking() {
                player.arrived(m);
            })),
            media.connect_prepared_notify(glib::clone!(#[weak(rename_to = player)] self, move |m| if m.is_prepared() {
                player.prepared(m, from);
            })),
            media.connect_ended_notify(glib::clone!(#[weak(rename_to = player)] self, move |m| if m.is_ended() {
                player.ended();
            })),
            media.connect_error_notify(glib::clone!(#[weak(rename_to = player)] self, move |m| if let Some(e) = m.error() {
                player.fail(e.message());
            })),
            media.connect_invalidate_size(glib::clone!(#[weak(rename_to = player)] self, move |_| player.sized())),
        ];
        self.handlers.replace(hooks);
        self.media.replace(Some(media.clone()));
        if let Some(e) = media.error() {
            return self.fail(e.message());
        }
        media.play();
        self.fill_tracks();
        self.playing();
        self.moved();
    }

    /// The size of the picture is known, or has changed.
    fn sized(&self) {
        let Some(media) = self.media() else { return };
        let size = (media.intrinsic_width(), media.intrinsic_height());
        if self.has_film() && size.0 > 0 && obsidra_core::film::can() {
            // The small pictures come from the file, which knows nothing of a turn made here.
            let size = if self.turned.get() % 180 == 90 { (size.1, size.0) } else { size };
            self.line.set_film(self.entry.borrow().path(), size);
        }
        if let Some(frame) = self.frame() {
            if self.has_film() && size.0 > 0 {
                frame.fit_film(size);
                // The window may take on its new size first.
                glib::timeout_add_local_once(Duration::from_millis(60), glib::clone!(#[weak(rename_to = player)] self.me.upgrade().expect("still here"), move || player.lift_words()));
            }
            frame.refresh();
        }
    }

    /// Over a film the controls float and go away; below a song they stay.
    fn set_kind(&self, film: bool) {
        for widget in [self.body.upcast_ref::<gtk::Widget>(), self.bar.upcast_ref()] {
            if film { widget.add_css_class("dark-stage") } else { widget.remove_css_class("dark-stage") }
        }
        if let Some(frame) = self.frame() {
            frame.dress(if film { Dress::Film } else { Dress::Song }, None);
        }
        self.show_bar(true);
        self.tools.set_menu_model(Some(&self.film_menu(!film)));
    }

    fn prepared(self: &Rc<Self>, media: &gtk::MediaStream, from: i64) {
        let film = is_film(&self.entry.borrow());
        if !media.has_video() && !media.has_audio() {
            return self.fail(t!("There is neither sound nor a picture in it that can be read."));
        }
        if film && !media.has_video() {
            // The sound alone is better than nothing.
            self.stage.set_visible_child_name("song");
            self.artist.set_label(&t!("Only the sound of this film can be played here. For the picture, install {packages}.", packages = packages()));
            self.set_kind(false);
        } else if !film && media.has_video() && self.cover.paintable().is_none() && self.entry.borrow().extension() != "mp3" {
            self.film.set_paintable(Some(media));
            self.stage.set_visible_child_name("film");
            self.set_kind(true);
        }
        self.fill_tracks();
        self.fill_chapters();
        // What can be done with it depends on what plays it.
        self.tools.set_menu_model(Some(&self.film_menu(!self.has_film())));
        self.moved();
        self.sized();
        if from > 0 {
            if self.engine.borrow().as_ref().is_none_or(|e| e.mpv().is_none()) {
                self.seek(from);
            }
            self.tell(&t!("Goes on at {time}. Home plays it from the beginning.", time = clock(from)));
        }
    }

    fn fail(&self, error: &str) {
        if let Some(page) = self.stage.child_by_name("why").and_downcast::<adw::StatusPage>() {
            page.set_title(if is_film(&self.entry.borrow()) { t!("This film can’t be played") } else { t!("This sound can’t be played") });
            let why = if self.engine.borrow().as_ref().is_some_and(|e| e.mpv().is_some()) {
                t!("The file is damaged, or of a kind that nobody here can read.\n\n{error}", error)
            } else {
                t!("A part that reads this format may be missing. Install {packages} and open it again. If you have it, the file is damaged.\n\n{error}", packages = packages(), error)
            };
            page.set_description(Some(&glib::markup_escape_text(&why)));
        }
        self.stage.set_visible_child_name("why");
        self.set_kind(false);
        self.bar.set_visible(false);
        self.barred.set(None);
        self.words.set_visible(false);
        if let Some(frame) = self.frame() {
            frame.stay_awake(false);
        }
    }

    // ---- following the media

    fn playing(self: &Rc<Self>) {
        let Some(media) = self.media() else { return };
        let on = media.is_playing();
        self.play.set_icon_name(if on { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        if let Some(frame) = self.frame() {
            frame.stay_awake(on && media.has_video());
        }
        self.stir();
    }

    fn moved(&self) {
        let Some(media) = self.media() else { return };
        let (now, all) = (self.aim.get().unwrap_or(media.timestamp()), media.duration());
        if let Some(part) = self.round.get().filter(|p| now >= p.to && media.is_playing() && self.aim.get().is_none()) {
            return self.seek(part.from);
        }
        // Nobody sees them move while they are away.
        if self.barred.get().is_none_or(|b| b.0) {
            self.quiet.set(true);
            self.line.set_long(all);
            self.line.scale.set_value(now as f64);
            self.quiet.set(false);
            let text = if all > 0 { format!("{} / {}", clock(now), clock(all)) } else { clock(now) };
            if self.time.label() != text {
                self.time.set_label(&text);
            }
        }
        let said = self.said.borrow();
        let words = self.saying.get().and_then(|i| subtitles::at(&said.get(i)?.1, now / 1000 - self.late.get())).unwrap_or_default();
        if self.words.label() != words {
            self.words.set_label(words);
        }
        self.words.set_visible(!words.is_empty() && self.has_film());
    }

    fn ended(self: &Rc<Self>) {
        if self.again.is_active() {
            return;
        }
        let Some(frame) = self.frame() else { return };
        let (all, at) = frame.neighbours();
        // Not from within the media's own signal, which still needs it.
        glib::idle_add_local_once(move || if at + 1 < all.len() {
            frame.go_to(Some(at + 1));
        });
    }

    fn seek(&self, to: i64) {
        let Some(media) = self.media() else { return };
        let to = to.clamp(0, (media.duration() - SECOND / 10).max(0));
        self.aim.set(Some(to));
        // One jump at a time, and then to where the pointer is by then.
        if media.is_seeking() { self.later.set(true) } else { media.seek(to) }
        self.moved();
    }

    /// A jump is over.
    fn arrived(&self, media: &gtk::MediaStream) {
        if let Some(to) = self.aim.get().filter(|_| self.later.take()) {
            media.seek(to);
        } else if self.settle.borrow().is_none() {
            self.aim.set(None);
        }
    }

    /// The line is dragged: shows roughly that place at once, and exactly that one as soon as it stands still.
    fn drag(self: &Rc<Self>, to: i64) {
        let Some(media) = self.media() else { return };
        let to = to.clamp(0, (media.duration() - SECOND / 10).max(0));
        if !self.engine.borrow().as_ref().is_some_and(|e| e.glance(to)) {
            return self.seek(to);
        }
        self.aim.set(Some(to));
        if let Some(before) = self.settle.take() {
            before.remove();
        }
        self.settle.replace(Some(glib::timeout_add_local_once(SETTLE, glib::clone!(#[weak(rename_to = player)] self, move || {
            player.settle.take();
            if let Some(to) = player.aim.get() {
                player.seek(to);
            }
        }))));
        self.moved();
    }

    fn seek_by(self: &Rc<Self>, seconds: i64) {
        if self.media().is_some() {
            self.seek(self.now() + seconds * SECOND);
            self.stir();
        }
    }

    // ---- controls that come and go

    /// Says for a moment what a key has done.
    fn tell(self: &Rc<Self>, text: &str) {
        self.told.set_label(text);
        self.told.set_visible(true);
        if self.told_at.replace(Some(Instant::now())).is_none() {
            self.untell(WORD);
        }
    }

    fn untell(self: &Rc<Self>, wait: Duration) {
        // Longer words take longer to read.
        let stays = WORD + Duration::from_millis(30) * self.told.label().chars().count() as u32;
        glib::timeout_add_local_once(wait, glib::clone!(#[weak(rename_to = player)] self, move || {
            let left = player.told_at.get().map_or(Duration::ZERO, |t| stays.saturating_sub(t.elapsed()));
            if left.is_zero() {
                player.told_at.set(None);
                player.told.set_visible(false);
            } else {
                player.untell(left);
            }
        }));
    }

    fn show_bar(&self, on: bool) {
        let low = on && self.body.has_css_class("dark-stage");
        if self.barred.replace(Some((on, low))) == Some((on, low)) {
            return;
        }
        self.bar.set_visible(true);
        if on { self.bar.remove_css_class("away") } else { self.bar.add_css_class("away") }
        self.bar.set_can_target(on);
        if let Some(frame) = self.frame() {
            frame.show_top(on);
        }
        if low { self.words.add_css_class("raised") } else { self.words.remove_css_class("raised") }
        self.over.set_cursor_from_name((!on).then_some("none"));
        self.lift_words();
        if on {
            self.moved();
        } else {
            self.line.leave();
        }
    }

    /// Subtitles stand above the controls while those are there.
    fn lift_words(&self) {
        let low = self.barred.get().is_some_and(|b| b.1);
        if let Some(mpv) = self.engine.borrow().as_ref().and_then(|e| e.mpv()) {
            // The part of the picture that the controls lie over, in percent.
            let (w, h) = (f64::from(self.stage.width()), f64::from(self.stage.height()));
            let shown = if mpv.intrinsic_aspect_ratio() > 0.0 { (w / mpv.intrinsic_aspect_ratio()).min(h) } else { h };
            let under = (f64::from(self.bar.height()) - (h - shown) / 2.0).max(0.0);
            mpv.set("sub-pos", &format!("{:.0}", if low && shown > 0.0 { (100.0 - under / shown * 100.0).max(40.0) } else { 100.0 }));
        }
    }

    /// The pointer moved, or a key was pressed.
    fn stir(self: &Rc<Self>) {
        self.stirred.set(Some(Instant::now()));
        if self.stage.visible_child_name().is_some_and(|n| n == "why") {
            return;
        }
        self.show_bar(true);
        if !self.resting.replace(true) {
            self.rest(REST);
        }
    }

    /// One look at the clock every now and then, however often the pointer moves.
    fn rest(self: &Rc<Self>, wait: Duration) {
        glib::timeout_add_local_once(wait, glib::clone!(#[weak(rename_to = player)] self, move || {
            let left = player.stirred.get().map_or(Duration::ZERO, |t| REST.saturating_sub(t.elapsed()));
            if !left.is_zero() {
                return player.rest(left);
            }
            let busy = [&player.speed, &player.tracks, &player.chapters, &player.tools].iter().any(|b| b.is_active()) || player.bar.state_flags().contains(gtk::StateFlags::PRELIGHT) || player.frame().is_some_and(|f| f.at_top());
            let playing = player.media().is_some_and(|m| m.is_playing()) && player.body.has_css_class("dark-stage");
            if playing && busy {
                return player.rest(REST);
            }
            player.resting.set(false);
            if playing {
                player.show_bar(false);
            }
        }));
    }

    // ---- menus

    fn fill_tracks(&self) {
        let (sounds, inside) = self.engine.borrow().as_ref().map(|e| e.tracks()).unwrap_or_default();
        let own = self.engine.borrow().as_ref().is_some_and(|e| e.mpv().is_some());
        let film = self.has_film();
        let path = self.entry.borrow().path();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let name = |t: &engine::Track, i: usize| {
            let language = t.language.as_deref().filter(|l| !l.is_empty() && *l != "und").map(tongues::name);
            // A file beside the film is called like it.
            let title = t.title.clone().filter(|title| language.is_none() || !title.starts_with(&stem));
            match (title, language) {
                (Some(title), Some(language)) if !title.to_lowercase().contains(&language.to_lowercase()) => format!("{language}: {title}"),
                (Some(one), _) | (None, Some(one)) => one,
                (None, None) => t!("Track {number}", number = i + 1),
            }
        };
        let mut words: Vec<(String, i32)> = vec![];
        if film || !self.said.borrow().is_empty() {
            // Told apart by the number: with GStreamer those inside the film count from 1000.
            words.extend(self.said.borrow().iter().enumerate().map(|(i, (label, _))| (if label.is_empty() { t!("File beside the film").to_owned() } else { tongues::name(label) }, i as i32)));
            words.extend(inside.iter().enumerate().map(|(i, t)| if own { (name(t, i), t.index) } else { (t!("{name} (in the film)", name = name(t, i)), 1000 + t.index) }));
        }
        let heard: Vec<(String, i32)> = if sounds.len() > 1 { sounds.iter().enumerate().map(|(i, t)| (name(t, i), t.index)).collect() } else { vec![] };
        let state = |name: &str, value: i32| if let Some(a) = self.actions.lookup_action(name).and_downcast::<gio::SimpleAction>() {
            a.set_state(&value.to_variant());
        };
        if own {
            state("words", inside.iter().find(|t| t.chosen).map_or(-1, |t| t.index));
        } else if let Some(saying) = self.saying.get() {
            state("words", saying as i32);
        }
        if let Some(sound) = sounds.iter().find(|s| s.chosen) {
            state("sound", sound.index);
        }
        self.tracks.set_visible(film || !words.is_empty() || !heard.is_empty());
        let offer: Vec<_> = words.iter().chain([&(String::new(), i32::from(film))]).chain(&heard).cloned().collect();
        // The menu may be open.
        if self.offered.replace(offer.clone()) == offer && self.tracks.menu_model().is_some() {
            return;
        }
        let menu = gio::Menu::new();
        let part = |title: &str, action: &str, items: Vec<(String, i32)>| {
            let part = gio::Menu::new();
            for (label, target) in items {
                let item = gio::MenuItem::new(Some(&label), None);
                item.set_action_and_target_value(Some(action), Some(&target.to_variant()));
                part.append_item(&item);
            }
            menu.append_section(Some(title), &part);
            part
        };
        if film {
            let any = !words.is_empty();
            if any {
                words.insert(0, (t!("None").to_owned(), -1));
            }
            let part = part(t!("Subtitles"), "read.words", words);
            part.append_item(&entry_with_key(t!("Add a file…"), "read.add-words", ""));
            if any {
                part.append_item(&entry_with_key(t!("Show them earlier"), "read.words-earlier", "g"));
                part.append_item(&entry_with_key(t!("Show them later"), "read.words-later", "h"));
            }
        }
        if !heard.is_empty() {
            part(t!("Sound"), "read.sound", heard);
        }
        if own && film {
            let part = gio::Menu::new();
            part.append(Some(t!("Quiet parts louder")), Some("read.even"));
            menu.append_section(None, &part);
        }
        self.tracks.set_menu_model(Some(&menu));
    }

    fn set_words(&self, which: i32) {
        let own = self.engine.borrow().as_ref().is_some_and(|e| e.mpv().is_some());
        self.saying.set(usize::try_from(which).ok().filter(|w| !own && *w < 1000));
        if let Some(engine) = &*self.engine.borrow() {
            let inside = if own { (which >= 0).then_some(which) } else { (which >= 1000).then_some(which - 1000) };
            engine.set_words(inside);
        }
        if let Some(a) = self.actions.lookup_action("words").and_downcast::<gio::SimpleAction>() {
            a.set_state(&which.to_variant());
        }
        self.moved();
    }

    /// Off, or the first ones there are.
    fn toggle_words(self: &Rc<Self>) {
        let on = self.actions.action_state("words").and_then(|s| s.get::<i32>()).is_some_and(|w| w >= 0);
        let first = self.offered.borrow().iter().take_while(|o| !o.0.is_empty()).map(|o| o.1).next();
        match first {
            _ if on => {
                self.set_words(-1);
                self.tell(t!("No subtitles"));
            }
            Some(first) => {
                self.set_words(first);
                self.tell(t!("Subtitles"));
            }
            None => self.tell(t!("There are no subtitles")),
        }
    }

    fn move_words(self: &Rc<Self>, by: i64) {
        self.late.set(self.late.get() + by);
        let late = self.late.get() as f64 / 1000.0;
        if let Some(mpv) = self.engine.borrow().as_ref().and_then(|e| e.mpv()) {
            mpv.set("sub-delay", &late.to_string());
        }
        self.moved();
        self.tell(&match self.late.get() {
            0 => t!("Subtitles as they are").to_owned(),
            l if l > 0 => t!("Subtitles {seconds} s later", seconds = late),
            _ => t!("Subtitles {seconds} s earlier", seconds = -late),
        });
    }

    fn add_words(self: &Rc<Self>, file: PathBuf) {
        if let Some(mpv) = self.engine.borrow().as_ref().and_then(|e| e.mpv()) {
            return match file.to_str() {
                Some(file) => mpv.command(0, &["sub-add", file, "select"]),
                None => self.tell(t!("This file could not be read")),
            };
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let lines = gio::spawn_blocking(move || subtitles::read(&words_of(&file))).await.unwrap_or_default();
            if lines.is_empty() {
                return player.tell(t!("There are no subtitles in this file"));
            }
            player.said.borrow_mut().push((name, lines));
            player.fill_tracks();
            player.set_words(player.said.borrow().len() as i32 - 1);
        }));
    }

    fn choose_words(self: &Rc<Self>) {
        let Some(frame) = self.frame() else { return };
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(t!("Subtitles")));
        WORDS.iter().for_each(|ending| filter.add_suffix(ending));
        let filters = gio::ListStore::from_iter([filter]);
        let folder = self.entry.borrow().path().parent().map(gio::File::for_path);
        let dialog = gtk::FileDialog::builder().title(t!("Subtitles")).filters(&filters).modal(true).build();
        dialog.set_initial_folder(folder.as_ref());
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            if let Some(file) = dialog.open_future(Some(&frame.window)).await.ok().and_then(|f| f.path()) {
                player.add_words(file);
            }
        }));
    }

    /// What the button with the scissors and a right click offer.
    fn film_menu(&self, song: bool) -> gio::Menu {
        let menu = gio::Menu::new();
        let part = |items: &[(&str, &str, &str)]| {
            let part = gio::Menu::new();
            items.iter().for_each(|(label, action, key)| part.append_item(&entry_with_key(label, action, key)));
            menu.append_section(None, &part);
        };
        if !song {
            part(&[(t!("Save this picture"), "read.still", "s"), (t!("Copy this picture"), "read.copy", "<Ctrl>c"), (t!("One picture back"), "read.step-back", "comma"), (t!("One picture on"), "read.step-on", "period")]);
        }
        part(&[(t!("Begin a part here"), "read.part-from", "i"), (t!("End the part here"), "read.part-to", "o"), (t!("Save the part…"), "read.part-save", "e"), (t!("Forget the part"), "read.part-none", "x")]);
        if !song {
            part(&[(t!("Save the sound alone"), "read.sound-save", "")]);
            let turns = self.engine.borrow().as_ref().is_some_and(|e| e.mpv().is_some());
            part(&[(t!("Fill the window"), "read.fill", "z"), (t!("Turn right"), "read.turn", "t")][..if turns { 2 } else { 1 }]);
        }
        let speeds = gio::Menu::new();
        speeds.append_submenu(Some(t!("Speed")), &speed_menu());
        menu.append_section(None, &speeds);
        part(&[(t!("Play it again and again"), "read.again", "r"), (t!("Other files of this folder"), "read.list", "p")]);
        part(&[(t!("Very small window"), "read.small", "w"), (t!("About this file"), "read.facts", "d")][usize::from(song)..]);
        menu
    }

    fn set_speed(self: &Rc<Self>, speed: f64) {
        self.rate.set(speed);
        if let Some(engine) = &*self.engine.borrow() {
            engine.set_speed(speed);
        }
        if let Some(action) = self.actions.lookup_action("speed").and_downcast::<gio::SimpleAction>() {
            action.set_state(&speed.to_variant());
        }
        if speed == 1.0 { self.speed.remove_css_class("accent") } else { self.speed.add_css_class("accent") }
        self.tell(&if speed == 1.0 { t!("Usual speed").to_owned() } else { format!("{speed} ×") });
        if let Some(frame) = self.frame() {
            frame.refresh();
        }
    }

    /// Beside the player, or below it where the window is too narrow for both.
    fn show_list(&self, on: bool) {
        if on == self.aside.reveals_child() {
            return;
        }
        if on {
            let narrow = self.body.width() < 640;
            self.body.set_orientation(if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            self.aside.set_transition_type(if narrow { gtk::RevealerTransitionType::SlideDown } else { gtk::RevealerTransitionType::SlideLeft });
            // There it reaches up to the buttons of the window.
            if narrow { self.aside.remove_css_class("beside") } else { self.aside.add_css_class("beside") }
            if let Some(list) = self.aside.child() {
                list.set_width_request(if narrow { -1 } else { 260 });
            }
        }
        if self.body.orientation() == gtk::Orientation::Vertical && let Some(frame) = self.frame() {
            frame.grow(if on { self.list.measure(gtk::Orientation::Vertical, self.body.width()).1.clamp(60, LIST) } else { 0 });
        }
        self.aside.set_reveal_child(on);
    }

    fn fill_list(&self) {
        let Some(frame) = self.frame() else { return };
        let (all, at) = frame.neighbours();
        self.list.remove_all();
        // shortcut: a list box makes a row for every file, so it stops at 500 around this one; use a list view when folders of songs are larger.
        let first = at.saturating_sub(250);
        for (i, entry) in all.iter().enumerate().skip(first).take(500) {
            let line = gtk::Box::builder().spacing(10).build();
            line.append(&gtk::Image::from_icon_name(if is_film(entry) { "video-x-generic-symbolic" } else { "audio-x-generic-symbolic" }));
            line.append(&gtk::Label::builder().label(entry.display_name()).tooltip_text(entry.display_name()).ellipsize(pango::EllipsizeMode::Middle).xalign(0.0).hexpand(true).build());
            let row = gtk::ListBoxRow::builder().child(&line).build();
            self.list.append(&row);
            if i == at {
                self.list.select_row(Some(&row));
            }
        }
    }

    // ---- keys and buttons

    fn connect(self: &Rc<Self>) {
        let add = |name: &str, run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[weak(rename_to = player)] self, move |_, _| run(&player)));
            self.actions.add_action(&action);
        };
        add("play", Self::toggle);
        add("back", |p| p.seek_by(-10));
        add("on", |p| p.seek_by(10));
        add("list", |p| p.show_list(!p.aside.reveals_child()));
        add("still", Self::save_picture);
        add("copy", Self::copy_picture);
        add("step-back", |p| p.step_picture(false));
        add("step-on", |p| p.step_picture(true));
        add("part-from", |p| p.mark(false));
        add("part-to", |p| p.mark(true));
        add("part-save", Self::ask_part);
        add("part-none", |p| p.set_part((None, None)));
        add("sound-save", Self::take_sound);
        add("turn", |p| p.turn());
        add("small", Self::shrink);
        add("add-words", Self::choose_words);
        add("words-earlier", |p| p.move_words(-SHIFT));
        add("words-later", |p| p.move_words(SHIFT));
        let switch = |name: &str, run: fn(&Rc<Self>, bool)| {
            let action = gio::SimpleAction::new_stateful(name, None, &false.to_variant());
            action.connect_activate(glib::clone!(#[weak(rename_to = player)] self, move |action, _| {
                let on = !action.state().and_then(|s| s.get()).unwrap_or(false);
                action.set_state(&on.to_variant());
                run(&player, on);
            }));
            self.actions.add_action(&action);
        };
        switch("fill", |p, on| p.fill_window(on));
        switch("facts", Self::show_facts);
        switch("again", |p, on| p.again.set_active(on));
        switch("even", |p, on| if let Some(mpv) = p.engine.borrow().as_ref().and_then(|e| e.mpv()) {
            mpv.set("af", if on { "lavfi=[dynaudnorm=f=250:g=11:p=0.9:m=8]" } else { "" });
        });
        self.chapters.connect_active_notify(glib::clone!(#[weak(rename_to = player)] self, move |b| if b.is_active() {
            player.point_out_chapter();
        }));
        self.play.set_action_name(Some("read.play"));
        let choose = |name: &str, first: glib::Variant, run: fn(&Rc<Self>, &glib::Variant)| {
            let action = gio::SimpleAction::new_stateful(name, Some(first.type_()), &first);
            action.connect_activate(glib::clone!(#[weak(rename_to = player)] self, move |action, value| if let Some(value) = value {
                action.set_state(value);
                run(&player, value);
            }));
            self.actions.add_action(&action);
        };
        choose("speed", 1.0.to_variant(), |p, v| p.set_speed(v.get().unwrap_or(1.0)));
        choose("words", (-1).to_variant(), |p, v| p.set_words(v.get().unwrap_or(-1)));
        choose("sound", 0.to_variant(), |p, v| if let (Some(engine), Some(i)) = (&*p.engine.borrow(), v.get()) {
            engine.set_sound(i);
        });
        choose("chapter", (-1).to_variant(), |p, v| p.go_to_chapter(v.get().unwrap_or(-1)));
        self.speed.set_menu_model(Some(&speed_menu()));
        self.again.connect_toggled(glib::clone!(#[weak(rename_to = player)] self, move |b| {
            if let Some(action) = player.actions.lookup_action("again").and_downcast::<gio::SimpleAction>() {
                action.set_state(&b.is_active().to_variant());
            }
            if let Some(media) = player.media() {
                media.set_loop(b.is_active());
                player.repeat_part();
            }
        }));
        self.line.scale.connect_change_value(glib::clone!(#[weak(rename_to = player)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, _, to| {
            if !player.quiet.get() {
                player.drag(to as i64);
            }
            glib::Propagation::Stop
        }));
        self.louder.connect_value_changed(glib::clone!(#[weak(rename_to = player)] self, move |s| player.set_volume(s.value())));
        self.mute.connect_clicked(glib::clone!(#[weak(rename_to = player)] self, move |_| player.toggle_sound()));
        self.set_volume(self.louder.value());

        // The time under the pointer.
        let over = gtk::EventControllerMotion::new();
        over.connect_motion(glib::clone!(#[weak(rename_to = player)] self, move |_, x, _| player.line.point(x, &player.over)));
        over.connect_leave(glib::clone!(#[weak(rename_to = player)] self, move |_| player.line.leave()));
        self.line.scale.add_controller(over);
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        wheel.connect_scroll(glib::clone!(#[weak(rename_to = player)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, dx, dy| {
            if dx.abs() > dy.abs() {
                player.seek(player.now() + (dx * 2.0 * SECOND as f64) as i64);
            } else {
                player.make_louder(-dy * 0.05);
            }
            player.stir();
            glib::Propagation::Stop
        }));
        self.stage.add_controller(wheel);
        ui::on_context(&self.stage, glib::clone!(#[weak(rename_to = player)] self, move |at| player.context(at)));

        let motion = gtk::EventControllerMotion::new();
        let last = Cell::new((0.0, 0.0));
        motion.connect_motion(glib::clone!(#[weak(rename_to = player)] self, move |_, x, y| {
            // GTK tells of a motion as well when something below the pointer changes.
            if last.replace((x, y)) != (x, y) {
                player.stir();
            }
        }));
        self.over.add_controller(motion);
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(#[weak(rename_to = player)] self, move |_, times, _, _| {
            player.body.grab_focus();
            if player.stage.visible_child_name().is_some_and(|n| n == "film") {
                // The second click takes back what the first one did.
                player.toggle();
                if times == 2 {
                    player.fullscreen();
                }
            }
        }));
        self.stage.add_controller(click);
        if let Some(frame) = self.frame() {
            frame.carry_by(&self.stage);
        }
        self.list.connect_row_activated(glib::clone!(#[weak(rename_to = player)] self, move |_, row| if let Some(frame) = player.frame() {
            let first = frame.neighbours().1.saturating_sub(250);
            // The rows were counted from where the list began when it was filled, which is around the same file.
            frame.go_to(Some(first + row.index() as usize));
        }));
        self.connect_keys();
    }

    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(#[weak(rename_to = player)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            if mods.contains(gdk::ModifierType::CONTROL_MASK) && !mods.contains(gdk::ModifierType::SHIFT_MASK) && key == gdk::Key::c && player.has_film() {
                player.copy_picture();
                return glib::Propagation::Stop;
            }
            if mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) {
                return glib::Propagation::Proceed;
            }
            let faster = |by: isize| {
                let at = SPEEDS.iter().position(|s| *s == player.rate.get()).unwrap_or(3);
                if player.engine.borrow().is_some() {
                    player.set_speed(SPEEDS[at.saturating_add_signed(by).min(SPEEDS.len() - 1)]);
                }
            };
            let digit = key.to_unicode().and_then(|c| c.to_digit(10));
            match key {
                gdk::Key::space | gdk::Key::k | gdk::Key::AudioPlay | gdk::Key::AudioPause => player.toggle(),
                gdk::Key::Left => player.seek_by(-5),
                gdk::Key::Right => player.seek_by(5),
                gdk::Key::j => player.seek_by(-10),
                gdk::Key::l => player.seek_by(10),
                gdk::Key::Up => player.make_louder(0.05),
                gdk::Key::Down => player.make_louder(-0.05),
                gdk::Key::m => player.toggle_sound(),
                gdk::Key::f => player.fullscreen(),
                gdk::Key::r => player.again.set_active(!player.again.is_active()),
                gdk::Key::p => player.show_list(!player.aside.reveals_child()),
                gdk::Key::less | gdk::Key::bracketleft => faster(-1),
                gdk::Key::greater | gdk::Key::bracketright => faster(1),
                gdk::Key::BackSpace => player.set_speed(1.0),
                gdk::Key::c => player.toggle_words(),
                gdk::Key::g => player.move_words(-SHIFT),
                gdk::Key::h => player.move_words(SHIFT),
                gdk::Key::comma => player.step_picture(false),
                gdk::Key::period => player.step_picture(true),
                gdk::Key::s => player.save_picture(),
                gdk::Key::i => player.mark(false),
                gdk::Key::o => player.mark(true),
                gdk::Key::e => player.ask_part(),
                gdk::Key::x => player.set_part((None, None)),
                gdk::Key::n => player.turn_chapter(true),
                gdk::Key::b => player.turn_chapter(false),
                gdk::Key::t => player.turn(),
                gdk::Key::w => player.shrink(),
                gdk::Key::z => player.actions.activate_action("fill", None),
                gdk::Key::d => player.actions.activate_action("facts", None),
                gdk::Key::Page_Down | gdk::Key::AudioNext => player.step(1),
                gdk::Key::Page_Up | gdk::Key::AudioPrev => player.step(-1),
                gdk::Key::Home => player.seek(0),
                gdk::Key::End => player.seek(i64::MAX),
                _ if digit.is_some() => if let Some(media) = player.media() {
                    player.seek(media.duration() / 10 * i64::from(digit.unwrap_or(0)));
                },
                _ => return glib::Propagation::Proceed,
            }
            player.stir();
            glib::Propagation::Stop
        }));
        self.body.add_controller(keys);
    }

    fn toggle(self: &Rc<Self>) {
        let Some(media) = self.media() else { return };
        if media.is_ended() {
            media.seek(0);
        }
        if media.is_playing() { media.pause() } else { media.play() }
    }

    fn make_louder(self: &Rc<Self>, by: f64) {
        self.louder.set_value((self.louder.value() + by).clamp(0.0, 1.0));
        self.tell(&t!("Volume {percent} %", percent = (self.louder.value() * 100.0).round()));
    }

    fn context(&self, at: Option<(f64, f64)>) {
        if self.stage.visible_child_name().is_none_or(|n| n == "why") {
            return;
        }
        let popover = gtk::PopoverMenu::from_model(Some(&self.film_menu(!self.has_film())));
        popover.set_parent(&self.over);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        if let Some((x, y)) = at {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        }
        // The chosen action runs after "closed", so the popover has to outlive it.
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        popover.popup();
    }

    fn fullscreen(&self) {
        if let Some(frame) = self.frame() {
            frame.window.set_fullscreened(!frame.window.is_fullscreen());
        }
    }

    fn shrink(self: &Rc<Self>) {
        if let (Some(frame), Some(media)) = (self.frame(), self.media().filter(|_| self.has_film())) {
            self.show_list(false);
            frame.shrink((media.intrinsic_width(), media.intrinsic_height()));
        }
    }

    fn step(&self, by: isize) {
        if let Some(frame) = self.frame() {
            let at = frame.neighbours().1.checked_add_signed(by);
            frame.go_to(at);
        }
    }

    fn set_volume(&self, to: f64) {
        if let Some(media) = self.media() {
            media.set_volume(cubic(to));
            media.set_muted(to == 0.0);
        }
        self.mute.set_icon_name(match to {
            0.0 => "audio-volume-muted-symbolic",
            v if v < 0.34 => "audio-volume-low-symbolic",
            v if v < 0.67 => "audio-volume-medium-symbolic",
            _ => "audio-volume-high-symbolic",
        });
    }

    fn toggle_sound(&self) {
        let now = self.louder.value();
        self.louder.set_value(if now > 0.0 {
            // Kept for the way back.
            settings::update(|s| s.viewer_volume = now);
            0.0
        } else {
            settings::get().viewer_volume.max(0.1)
        });
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static LAST: RefCell<Weak<Player>> = const { RefCell::new(Weak::new()) };
}

/// As if the pointer were over the line.
#[cfg(debug_assertions)]
pub fn point(part: f64) {
    if let Some(player) = LAST.with_borrow(Weak::upgrade) {
        player.line.point(part * f64::from(player.line.scale.width()), &player.over);
    }
}

/// Pulls the line to a place, gives the player a file, or says where it is. For the test script.
#[cfg(debug_assertions)]
pub fn player(does: &str, with: &str) {
    let Some(player) = LAST.with_borrow(Weak::upgrade) else { return eprintln!("script: no player") };
    let Some(media) = player.media() else { return eprintln!("script: nothing plays") };
    match does {
        "pull" => player.drag((with.parse::<f64>().expect("0 to 1") * media.duration() as f64) as i64),
        "give" => println!("taken: {}", player.takes(&[with.into()])),
        _ => println!("player: {:.3} s of {:.3}, {}, part {:?}", media.timestamp() as f64 / 1e6, media.duration() as f64 / 1e6, if media.is_playing() { "plays" } else { "stands" }, player.marked()),
    }
}

/// Measures how smoothly the film opened last plays. For the test script.
#[cfg(debug_assertions)]
pub async fn watch(window: &gtk::Window, long: Duration) {
    let Some(player) = LAST.with_borrow(Weak::upgrade) else { return };
    let (Some(media), Some(clock)) = (player.media(), window.frame_clock()) else { return eprintln!("script: no film") };
    let used = || {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let part = |n: usize| stat.rsplit(')').next().and_then(|s| s.split_whitespace().nth(n)?.parse::<f64>().ok()).unwrap_or(0.0);
        part(11) + part(12)
    };
    // When each picture came, and how long the interface thread worked for each frame of the window.
    let came = Rc::new(RefCell::new(vec![]));
    let work = Rc::new(RefCell::new(vec![]));
    let begun = Rc::new(Cell::new(None));
    let new = media.connect_invalidate_contents(glib::clone!(#[strong] came, move |_| came.borrow_mut().push(std::time::Instant::now())));
    let begin = clock.connect_before_paint(glib::clone!(#[strong] begun, move |_| begun.set(Some(std::time::Instant::now()))));
    let end = clock.connect_after_paint(glib::clone!(#[strong] work, move |_| work.borrow_mut().extend(begun.take().map(|t: std::time::Instant| t.elapsed().as_micros()))));
    let (cpu, at, since) = (used(), media.timestamp(), std::time::Instant::now());
    glib::timeout_future(long).await;
    let took = since.elapsed().as_secs_f64();
    let cpu = (used() - cpu) / took;
    media.disconnect(new);
    clock.disconnect(begin);
    clock.disconnect(end);
    let mut gaps: Vec<_> = came.borrow().windows(2).map(|w| (w[1] - w[0]).as_micros()).collect();
    let mut work = work.take();
    gaps.sort_unstable();
    work.sort_unstable();
    let at_part = |list: &[u128], part: f64| list.get((list.len() as f64 * part) as usize).copied().unwrap_or(0) as f64 / 1000.0;
    let mpv = player.engine.borrow().as_ref().and_then(|e| e.mpv().cloned());
    let said = match &mpv {
        Some(mpv) => mpv.ask(&["hwdec-current", "estimated-vf-fps", "container-fps", "frame-drop-count", "vo-delayed-frame-count", "decoder-frame-drop-count"]).await,
        None => vec![],
    };
    let said = |at: usize| said.get(at).cloned().flatten().unwrap_or_else(|| "?".into());
    println!("film: {} engine, decoder {}, {} of {} fps wanted, {:.1} pictures/s, gap median {:.1} ms p99 {:.1} ms worst {:.1} ms, window frames {}, work per frame median {:.2} ms p99 {:.2} ms, processor {cpu:.0}% of a core, played {:.2} s in {took:.2} s, dropped {} late {} by decoder {}",
        if mpv.is_some() { "mpv" } else { "gstreamer" }, said(0), said(1), said(2), came.borrow().len() as f64 / took,
        at_part(&gaps, 0.5), at_part(&gaps, 0.99), at_part(&gaps, 1.0f64.next_down()), work.len(), at_part(&work, 0.5), at_part(&work, 0.99), (media.timestamp() - at) as f64 / SECOND as f64,
        said(3), said(4), said(5));
}

/// Ears count in powers: the middle of the line should sound half as loud.
fn cubic(v: f64) -> f64 {
    v * v * v
}

/// The words of a subtitle file, in whatever encoding it is written.
fn words_of(file: &Path) -> String {
    let mut bytes = vec![];
    if let Ok(file) = std::fs::File::open(file) {
        let _ = file.take(4 << 20).read_to_end(&mut bytes);
    }
    obsidra_core::text::detect(&bytes, true).map(|c| obsidra_core::text::decode(&bytes, c).0).unwrap_or_default()
}

impl Reader for Player {
    fn widget(&self) -> gtk::Widget {
        self.body.clone().upcast()
    }

    fn can(&self) -> Can {
        Can::default()
    }

    fn facts(&self) -> String {
        let speed = if self.rate.get() == 1.0 { String::new() } else { format!("  ·  {} ×", self.rate.get()) };
        let size = self.media().filter(|m| m.has_video()).map(|m| (m.intrinsic_width(), m.intrinsic_height())).filter(|s| s.0 > 0);
        let size = size.map_or(String::new(), |(w, h)| format!("{w} × {h}  ·  "));
        format!("{size}{}{speed}", obsidra_core::format::size(self.entry.borrow().size))
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        let menu = gio::Menu::new();
        menu.append(Some(t!("Other files of this folder")), Some("read.list"));
        Some((menu, self.actions.clone()))
    }

    fn dresses(&self) -> bool {
        true
    }

    fn go_on(&self, entry: &Arc<Entry>) -> bool {
        let mime = crate::icons::mime(entry);
        let Some(me) = self.me.upgrade().filter(|_| kind_of(&entry.display_name(), &mime).is_some_and(|k| k.group == Group::Media)) else { return false };
        self.entry.replace(entry.clone());
        me.load();
        true
    }

    fn takes(&self, files: &[PathBuf]) -> bool {
        let Some(me) = self.me.upgrade().filter(|m| m.has_film()) else { return false };
        let words = |f: &PathBuf| f.extension().is_some_and(|e| WORDS.iter().any(|w| e.eq_ignore_ascii_case(w)));
        let all = !files.is_empty() && files.iter().all(words);
        if all {
            files.iter().for_each(|f| me.add_words(f.clone()));
        }
        all
    }

    fn neighbours(&self) {
        self.fill_list();
    }

    fn leave(&self) {
        let volume = self.louder.value();
        if volume > 0.0 && volume != settings::get().viewer_volume {
            settings::update(|s| s.viewer_volume = volume);
        }
        self.stop();
    }
}
