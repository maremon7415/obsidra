//! The other apps, as the desktop knows them. Each question reads a file for every app, so the answers are kept
//! until an app comes or goes.

use gtk::gio;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Default)]
struct Known {
    all: Option<Rc<Vec<gio::AppInfo>>>,
    of: HashMap<String, Rc<Fitting>>,
}

/// The apps for one type.
pub struct Fitting {
    pub default: Option<gio::AppInfo>,
    pub recommended: Vec<gio::AppInfo>,
}

thread_local! {
    static KNOWN: RefCell<Known> = RefCell::default();
    static WATCH: gio::AppInfoMonitor = {
        let watch = gio::AppInfoMonitor::get();
        watch.connect_changed(|_| forget());
        watch
    };
}

/// After a change of our own, which the desktop tells about a moment later.
pub fn forget() {
    KNOWN.take();
}

pub fn of(mime: &str) -> Rc<Fitting> {
    WATCH.with(|_| ());
    KNOWN.with_borrow_mut(|k| k.of.entry(mime.into()).or_insert_with(|| Rc::new(Fitting { default: gio::AppInfo::default_for_type(mime, false), recommended: gio::AppInfo::recommended_for_type(mime) })).clone())
}

/// Every app there is.
pub fn all() -> Rc<Vec<gio::AppInfo>> {
    WATCH.with(|_| ());
    KNOWN.with_borrow_mut(|k| k.all.get_or_insert_with(|| Rc::new(gio::AppInfo::all())).clone())
}
