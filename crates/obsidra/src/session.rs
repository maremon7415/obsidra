//! The tabs that were open, and the folders visited lately.

use crate::settings;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use obsidra_core::Location;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

const FILE: &str = "session.json";
const FOLDERS: usize = 40;
const SEARCHES: usize = 50;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    /// One, or two when split.
    pub panes: Vec<Location>,
    pub active: usize,
    pub pinned: bool,
}

impl From<&Location> for Tab {
    fn from(at: &Location) -> Self {
        Tab { panes: vec![at.clone()], active: 0, pinned: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tabs {
    pub tabs: Vec<Tab>,
    pub selected: usize,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Session {
    windows: Vec<Tabs>,
    folders: Vec<PathBuf>,
    searches: Vec<String>,
}

thread_local! {
    static NOW: RefCell<Session> = RefCell::new(read());
    static WAITING: Cell<bool> = const { Cell::new(false) };
    static NEVER: Cell<bool> = const { Cell::new(false) };
}

pub fn windows() -> Vec<Tabs> {
    NOW.with_borrow(|s| s.windows.iter().filter(|w| !w.tabs.is_empty()).cloned().collect())
}

/// The same from the disk, for a process that has no windows.
pub fn folders_on_disk() -> Vec<PathBuf> {
    read().folders
}

fn read() -> Session {
    std::fs::read(settings::config_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Folders visited lately, newest first.
pub fn folders() -> Vec<PathBuf> {
    NOW.with_borrow(|s| s.folders.clone())
}

pub fn visited(folder: &Path) {
    // JSON can't hold a name that is not UTF-8.
    if folder.to_str().is_none() {
        return;
    }
    NOW.with_borrow_mut(|s| {
        s.folders.retain(|f| f != folder);
        s.folders.insert(0, folder.into());
        s.folders.truncate(FOLDERS);
    });
}

/// For a process whose windows are not the ones to come back.
pub fn never_save() {
    NEVER.set(true);
}

/// What was searched for lately, newest first.
pub fn searches() -> Vec<String> {
    NOW.with_borrow(|s| s.searches.clone())
}

pub fn searched(words: &str) {
    let words = words.trim();
    if words.is_empty() || NOW.with_borrow(|s| s.searches.first().is_some_and(|w| w == words)) {
        return;
    }
    NOW.with_borrow_mut(|s| {
        s.searches.retain(|w| w != words);
        s.searches.insert(0, words.into());
        s.searches.truncate(SEARCHES);
    });
    save_soon();
}

pub fn forget_searches() {
    NOW.with_borrow_mut(|s| s.searches.clear());
    save();
}

/// Saves soon: a burst of tab changes writes the file once.
pub fn save_soon() {
    if !WAITING.replace(true) {
        glib::timeout_add_seconds_local_once(1, save);
    }
}

pub fn save() {
    WAITING.set(false);
    if NEVER.get() {
        return;
    }
    let windows: Vec<Tabs> = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<Window>().ok()).filter(|w| w.is_visible() && w.chooser().is_none()).map(|w| w.tabs()).collect();
    NOW.with_borrow_mut(|s| {
        // The last window closing is how an app ends; what it held is what comes back.
        if !windows.is_empty() {
            s.windows = windows;
        }
        for window in &mut s.windows {
            window.tabs.retain(|t| serde_json::to_value(t).is_ok());
        }
        match serde_json::to_vec(s) {
            Ok(json) => if let Err(e) = settings::write_atomic(FILE, &json) {
                eprintln!("obsidra: open tabs not saved: {e}");
            },
            Err(e) => eprintln!("obsidra: open tabs not saved: {e}"),
        }
    });
}
