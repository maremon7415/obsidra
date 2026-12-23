//! Keeps the list of the user's files that searches over everything use: when it is made and refreshed, and what
//! people are told about it. The list itself is in the core.
//!
//! In a debug build nothing is listed unless `OBSIDRA_INDEX_HOME` names the folder that plays the home folder, so that
//! a test never reads the real one. More folders after a colon play local drives.

pub mod page;

use obsidra_core::{t, tn};
use crate::settings::{self, Settings};
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::index::{self, About, Done, Place, PlaceKind, Plan, places, possible};
use obsidra_core::{Cancel, format};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// A list older than this is brought up to date when someone is about to search.
const FRESH: Duration = Duration::from_secs(5 * 60);
/// Looking whether it is old costs a little too, so not at every letter.
const LOOK: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Want {
    /// When it is missing, old, or not about the places that are there now.
    WhenOld,
    Now,
    /// Without believing the old one.
    Anew,
}

#[derive(Clone)]
struct Work {
    cancel: Cancel,
    count: Arc<AtomicU64>,
    want: Want,
}

/// What there is to say about the list.
#[derive(Clone, Default)]
pub struct State {
    /// The user does without.
    pub off: bool,
    /// How many files were listed so far, while someone is at it.
    pub working: Option<u64>,
    /// It waits because the battery saver is on.
    pub saving: bool,
    pub trouble: Option<String>,
    pub about: Option<About>,
}

type Listener = Box<dyn Fn(&State) -> bool>;

thread_local! {
    static WORK: RefCell<Option<Work>> = const { RefCell::new(None) };
    static LOOKED: Cell<Option<Instant>> = const { Cell::new(None) };
    static SAVING: Cell<bool> = const { Cell::new(false) };
    static TROUBLE: RefCell<Option<String>> = const { RefCell::new(None) };
    static ABOUT: RefCell<Option<About>> = const { RefCell::new(None) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
}

/// Drives inside of the computer are listed unless the user says otherwise; what comes and goes, or is far away, is not.
pub fn is_chosen(s: &Settings, place: &Place) -> bool {
    let said = place.path.to_str().and_then(|p| s.index_places.get(p)).copied();
    place.kind == PlaceKind::Home || said.unwrap_or(place.kind == PlaceKind::Drive)
}

pub fn state() -> State {
    State {
        off: !settings::get().index || !possible(),
        working: WORK.with_borrow(|w| w.as_ref().map(|w| w.count.load(Relaxed))),
        saving: SAVING.get(),
        trouble: TROUBLE.with_borrow(Clone::clone),
        about: ABOUT.with_borrow(Clone::clone),
    }
}

/// The listener returns false once its widget is gone, and is dropped.
pub fn on_change(listener: impl Fn(&State) -> bool + 'static) {
    LISTENERS.with_borrow_mut(|l| l.push(Box::new(listener)));
}

fn tell() {
    let now = state();
    let mut listeners = LISTENERS.take();
    listeners.retain(|l| l(&now));
    LISTENERS.with_borrow_mut(|added| {
        listeners.append(added);
        *added = listeners;
    });
}

/// Once, some time after the first window: nothing here is urgent.
pub fn begin() {
    let what = |s: &Settings| (s.index, s.index_places.clone(), s.index_skip.clone());
    let before = RefCell::new(what(&settings::get()));
    settings::on_change(move |s| {
        let old = before.replace(what(s));
        if old == what(s) {
            return true;
        }
        stop();
        if s.index {
            refresh(Want::Now);
        } else {
            forget();
        }
        true
    });
    glib::timeout_add_seconds_local_once(4, || refresh(Want::WhenOld));
}

fn stop() {
    if let Some(work) = WORK.take() {
        work.cancel.cancel();
    }
}

/// Takes the list off the disk.
fn forget() {
    stop();
    glib::spawn_future_local(async {
        let gone = gio::spawn_blocking(index::delete).await.unwrap_or(Ok(()));
        LOOKED.set(None);
        TROUBLE.set(gone.err().map(|e| format!("{e:#}")));
        ABOUT.take();
        SAVING.set(false);
        tell();
    });
}

/// A drive came or went.
pub fn places_changed() {
    LOOKED.set(None);
    glib::timeout_add_seconds_local_once(3, || refresh(Want::WhenOld));
}

/// Brings the list up to date, unless that is being done already.
pub fn refresh(want: Want) {
    if !settings::get().index || !possible() || want == Want::WhenOld && LOOKED.get().is_some_and(|t| t.elapsed() < LOOK) {
        return;
    }
    LOOKED.set(Some(Instant::now()));
    if let Some(now) = WORK.with_borrow(|w| w.as_ref().map(|w| w.want)) {
        if want <= now {
            return;
        }
        stop();
    }
    let work = Work { cancel: Cancel::default(), count: Arc::default(), want };
    WORK.set(Some(work.clone()));
    glib::spawn_future_local(run(work));
}

async fn run(work: Work) {
    // Only somebody who asks for it gets it while the battery is being saved.
    let saving = work.want == Want::WhenOld && saver().await;
    let (send, done) = async_channel::bounded(1);
    let (at_work, s) = (work.clone(), settings::get());
    let made = std::thread::Builder::new().name("index".into()).spawn(move || {
        index::step_back();
        let (places, stop) = places();
        let plan = Plan { roots: places.into_iter().filter(|p| is_chosen(&s, p)).map(|p| p.path).collect(), skip: s.index_skip };
        let about = index::about();
        let old = about.as_ref().is_none_or(|a| a.plan != plan || a.at.elapsed().is_ok_and(|e| e > FRESH));
        let result = if at_work.want == Want::WhenOld && (!old || saving) {
            Ok(None)
        } else {
            index::refresh(&index::dir(), &index::Real, &plan, &stop, at_work.want == Want::Anew, &at_work.count, &at_work.cancel).map(Some)
        };
        _ = send.send_blocking((result, index::about(), old));
    });
    if made.is_err() {
        WORK.take();
        return;
    }
    let shown = glib::timeout_add_local(Duration::from_millis(300), || {
        tell();
        glib::ControlFlow::Continue
    });
    let answer = done.recv().await;
    shown.remove();
    // Someone stopped this one and may have started another.
    if work.cancel.is_cancelled() {
        return;
    }
    WORK.take();
    let Ok((result, about, old)) = answer else { return tell() };
    SAVING.set(saving && old);
    ABOUT.set(about);
    let new = matches!(result, Ok(Some(Done::New)));
    TROUBLE.set(result.err().map(|e| format!("{e:#}")));
    tell();
    if new {
        renew();
    }
}

/// Searches over everything that are on the screen show what the new list knows.
fn renew() {
    for window in gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<crate::window::Window>().ok()) {
        window.panes().iter().for_each(|p| p.list_renewed());
    }
}

