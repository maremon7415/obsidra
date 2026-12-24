//! What can be done with a film besides watching it: its pictures one by one, parts of it, chapters, and what it is made of.

use super::{Player, SECOND, clock, is_film};
use crate::{bundle, dbus};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::film::{self, Part, Way};
use obsidra_core::{Cancel, format, t, tn};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const WAYS: [Way; 4] = [Way::Copy, Way::Exact, Way::Sound, Way::Gif];

/// The folder of the film, or another one when nothing can be written there.
fn place_for(film: &Path, else_in: glib::UserDirectory) -> PathBuf {
    let may = |dir: &Path| {
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: a string that ends in NUL.
        std::ffi::CString::new(dir.as_os_str().as_bytes()).is_ok_and(|d| unsafe { libc::access(d.as_ptr(), libc::W_OK) } == 0)
    };
    film.parent().filter(|d| may(d)).map(Path::to_owned).or_else(|| glib::user_special_dir(else_in)).unwrap_or_else(glib::home_dir)
}

impl Player {
    fn path(&self) -> PathBuf {
        self.entry.borrow().path()
    }

    /// Where the film stands, or is about to.
    pub(super) fn now(&self) -> i64 {
        self.aim.get().or_else(|| self.media().map(|m| m.timestamp())).unwrap_or(0)
    }

    pub(super) fn has_film(&self) -> bool {
        self.stage.visible_child_name().is_some_and(|n| n == "film")
    }

    // ---- one picture at a time

    pub(super) fn step_picture(&self, on: bool) {
        let Some(media) = self.media().filter(|_| self.has_film()) else { return };
        media.pause();
        match self.engine.borrow().as_ref().and_then(|e| e.mpv()) {
            Some(mpv) => mpv.command(0, &[if on { "frame-step" } else { "frame-back-step" }]),
            // Of the 25 a second that most films have at least.
            None => self.seek(self.now() + if on { SECOND / 25 } else { -SECOND / 25 }),
        }
    }

