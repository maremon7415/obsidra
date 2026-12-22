//! How each folder was last looked at. Anything not in here uses the preferences.

use crate::settings::{self, ViewMode};
use obsidra_core::Location;
use obsidra_core::sort::Sort;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;

const FILE: &str = "folders.json";

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub view: Option<ViewMode>,
    pub sort: Option<Sort>,
}

thread_local! {
    static KNOWN: RefCell<HashMap<String, Look>> =
        RefCell::new(std::fs::read(settings::config_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
}

/// All searches share one look. A path that is not UTF-8 has no key and is not remembered.
fn key(at: &Location) -> Option<String> {
    match at {
        Location::Search { .. } => Some("search".into()),
        _ => serde_json::to_string(at).ok(),
    }
}

pub fn get(at: &Location) -> Look {
    key(at).and_then(|k| KNOWN.with_borrow(|l| l.get(&k).copied())).unwrap_or_default()
}

pub fn update(at: &Location, change: impl FnOnce(&mut Look)) {
    let Some(key) = key(at) else { return };
    let bytes = KNOWN.with_borrow_mut(|l| {
        if l.len() >= 2000 && !l.contains_key(&key) {
            // shortcut: forgets any one folder, keep dates if people miss them.
            let any = l.keys().next().cloned();
            any.and_then(|k| l.remove(&k));
        }
        change(l.entry(key).or_default());
        serde_json::to_vec(l).expect("plain data")
    });
    if let Err(e) = settings::write_atomic(FILE, &bytes) {
        eprintln!("obsidra: folder views not saved: {e}");
    }
}