/// Whether the battery is in use and the desktop saves it. A computer that is plugged in has time for this.
async fn saver() -> bool {
    if cfg!(debug_assertions) && let Some(said) = std::env::var_os("OBSIDRA_POWER_SAVER") {
        return said == "1";
    }
    let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else { return false };
    let get = async |name: &str, path: &str, of: &str, what: &str| {
        let answer = bus.call_future(Some(name), path, "org.freedesktop.DBus.Properties", "Get", Some(&(of, what).to_variant()), None, gio::DBusCallFlags::NONE, 2000).await;
        answer.ok()?.child_value(0).as_variant()
    };
    if get("org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower", "OnBattery").await.and_then(|v| v.get()) != Some(true) {
        return false;
    }
    for name in ["org.freedesktop.UPower.PowerProfiles", "net.hadess.PowerProfiles"] {
        if let Some(profile) = get(name, &format!("/{}", name.replace('.', "/")), name, "ActiveProfile").await {
            return profile.str() == Some("power-saver");
        }
    }
    false
}

/// "3 minutes ago", for the age of the list.
pub fn ago(at: std::time::SystemTime) -> String {
    let minutes = at.elapsed().map_or(0, |e| e.as_secs() / 60) as usize;
    match minutes {
        0 => t!("just now").into(),
        1..60 => tn!("{n} minute ago", "{n} minutes ago", n = minutes),
        60..1440 => tn!("{n} hour ago", "{n} hours ago", n = minutes / 60),
        _ => tn!("{n} day ago", "{n} days ago", n = minutes / 1440),
    }
}
