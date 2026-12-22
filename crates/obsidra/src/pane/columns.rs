//! Which columns the details view has, how wide they are, and where they fall at a given width.

use super::Pane;
use super::cell::TEXT_X;
use crate::settings;
use obsidra_core::Location;
use obsidra_core::sort::SortBy;
use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    /// Where the file is; only in listings that mix folders.
    Folder,
    Modified,
    Kind,
    Size,
}

impl Column {
    pub const ALL: [Column; 4] = [Column::Folder, Column::Modified, Column::Kind, Column::Size];

    pub fn title(self, trash: bool) -> &'static str {
        match self {
            Column::Folder if trash => "Original place",
            Column::Modified if trash => "Deleted",
            _ => ["Folder", "Modified", "Type", "Size"][self as usize],
        }
    }

    pub fn sort(self) -> Option<SortBy> {
        [None, Some(SortBy::Modified), Some(SortBy::Type), Some(SortBy::Size)][self as usize]
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
struct Columns {
    widths: [i32; 4],
    hidden: [bool; 4],
}

impl Default for Columns {
    fn default() -> Self {
        Columns { widths: [220, 132, 168, 84], hidden: [false; 4] }
    }
}

const FILE: &str = "columns.json";
const GAP: i32 = 24;
const RIGHT: i32 = 14;
const NAME_MIN: i32 = 190;

thread_local! {
    static NOW: Cell<Columns> = Cell::new(std::fs::read(settings::config_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
}

fn save() {
    if let Err(e) = settings::write_atomic(FILE, &serde_json::to_vec(&NOW.get()).expect("plain data")) {
        eprintln!("obsidra: columns not saved: {e}");
    }
}

fn place(width: i32, now: &Columns, usable: impl Fn(Column) -> bool) -> Vec<(Column, i32, i32)> {
    let mut room = width - TEXT_X - NAME_MIN - RIGHT;
    let mut fits = [false; 4];
    // In a narrow pane the least useful columns go first.
    for c in [Column::Folder, Column::Size, Column::Modified, Column::Kind] {
        let need = now.widths[c as usize] + GAP;
        if usable(c) && !now.hidden[c as usize] {
            if room < need {
                break;
            }
            room -= need;
            fits[c as usize] = true;
        }
    }
    let mut x = width - RIGHT;
    let mut out: Vec<_> = Column::ALL
        .into_iter()
        .rev()
        .filter(|c| fits[*c as usize])
        .map(|c| {
            let w = now.widths[c as usize];
            x -= w;
            let at = (c, x, w);
            x -= GAP;
            at
        })
        .collect();
    out.reverse();
    out
}

impl Pane {
    fn has_column(&self, c: Column) -> bool {
        c != Column::Folder || matches!(self.location(), Location::Search { .. } | Location::Tag(_) | Location::Recent | Location::Trash)
    }

    /// Column, left edge and width, from left to right, in a row `width` wide.
    pub fn columns_at(&self, width: i32) -> Vec<(Column, i32, i32)> {
        place(width, &NOW.get(), |c| self.has_column(c))
    }

    pub fn set_column_width(&self, c: Column, width: i32, keep: bool) {
        let mut now = NOW.get();
        now.widths[c as usize] = width.clamp(56, 480);
        NOW.set(now);
        if keep {
            save();
        }
        self.columns_changed();
    }

    pub fn column_hidden(&self, c: Column) -> bool {
        NOW.get().hidden[c as usize]
    }

    pub fn toggle_column(&self, c: Column) {
        let mut now = NOW.get();
        now.hidden[c as usize] ^= true;
        NOW.set(now);
        save();
        self.columns_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_panes_drop_columns() {
        let at = |w| place(w, &Columns::default(), |c| c != Column::Folder).iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!(at(1000), [Column::Modified, Column::Kind, Column::Size]);
        assert_eq!(at(520), [Column::Modified, Column::Size]);
        assert_eq!(at(300), []);
        let last = *place(1000, &Columns::default(), |_| true).last().unwrap();
        assert_eq!(last.1 + last.2, 1000 - RIGHT);
    }
}
