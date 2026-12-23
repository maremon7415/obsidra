//! The transfers button in the header and the list behind it.

use obsidra_core::{lang::{self, tr}, t, tn};
use super::parts::{icon_button, label};
use super::queue;
use crate::settings;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::format;
use obsidra_core::ops::{self, Control, Progress, Report};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Work that is over sooner never shows up.
const PATIENCE: Duration = Duration::from_millis(400);
/// How long a finished row stays, so the panel does not blink.
const FAREWELL: Duration = Duration::from_millis(1400);
/// Who waited longer than this may have gone to do something else.
const LONG: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_millis(120);

pub struct Job {
    pub id: u64,
    pub title: String,
    places: String,
    pub control: Control,
    /// A question about it is on the screen.
    pub waiting: Cell<bool>,
    pub thread: RefCell<Option<std::thread::JoinHandle<()>>>,
    started: Instant,
    ended: Cell<Option<Instant>>,
    /// Recent moments and how much was done by then, for the speed.
    pace: RefCell<VecDeque<(Instant, u64)>>,
    speed: Cell<Option<f64>>,
    /// How fast it was at each point of the way, for the graph.
    curve: RefCell<Vec<(f64, f64)>>,
}

impl Job {
    pub fn new(title: String, places: String) -> Rc<Self> {
        thread_local!(static NEXT: Cell<u64> = const { Cell::new(0) });
        let id = NEXT.replace(NEXT.get() + 1);
        Rc::new(Job { id, title, places, control: Control::default(), waiting: Cell::new(false), thread: RefCell::default(), started: Instant::now(), ended: Cell::new(None), pace: RefCell::default(), speed: Cell::new(None), curve: RefCell::default() })
    }

    /// Once a tick, however many windows look at it.
    fn look(&self) {
        let p = self.control.progress();
        let speed = self.speed_at(if p.bytes_total > 0 { p.bytes } else { p.files });
        self.speed.set(speed);
        let mut curve = self.curve.borrow_mut();
        if let Some(speed) = speed
            && self.ended.get().is_none()
            && curve.last().is_none_or(|l| p.fraction() - l.0 >= 0.004)
        {
            curve.push((p.fraction(), speed));
        }
    }

    fn is_shown(&self) -> bool {
        match self.ended.get() {
            Some(end) => end - self.started >= PATIENCE && end.elapsed() < FAREWELL,
            None => self.started.elapsed() >= PATIENCE,
        }
    }

    /// Bytes, or files when nothing has a size, per second over the last few seconds.
    fn speed_at(&self, done: u64) -> Option<f64> {
        let mut pace = self.pace.borrow_mut();
        if self.control.is_paused() || self.waiting.get() {
            pace.clear();
            return None;
        }
        let now = Instant::now();
        pace.push_back((now, done));
        while pace.front().is_some_and(|(t, _)| now - *t > Duration::from_secs(4)) {
            pace.pop_front();
        }
        let (then, before) = *pace.front()?;
        let time = (now - then).as_secs_f64();
        (time > 0.8 && done > before).then(|| (done - before) as f64 / time)
    }
}

type View = Box<dyn Fn() -> bool>;

thread_local! {
    static JOBS: RefCell<Vec<Rc<Job>>> = const { RefCell::new(vec![]) };
    static VIEWS: RefCell<Vec<View>> = const { RefCell::new(vec![]) };
    static TICKING: Cell<bool> = const { Cell::new(false) };
}

/// Something is still being copied, moved or deleted. Worth a question before quitting.
pub fn is_busy() -> bool {
    JOBS.with_borrow(|j| j.iter().any(|j| j.ended.get().is_none()))
}

