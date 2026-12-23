//! How each folder was last looked at. Anything not in here uses the preferences.

use obsidra_core::t;
use super::columns::Columns;
use crate::settings::{self, ViewMode};
use obsidra_core::Location;
use obsidra_core::group::GroupBy;
use obsidra_core::sort::{Sort, SortBy};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;

const FILE: &str = "folders.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub view: Option<ViewMode>,
    pub sort: Option<Sort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<Columns>,
}

thread_local! {
    static KNOWN: RefCell<HashMap<String, Look>> = RefCell::new(on_disk().unwrap_or_default());
}

fn on_disk() -> Option<HashMap<String, Look>> {
    std::fs::read(settings::config_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// The file window of other apps is a process of its own and writes the same file.
pub fn refresh() {
    if let Some(now) = on_disk() {
        KNOWN.set(now);
    }
}

/// All searches share one look, and those over everything another, since they are in an order of their own. A path that is not UTF-8 has no key and is not remembered.
fn key(at: &Location) -> Option<String> {
    match at {
        Location::Search { how, .. } => Some(if how.everywhere { "search everywhere" } else { "search" }.into()),
        // Turning "everything below" on and off keeps the look.
        Location::Below(p) => key(&Location::Path(p.clone())),
        _ => serde_json::to_string(at).ok(),
    }
}

impl Look {
    /// This place looks like this from now on.
    pub fn keep(&self, at: &Location) {
        update(at, |l| *l = self.clone());
    }
}

pub fn get(at: &Location) -> Look {
    key(at).and_then(|k| KNOWN.with_borrow(|l| l.get(&k).cloned())).unwrap_or_default()
}

/// The order of a place. Only a search over everything has a best match, and starts with it.
pub fn sort(at: &Location) -> Sort {
    let everywhere = matches!(at, Location::Search { how, .. } if how.everywhere);
    let usual = settings::get().sort;
    match get(at).sort {
        Some(sort) if everywhere || sort.by != SortBy::Match => sort,
        None if everywhere => Sort { by: SortBy::Match, descending: false, folders_first: usual.folders_first },
        _ => usual,
    }
}

pub fn update(at: &Location, change: impl FnOnce(&mut Look)) {
    let Some(key) = key(at) else { return };
    refresh();
    KNOWN.with_borrow_mut(|l| {
        if l.len() >= 2000 && !l.contains_key(&key) {
            // shortcut: forgets any one folder, keep dates if people miss them.
            let any = l.keys().next().cloned();
            any.and_then(|k| l.remove(&k));
        }
        change(l.entry(key).or_default());
    });
    save();
}

/// Every folder shows the columns of the preferences again.
pub fn forget_columns() {
    refresh();
    KNOWN.with_borrow_mut(|l| l.values_mut().for_each(|l| l.columns = None));
    save();
}

fn save() {
    let bytes = KNOWN.with_borrow(|l| serde_json::to_vec(l).expect("plain data"));
    if let Err(e) = settings::write_atomic(FILE, &bytes) {
        eprintln!("obsidra: folder views not saved: {e}");
    }
}