    pub(super) fn save_picture(self: &Rc<Self>) {
        if !self.has_film() {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            let (path, at) = (player.path(), player.now());
            let dir = place_for(&path, glib::UserDirectory::Pictures);
            let made = match player.shot(&dir).await {
                Some(shot) => gio::spawn_blocking(move || {
                    let placed = film::place_picture(&shot, &path, at, &dir);
                    if placed.is_err() {
                        _ = std::fs::remove_file(&shot);
                    }
                    placed
                }).await,
                None => gio::spawn_blocking(move || film::picture(&path, at, &dir, &Cancel::default())).await,
            };
            player.made(made.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem.")))));
        }));
    }

    pub(super) fn copy_picture(self: &Rc<Self>) {
        if !self.has_film() {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            let dir = glib::user_runtime_dir();
            let file = match player.shot(&dir).await {
                Some(shot) => Ok(shot),
                None => {
                    let (path, at) = (player.path(), player.now());
                    gio::spawn_blocking(move || film::picture(&path, at, &dir, &Cancel::default())).await.unwrap_or_else(|_| Err(anyhow::anyhow!("")))
                }
            };
            let texture = gio::spawn_blocking(move || {
                let texture = file.as_ref().ok().and_then(|f| gdk::Texture::from_filename(f).ok());
                if let Ok(file) = file {
                    _ = std::fs::remove_file(file);
                }
                texture
            }).await.ok().flatten();
            match texture {
                Some(texture) => {
                    player.body.clipboard().set_texture(&texture);
                    player.tell(t!("Picture copied"));
                }
                None => player.tell(t!("This picture could not be copied")),
            }
        }));
    }

    /// The picture on the screen in its full size, in a hidden file of `dir`. None when the player can't do that.
    async fn shot(&self, dir: &Path) -> Option<PathBuf> {
        let mpv = self.engine.borrow().as_ref().and_then(|e| e.mpv()).cloned()?;
        let file = dir.join(format!(".obsidra-{}-{}.png", std::process::id(), glib::monotonic_time()));
        let done = mpv.order(&["screenshot-to-file", file.to_str()?, "video"]).await;
        done.then_some(file)
    }

    /// Says where something new is, and leads there.
    fn made(&self, made: anyhow::Result<PathBuf>) {
        let Some(frame) = self.frame() else { return };
        match made {
            Ok(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let toast = adw::Toast::builder().title(t!("Saved as “{name}”", name)).use_markup(false).button_label(t!("Show")).build();
                toast.connect_button_clicked(glib::clone!(#[weak] frame, move |_| if let Some(app) = frame.app() {
                    let window = crate::front_window(&app);
                    dbus::reveal(&window, vec![path.clone()]);
                    window.present();
                }));
                frame.show_toast(toast);
            }
            Err(e) => {
                let dialog = adw::AlertDialog::new(Some(t!("This could not be saved")), Some(&format!("{e:#}")));
                dialog.add_response("close", t!("Close"));
                dialog.present(Some(&frame.window));
            }
        }
    }

    // ---- a part of it

    pub(super) fn mark(self: &Rc<Self>, end: bool) {
        let now = self.now();
        let (mut from, mut to) = self.part.get();
        // A beginning after the end, or the other way around, starts a new part.
        if end {
            to = Some(now);
            from = from.filter(|f| *f < now);
        } else {
            from = Some(now);
            to = to.filter(|t| *t > now);
        }
        self.set_part((from, to));
        self.tell(&if end { t!("The part ends at {time}", time = clock(now)) } else { t!("The part begins at {time}", time = clock(now)) });
    }

    pub(super) fn set_part(&self, part: (Option<i64>, Option<i64>)) {
        self.part.set(part);
        self.line.set_part(part);
        self.repeat_part();
    }

    /// The marked part, up to the ends of the film where only one side is marked.
    pub(super) fn marked(&self) -> Option<Part> {
        let (from, to) = self.part.get();
        let long = self.media().map_or(0, |m| m.duration());
        (from.is_some() || to.is_some()).then(|| Part { from: from.unwrap_or(0), to: to.unwrap_or(long) }).filter(|p| p.to > p.from)
    }

    /// "Again and again" is about the part when there is one. False when the player has to be sent back by us.
    pub(super) fn repeat_part(&self) {
        let part = self.marked().filter(|_| self.again.is_active());
        let alone = self.engine.borrow().as_ref().is_some_and(|e| e.repeat(part));
        self.round.set(part.filter(|_| !alone));
    }

    pub(super) fn ask_part(self: &Rc<Self>) {
        let (Some(part), Some(frame)) = (self.marked(), self.frame()) else { return self.tell(t!("Mark where the part begins (I) and where it ends (O)")) };
        let film = self.has_film();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let mut first: Option<gtk::CheckButton> = None;
        let choices: Vec<_> = WAYS.into_iter().filter(|w| film || matches!(w, Way::Copy)).map(|way| {
            let (title, about) = match way {
                Way::Copy => (t!("As it is"), t!("Takes a moment and loses nothing. A few players begin up to some seconds earlier.")),
                Way::Exact => (t!("Exactly from there"), t!("Makes the pictures anew, which takes longer.")),
                Way::Sound => (t!("Only the sound"), t!("As it is, without the pictures.")),
                Way::Gif => (t!("Moving picture (GIF)"), t!("Without sound, for messages and web pages.")),
            };
            let check = gtk::CheckButton::builder().valign(gtk::Align::Center).active(self.way.get() == way || first.is_none()).build();
            check.set_group(first.as_ref());
            first.get_or_insert_with(|| check.clone());
            let row = adw::ActionRow::builder().title(title).subtitle(about).activatable_widget(&check).build();
            row.add_prefix(&check);
            list.append(&row);
            (way, check)
        }).collect();
        if let Some((_, check)) = choices.iter().find(|(w, _)| *w == self.way.get()) {
            check.set_active(true);
        }
        let body = t!("{from} to {to}, {length} long", from = clock(part.from), to = clock(part.to), length = clock(part.to - part.from));
        let dialog = adw::AlertDialog::builder().heading(t!("Save this part")).body(body).extra_child(&list).default_response("yes").close_response("no").build();
        dialog.add_responses(&[("no", t!("Cancel")), ("yes", t!("Save"))]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            if dialog.choose_future(Some(&frame.window)).await == "yes"
                && let Some((way, _)) = choices.iter().find(|(_, c)| c.is_active())
            {
                player.way.set(*way);
                player.take(Some(part), *way);
            }
        }));
    }

    pub(super) fn take_sound(self: &Rc<Self>) {
        if self.has_film() {
            self.take(None, Way::Sound);
        }
    }

    fn take(self: &Rc<Self>, part: Option<Part>, way: Way) {
        if self.job.is_visible() {
            return self.tell(t!("Another part is still being saved"));
        }
        if !film::can() {
            return self.tell(t!("Install ffmpeg to take parts out of films"));
        }
        let (path, stop) = (self.path(), Cancel::default());
        let dir = place_for(&path, glib::UserDirectory::Videos);
        self.job_stop.replace(stop.clone());
        self.job_bar.set_fraction(0.0);
        self.job.set_visible(true);
        // It goes on when the window is closed.
        let hold = self.frame().and_then(|f| f.window.application()).map(|a| a.hold());
        let (tell, told) = async_channel::bounded(1);
        let (give, given) = async_channel::bounded(1);
        let stopped = stop.clone();
        // Not the shared pool, which the lists of folders need.
        _ = std::thread::Builder::new().name("film part".into()).spawn(move || {
            let made = film::take(&path, part, way, &dir, &stop, &|p| if p.total > 0 {
                _ = tell.force_send(p.done as f64 / p.total as f64);
            });
            drop(tell);
            _ = give.send_blocking(made);
        });
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = bar)] self.job_bar, async move {
            while let Ok(part) = told.recv().await {
                bar.set_fraction(part);
            }
        }));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            let made = given.recv().await;
            drop(hold);
            player.job.set_visible(false);
            if !stopped.is_cancelled() {
                player.made(made.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem.")))));
            }
        }));
    }

    pub(super) fn build_job(self: &Rc<Self>) {
        self.job.append(&gtk::Label::new(Some(t!("Saving"))));
        self.job.append(&self.job_bar);
        let stop = crate::ui::icon_button("window-close-symbolic", t!("Cancel"));
        stop.connect_clicked(glib::clone!(#[weak(rename_to = player)] self, move |_| player.job_stop.borrow().cancel()));
        self.job.append(&stop);
    }

    // ---- chapters

    pub(super) fn fill_chapters(&self) {
        let chapters = self.engine.borrow().as_ref().map(|e| e.chapters()).unwrap_or_default();
        self.line.set_chapters(chapters.clone());
        self.chapters.set_visible(chapters.len() > 1);
        let menu = gio::Menu::new();
        for (i, chapter) in chapters.iter().enumerate() {
            let title = if chapter.title.is_empty() { t!("Chapter {number}", number = i + 1) } else { chapter.title.clone() };
            let item = gio::MenuItem::new(Some(&format!("{}   {title}", clock(chapter.at))), None);
            item.set_action_and_target_value(Some("read.chapter"), Some(&(i as i32).to_variant()));
            menu.append_item(&item);
        }
        self.chapters.set_menu_model(Some(&menu));
    }

    /// The menu shows which one is playing.
    pub(super) fn point_out_chapter(&self) {
        let now = self.now();
        let at = self.engine.borrow().as_ref().and_then(|e| e.chapters().iter().rposition(|c| c.at <= now)).map_or(-1, |i| i as i32);
        if let Some(action) = self.actions.lookup_action("chapter").and_downcast::<gio::SimpleAction>() {
            action.set_state(&at.to_variant());
        }
    }

    pub(super) fn go_to_chapter(self: &Rc<Self>, which: i32) {
        let chapters = self.engine.borrow().as_ref().map(|e| e.chapters()).unwrap_or_default();
        if let Some(chapter) = usize::try_from(which).ok().and_then(|i| chapters.get(i)) {
            self.seek(chapter.at);
            self.tell(&if chapter.title.is_empty() { t!("Chapter {number}", number = which + 1) } else { chapter.title.clone() });
        }
    }

    /// The next one, or the beginning of this one and then the one before.
    pub(super) fn turn_chapter(self: &Rc<Self>, on: bool) {
        let chapters = self.engine.borrow().as_ref().map(|e| e.chapters()).unwrap_or_default();
        let now = self.now();
        let to = if on { chapters.iter().position(|c| c.at > now) } else { chapters.iter().rposition(|c| c.at < now - 2 * SECOND).or((!chapters.is_empty()).then_some(0)) };
        if let Some(to) = to {
            self.go_to_chapter(to as i32);
        }
    }

    // ---- how it is shown

    pub(super) fn fill_window(&self, on: bool) {
        self.film.set_content_fit(if on { gtk::ContentFit::Cover } else { gtk::ContentFit::Contain });
    }

    pub(super) fn turn(&self) {
        if let Some(mpv) = self.engine.borrow().as_ref().and_then(|e| e.mpv()) {
            self.turned.set((self.turned.get() + 90) % 360);
            mpv.turn(self.turned.get());
        }
    }

    /// What the film is made of and how it is played, while the panel is open.
    pub(super) fn show_facts(self: &Rc<Self>, on: bool) {
        if self.panel.is_visible() == on {
            return;
        }
        self.panel.set_visible(on);
        // The loop of the last time may still be asleep.
        let turn = self.facts.get().wrapping_add(1);
        self.facts.set(turn);
        if !on {
            return;
        }
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = player)] self, async move {
            let mut were = vec![];
            while player.facts.get() == turn && player.body.root().is_some() {
                let facts = player.learn().await;
                if facts != were {
                    while let Some(old) = player.panel.first_child() {
                        player.panel.remove(&old);
                    }
                    for (i, (name, value)) in facts.iter().enumerate() {
                        let label = |text: &str, class: &str| gtk::Label::builder().label(text).xalign(0.0).yalign(0.0).wrap(true).max_width_chars(44).css_classes([class]).valign(gtk::Align::Start).build();
                        player.panel.attach(&label(name, "what"), 0, i as i32, 1, 1);
                        player.panel.attach(&label(value, "value"), 1, i as i32, 1, 1);
                    }
                    were = facts;
                }
                glib::timeout_future_seconds(1).await;
            }
        }));
    }

    async fn learn(&self) -> Vec<(&'static str, String)> {
        let mpv = self.engine.borrow().as_ref().and_then(|e| e.mpv()).cloned();
        let entry = self.entry.borrow().clone();
        let mut out = vec![];
        let Some(mpv) = mpv else {
            if let Some(media) = self.media().filter(|m| m.has_video()) {
                out.push((t!("Picture"), format!("{} × {}", media.intrinsic_width(), media.intrinsic_height())));
            }
            out.push((t!("Size"), format::size(entry.size)));
            out.push((t!("Played by"), "GStreamer".to_owned()));
            if is_film(&entry) && bundle::image().is_none() {
                out.push((t!("Hint"), t!("With mpv installed, films are decoded on the graphics card, which is far smoother.").to_owned()));
            }
            return out;
        };
        const ASKED: &[&str] = &["video-codec", "container-fps", "video-params/hw-pixelformat", "video-params/pixelformat", "video-params/primaries", "video-params/gamma", "video-bitrate", "hwdec-current",
            "audio-codec", "audio-params/samplerate", "audio-params/channel-count", "audio-bitrate", "frame-drop-count", "decoder-frame-drop-count"];
        let said = mpv.ask(ASKED).await;
        let get = |name: &str| ASKED.iter().position(|a| *a == name).and_then(|i| said[i].clone()).filter(|s| !s.is_empty());
        let number = |name: &str| get(name).and_then(|n| n.parse::<f64>().ok()).filter(|n| *n > 0.0);
        // "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10"
        let codec = |name: &str| get(name).map(|c| c.split(" / ").next().unwrap_or_default().split(" (").next().unwrap_or_default().to_owned());
        let join = |parts: Vec<Option<String>>| Some(parts.into_iter().flatten().collect::<Vec<_>>().join(", ")).filter(|s| !s.is_empty());
        let rate = |name: &str| number(name).map(|b| if b >= 1e6 { t!("{number} Mbit/s", number = format_args!("{:.1}", b / 1e6)) } else { t!("{number} kbit/s", number = format_args!("{:.0}", b / 1e3)) });
        if let Some(film) = codec("video-codec") {
            let size = (mpv.intrinsic_width() > 0).then(|| format!("{} × {}", mpv.intrinsic_width(), mpv.intrinsic_height()));
            let speed = number("container-fps").map(|f| format!("{} fps", (f * 100.0).round() / 100.0));
            out.extend(join(vec![Some(film), size, speed, rate("video-bitrate")]).map(|v| (t!("Picture"), v)));
            let look = join(vec![get("video-params/hw-pixelformat").or_else(|| get("video-params/pixelformat")), get("video-params/primaries"), get("video-params/gamma")]);
            out.extend(look.map(|v| (t!("Colours"), v)));
            let decoder = get("hwdec-current").filter(|d| d != "no");
            out.push((t!("Decoded by"), decoder.map_or_else(|| t!("the processor").to_owned(), |d| t!("the graphics card ({way})", way = d))));
            let lost = number("frame-drop-count").unwrap_or(0.0) + number("decoder-frame-drop-count").unwrap_or(0.0);
            if lost > 0.0 {
                out.push((t!("Left out"), tn!("{n} picture", "{n} pictures", n = lost)));
            }
        }
        let heard = number("audio-params/channel-count").map(|c| match c as u32 {
            1 => t!("mono").to_owned(),
            2 => t!("stereo").to_owned(),
            n => t!("{number} channels", number = n),
        });
        out.extend(join(vec![codec("audio-codec"), number("audio-params/samplerate").map(|r| format!("{} kHz", r / 1000.0)), heard, rate("audio-bitrate")]).map(|v| (t!("Sound"), v)));
        out.push((t!("Size"), format::size(entry.size)));
        out
    }
}