pub fn add(job: &Rc<Job>) {
    thread_local!(static LISTENING: Cell<bool> = const { Cell::new(false) });
    if !LISTENING.replace(true) {
        settings::on_change(|s| {
            ops::limit_speed(s.speed_limit);
            JOBS.with_borrow(|jobs| jobs.iter().for_each(|j| j.control.verify_the_rest(s.verify_copies)));
            true
        });
    }
    ops::limit_speed(settings::get().speed_limit);
    JOBS.with_borrow_mut(|j| j.push(job.clone()));
    if !TICKING.replace(true) {
        glib::timeout_add_local(TICK, || {
            JOBS.with_borrow_mut(|jobs| jobs.retain(|j| j.ended.get().is_none() || j.is_shown()));
            JOBS.with_borrow(|jobs| jobs.iter().for_each(|j| j.look()));
            VIEWS.with_borrow_mut(|views| views.retain(|refresh| refresh()));
            tell_dock();
            let more = JOBS.with_borrow(|j| !j.is_empty());
            TICKING.set(more);
            if more { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
        });
    }
}

/// Docks and task bars show on the icon of the app how far the work is.
fn tell_dock() {
    thread_local!(static TOLD: Cell<Option<u32>> = const { Cell::new(None) });
    let parts: Vec<f64> = JOBS.with_borrow(|jobs| jobs.iter().filter(|j| j.ended.get().is_none() && j.is_shown()).map(|j| j.control.progress().fraction()).collect());
    let percent = (!parts.is_empty()).then(|| (parts.iter().sum::<f64>() / parts.len() as f64 * 100.0) as u32);
    if TOLD.replace(percent) == percent {
        return;
    }
    if let Some(bus) = gio::Application::default().and_then(|a| a.dbus_connection()) {
        let about = glib::VariantDict::new(None);
        about.insert("progress", f64::from(percent.unwrap_or_default()) / 100.0);
        about.insert("progress-visible", percent.is_some());
        let _ = bus.emit_signal(None, "/com/canonical/unity/launcherentry/obsidra", "com.canonical.Unity.LauncherEntry", "Update", Some(&(format!("application://{}.desktop", crate::APP_ID), about).to_variant()));
    }
}

/// The app is quitting: stop everything and give it a moment to remove unfinished copies.
pub fn stop_all() {
    let threads: Vec<_> = JOBS.with_borrow(|jobs| {
        jobs.iter().for_each(|j| j.control.cancel());
        // One that waits for an answer has not touched anything but its own hidden folder.
        jobs.iter().filter(|j| !j.waiting.get()).filter_map(|j| j.thread.take()).collect()
    });
    let started = Instant::now();
    while threads.iter().any(|t| !t.is_finished()) && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    obsidra_core::archive::clean_up();
    JOBS.with_borrow_mut(Vec::clear);
    tell_dock();
}

pub fn end(job: &Job) {
    job.ended.set(Some(Instant::now()));
}

/// A word from the desktop when something long is over and none of our windows has the focus.
pub fn tell_if_away(app: &gtk::Application, job: &Job, report: &Report) {
    if job.started.elapsed() < LONG || report.cancelled || app.windows().iter().any(|w| w.is_active()) {
        return;
    }
    let note = gio::Notification::new(&if report.failed.is_empty() { t!("Finished: {name}", name = job.title) } else { t!("Not everything worked: {name}", name = job.title) });
    note.set_body(Some(&match report.failed.len() {
        0 => job.places.clone(),
        n => tn!("{n} item could not be done. Obsidra says why.", "{n} items could not be done. Obsidra says why.", n = n),
    }));
    app.send_notification(Some("transfer"), &note);
}

struct Row {
    root: gtk::Box,
    bar: Rc<Glide>,
    left: gtk::Label,
    right: gtk::Label,
    now: gtk::Button,
    sooner: gtk::Button,
    graph: gtk::DrawingArea,
    pause: gtk::Button,
    cancel: gtk::Button,
}

/// A bar that glides between updates instead of stepping. The frame clock rests once it is there.
struct Glide {
    bar: gtk::ProgressBar,
    goal: Cell<f64>,
    moving: Cell<bool>,
}

impl Glide {
    fn new() -> Rc<Self> {
        Rc::new(Glide { bar: gtk::ProgressBar::builder().css_classes(["ops-bar"]).build(), goal: Cell::default(), moving: Cell::default() })
    }

    fn go(self: &Rc<Self>, goal: f64) {
        self.goal.set(goal);
        if !crate::ui::animations() || goal <= self.bar.fraction() {
            return self.bar.set_fraction(goal);
        }
        if self.moving.replace(true) {
            return;
        }
        let last = Cell::new(None);
        self.bar.add_tick_callback(glib::clone!(#[weak(rename_to = glide)] self, #[upgrade_or] glib::ControlFlow::Break, move |bar, clock| {
            let passed = last.replace(Some(clock.frame_time())).map_or(0.0, |l| (clock.frame_time() - l) as f64 / 1e6);
            let (now, goal) = (bar.fraction(), glide.goal.get());
            let there = goal - now < 0.0005;
            bar.set_fraction(if there { goal } else { now + (goal - now) * (1.0 - (-passed / 0.12).exp()) });
            glide.moving.set(!there);
            if there { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        }));
    }
}

impl Row {
    fn new(job: &Rc<Job>) -> Self {
        let bar = Glide::new();
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["ops-job"]).build();
        let title = label(&job.title, &["heading"]);
        title.set_tooltip_text(Some(&job.title));
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
        text.append(&title);
        if !job.places.is_empty() {
            text.append(&label(&job.places, &["soft", "caption"]));
        }
        let id = job.id;
        let sooner = icon_button("go-up-symbolic", t!("Move up in the queue"));
        sooner.connect_clicked(move |_| queue::sooner(id));
        let now = gtk::Button::builder().label(t!("Start now")).tooltip_text(t!("Do not wait for the other copy")).valign(gtk::Align::Center).css_classes(["pill-small"]).build();
        now.connect_clicked(move |_| queue::start_now(id));
        let pause = icon_button("media-playback-pause-symbolic", t!("Pause"));
        pause.connect_clicked(glib::clone!(#[strong] job, move |_| job.control.pause(!job.control.is_paused())));
        let cancel = icon_button("window-close-symbolic", t!("Cancel"));
        cancel.connect_clicked(glib::clone!(#[strong] job, move |_| job.control.cancel()));
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        top.append(&text);
        top.append(&now);
        top.append(&sooner);
        top.append(&pause);
        top.append(&cancel);
        let (left, right) = (label("", &["soft", "caption"]), label("", &["soft", "caption"]));
        left.set_hexpand(true);
        let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        bottom.append(&left);
        bottom.append(&right);
        let graph = graph(job);
        root.append(&top);
        root.append(&graph);
        root.append(&bar.bar);
        root.append(&bottom);
        Row { root, bar, left, right, now, sooner, graph, pause, cancel }
    }

    fn refresh(&self, job: &Job) {
        let p = job.control.progress();
        let by_bytes = p.bytes_total > 0;
        let speed = job.speed.get();
        let queued = queue::is_waiting(job.id);
        let ended = job.ended.get().is_some();
        let paused = job.control.is_paused();
        let cancelled = job.control.canceller().is_cancelled();
        self.bar.go(if ended && !cancelled { 1.0 } else { p.fraction() });
        // Every byte counts twice then, which would look like a file of twice the size.
        let amount = if by_bytes && job.control.is_verifying() { t!("{percent}% copied and checked", percent = format_args!("{:.0}", (p.fraction() * 100.0).floor())) } else { amount(&p) };
        let (left, right) = match () {
            _ if ended => (if cancelled { t!("Cancelled") } else { t!("Done") }.into(), String::new()),
            _ if cancelled => (t!("Stopping and cleaning up").into(), String::new()),
            _ if job.waiting.get() => (t!("Waiting for your answer").into(), String::new()),
            _ if queued => (t!("Waiting for another copy on this drive").into(), String::new()),
            _ if paused => (t!("Paused").into(), amount),
            _ if p.finishing => (t!("Writing the last of it to the drive").into(), String::new()),
            _ if p.files_total == 0 => (t!("Looking at what there is to do").into(), String::new()),
            _ => match speed {
                Some(speed) => {
                    let (total, done) = if by_bytes { (p.bytes_total, p.bytes) } else { (p.files_total, p.files) };
                    let rate = if by_bytes { format!("{amount}, {}/s", format::size(speed as u64)) } else { amount };
                    (rate, time_left(total.saturating_sub(done) as f64 / speed))
                }
                None => (amount, String::new()),
            },
        };
        self.left.set_label(&left);
        self.right.set_label(&right);
        let word = if paused { t!("Resume") } else { t!("Pause") };
        self.pause.set_icon_name(if paused { "media-playback-start-symbolic" } else { "media-playback-pause-symbolic" });
        self.pause.set_tooltip_text(Some(word));
        self.pause.update_property(&[gtk::accessible::Property::Label(word)]);
        self.now.set_visible(queued && !cancelled);
        self.sooner.set_visible(queued && !cancelled && queue::can_be_sooner(job.id));
        self.graph.set_visible(by_bytes && job.curve.borrow().len() > 3);
        self.graph.queue_draw();
        self.pause.set_visible(!ended && !cancelled && !queued);
        self.cancel.set_visible(!ended && !cancelled);
        if paused { self.bar.bar.add_css_class("paused") } else { self.bar.bar.remove_css_class("paused") }
    }
}

/// The speed over the whole way, from left to right as far as it has come.
fn graph(job: &Rc<Job>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_height(44).visible(false).accessible_role(gtk::AccessibleRole::Presentation).build();
    let job = job.clone();
    #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
    area.set_draw_func(move |area, cr, w, h| {
        let curve = job.curve.borrow();
        let (Some(first), Some(last)) = (curve.first(), curve.last()) else { return };
        let (w, h) = (w as f64, h as f64);
        let top = curve.iter().map(|c| c.1).fold(0.0, f64::max) * 1.15;
        let y = |speed: f64| h - 1.0 - (h - 2.0) * speed / top;
        let color = |name: &str| area.style_context().lookup_color(name).unwrap_or(area.color());
        let set = |c: gtk::gdk::RGBA, alpha: f64| cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, alpha);
        // The first speed is known a moment after the start; the line begins at the start all the same.
        cr.move_to(0.0, y(first.1));
        cr.line_to(first.0 * w, y(first.1));
        for pair in curve.windows(2) {
            let ((x0, s0), (x1, s1)) = (pair[0], pair[1]);
            let middle = (x0 + x1) / 2.0 * w;
            cr.curve_to(middle, y(s0), middle, y(s1), x1 * w, y(s1));
        }
        let Ok(line) = cr.copy_path() else { return };
        cr.line_to(last.0 * w, h);
        cr.line_to(0.0, h);
        cr.close_path();
        set(color("sheen_b"), 0.18);
        let _ = cr.fill();
        cr.append_path(&line);
        set(color("sheen_b"), 0.95);
        cr.set_line_width(1.5);
        let _ = cr.stroke();
        // The speed now, level across what is still to come.
        cr.set_dash(&[2.0, 3.0], 0.0);
        cr.move_to(last.0 * w, y(last.1));
        cr.line_to(w, y(last.1));
        set(area.color(), 0.25);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    });
    area
}

fn amount(p: &Progress) -> String {
    if p.bytes_total > 0 {
        return t!("{now} of {all}", now = format::size(p.bytes.min(p.bytes_total)), all = format::size(p.bytes_total));
    }
    let digits = |n: u64| lang::number(n);
    t!("{now} of {all}", now = digits(p.files.min(p.files_total)), all = digits(p.files_total))
}

/// Rounded, because the last digit would only flicker.
fn time_left(seconds: f64) -> String {
    match seconds as u64 {
        0..5 => t!("A few seconds left").into(),
        s @ 5..60 => t!("{count} seconds left", count = s.div_ceil(5) * 5),
        s @ 60..3600 => tn!("{n} minute left", "{n} minutes left", n = s.div_ceil(60)),
        s if s < 48 * 3600 => t!("{hours} h {minutes} min left", hours = s / 3600, minutes = s % 3600 / 60),
        _ => t!("More than two days left").into(),
    }
}

/// What holds for every copy, and can be changed while they run.
fn foot() -> gtk::Box {
    let now = settings::get();
    let check = gtk::CheckButton::builder().label(t!("Check copies")).tooltip_text(t!("Reads every copy back and compares it with the original")).active(now.verify_copies).hexpand(true).build();
    check.connect_toggled(|c| if settings::get().verify_copies != c.is_active() {
        settings::update(|s| s.verify_copies = c.is_active());
    });
    let at = |s: &settings::Settings| super::SPEEDS.iter().position(|o| o.0 == s.speed_limit).unwrap_or(0) as u32;
    let speed = gtk::DropDown::builder().model(&gtk::StringList::new(&super::SPEEDS.map(|s| tr(s.1)))).selected(at(&now)).tooltip_text(t!("Speed limit for all copies together")).build();
    speed.update_property(&[gtk::accessible::Property::Label(t!("Speed limit"))]);
    speed.connect_selected_notify(|d| {
        let limit = super::SPEEDS[d.selected() as usize].0;
        if settings::get().speed_limit != limit {
            settings::update(|s| s.speed_limit = limit);
        }
    });
    settings::on_change(glib::clone!(#[weak] check, #[weak] speed, #[upgrade_or] false, move |s| {
        check.set_active(s.verify_copies);
        speed.set_selected(at(s));
        true
    }));
    let foot = gtk::Box::builder().spacing(12).css_classes(["ops-foot"]).build();
    foot.append(&check);
    foot.append(&label(t!("Speed"), &["soft"]));
    foot.append(&speed);
    foot
}

/// The transfers button. It slides in when there is work and leaves when that is done.
pub fn indicator(_window: &Window) -> gtk::Widget {
    let percent = gtk::Label::builder().css_classes(["caption-heading"]).width_chars(4).build();
    let face = gtk::Box::builder().spacing(8).valign(gtk::Align::Center).build();
    let whole_bar = Glide::new();
    whole_bar.bar.set_valign(gtk::Align::Center);
    whole_bar.bar.set_width_request(44);
    face.append(&whole_bar.bar);
    face.append(&percent);

    let rows = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["ops-jobs"]).build();
    let scroll = gtk::ScrolledWindow::builder().child(&rows).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(420).width_request(380).build();
    let whole = gtk::Box::new(gtk::Orientation::Vertical, 0);
    whole.append(&scroll);
    whole.append(&foot());
    let popover = gtk::Popover::builder().child(&whole).css_classes(["ops-popover"]).build();
    let button = gtk::MenuButton::builder().child(&face).popover(&popover).tooltip_text(t!("Transfers")).css_classes(["flat", "ops-indicator"]).build();
    button.update_property(&[gtk::accessible::Property::Label(t!("Transfers"))]);
    let root = gtk::Revealer::builder().child(&button).transition_type(gtk::RevealerTransitionType::SlideLeft).transition_duration(220).visible(false).build();
    // A hidden revealer still takes the spacing of the header.
    root.connect_child_revealed_notify(|r| if !r.reveals_child() { r.set_visible(r.is_child_revealed()) });

    let live: RefCell<HashMap<u64, Row>> = RefCell::default();
    let weak = root.downgrade();
    let refresh = move || {
        let Some(root) = weak.upgrade() else { return false };
        let shown: Vec<_> = JOBS.with_borrow(|jobs| jobs.iter().filter(|j| j.is_shown()).cloned().collect());
        if shown.is_empty() {
            popover.popdown();
            root.set_reveal_child(false);
            return true;
        }
        let mut live = live.borrow_mut();
        live.retain(|id, row| {
            let stays = shown.iter().any(|j| j.id == *id);
            if !stays {
                rows.remove(&row.root);
            }
            stays
        });
        for job in &shown {
            let row = live.entry(job.id).or_insert_with(|| Row::new(job));
            if row.root.parent().is_none() {
                rows.append(&row.root);
            }
            row.refresh(job);
        }
        let running = shown.iter().filter(|j| j.ended.get().is_none()).count();
        let goal = live.values().map(|r| r.bar.goal.get()).sum::<f64>() / live.len() as f64;
        whole_bar.go(goal);
        percent.set_label(&match running {
            0 => t!("Done").into(),
            _ => format!("{:.0}%", (goal * 100.0).floor()),
        });
        root.set_visible(true);
        root.set_reveal_child(true);
        true
    };
    VIEWS.with_borrow_mut(|v| v.push(Box::new(refresh)));
    root.upcast()
}

#[cfg(test)]
mod tests {
    #[test]
    fn time_left_is_calm() {
        assert_eq!(super::time_left(3.2), "A few seconds left");
        assert_eq!(super::time_left(41.0), "45 seconds left");
        assert_eq!(super::time_left(60.0), "1 minute left");
        assert_eq!(super::time_left(130.0), "3 minutes left");
        assert_eq!(super::time_left(3700.0), "1 h 1 min left");
        assert_eq!(super::time_left(f64::INFINITY), "More than two days left");
    }
}
