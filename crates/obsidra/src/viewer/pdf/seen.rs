//! Where reading stopped in the last files, so that they open there again.

use crate::settings;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

const FILE: &str = "pages.json";
const MOST: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Place {
    pub path: PathBuf,
    pub page: usize,
    /// Points down on the page.
    pub y: f64,
    /// "auto", "width", "page", or pixels to a point.
    pub fit: String,
    pub two: bool,
    pub cover: bool,
    pub backwards: bool,
    pub dark: bool,
    pub turn: u8,
}

thread_local! {
    /// The latest first.
    static ALL: RefCell<Vec<Place>> = RefCell::new(std::fs::read(settings::config_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
}

pub fn find(path: &Path) -> Option<Place> {
    ALL.with_borrow(|all| all.iter().find(|p| p.path == path).cloned())
}

pub fn keep(place: Place) {
    let bytes = ALL.with_borrow_mut(|all| {
        add(all, place);
        serde_json::to_vec(all)
    });
    if let Ok(bytes) = bytes {
        // Small, and after it the window may be the last one: written before the app goes.
        let _ = settings::write_atomic(FILE, &bytes);
    }
}

fn add(all: &mut Vec<Place>, place: Place) {
    all.retain(|p| p.path != place.path);
    all.insert(0, place);
    all.truncate(MOST);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_ones_only() {
        let mut all = vec![];
        for n in 0..MOST + 5 {
            add(&mut all, Place { path: n.to_string().into(), page: n, ..Place::default() });
        }
        add(&mut all, Place { path: "50".into(), page: 7, ..Place::default() });
        assert_eq!((all.len(), all[0].page, all[1].page), (MOST, 7, MOST + 4));
        assert_eq!(all.iter().filter(|p| p.path == Path::new("50")).count(), 1);
    }
}
