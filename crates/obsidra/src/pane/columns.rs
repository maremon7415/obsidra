//! Which columns the details view has, in which order and how wide, and where they fall at a given width.

use obsidra_core::{lang::tr, mark, t};
use super::{Pane, look};
use crate::settings::{self, ViewMode};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;
use obsidra_core::Location;
use obsidra_core::meta::Need;
use obsidra_core::sort::SortBy;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Column {
    /// Where the file is; only in listings that mix folders.
    Folder,
    Modified,
    Kind,
    Size,
    Created,
    Opened,
    Permissions,
    Owner,
    Group,
    Extension,
    Tags,
    Rating,
    Comment,
    Items,
    Target,
    Dimensions,
    Taken,
    Camera,
    Duration,
    Title,
    Artist,
    Album,
    /// Where a search inside files found the words. It comes and goes with such a search.
    Line,
}

/// Column, title, order, first width, whether it is a number, and what has to be read for it.
type Facts = (Column, &'static str, Option<SortBy>, i32, bool, Need);

const FACTS: [Facts; 23] = [
    (Column::Folder, mark!("Folder"), Some(SortBy::Folder), 220, false, Need::NOTHING),
    (Column::Modified, mark!("Modified"), Some(SortBy::Modified), 132, false, Need::NOTHING),
    (Column::Kind, mark!("Type"), Some(SortBy::Type), 168, false, Need::NOTHING),
    (Column::Size, mark!("Size"), Some(SortBy::Size), 84, true, Need::NOTHING),
    (Column::Created, mark!("Created"), Some(SortBy::Created), 132, false, Need::NOTHING),
    (Column::Opened, mark!("Last opened"), Some(SortBy::Opened), 132, false, Need::STAT),
    (Column::Permissions, mark!("Permissions"), Some(SortBy::Permissions), 104, false, Need::NOTHING),
    (Column::Owner, mark!("Owner"), Some(SortBy::Owner), 92, false, Need::NOTHING),
    (Column::Group, mark!("Group"), Some(SortBy::Group), 92, false, Need::NOTHING),
    (Column::Extension, mark!("Extension"), Some(SortBy::Extension), 84, false, Need::NOTHING),
    (Column::Tags, mark!("Tags"), Some(SortBy::Tags), 120, false, Need::NOTHING),
    (Column::Rating, mark!("Rating"), Some(SortBy::Rating), 96, false, Need::NOTES),
    (Column::Comment, mark!("Comment"), Some(SortBy::Comment), 220, false, Need::NOTES),
    (Column::Items, mark!("Items"), Some(SortBy::Items), 72, true, Need::ITEMS),
    (Column::Target, mark!("Link target"), Some(SortBy::Target), 200, false, Need::STAT),
    (Column::Dimensions, mark!("Dimensions"), Some(SortBy::Dimensions), 108, true, Need::MEDIA),
    (Column::Taken, mark!("Date taken"), Some(SortBy::Taken), 132, false, Need::MEDIA),
    (Column::Camera, mark!("Camera"), Some(SortBy::Camera), 150, false, Need::MEDIA),
    (Column::Duration, mark!("Duration"), Some(SortBy::Duration), 80, true, Need::MEDIA),
    (Column::Title, mark!("Title"), Some(SortBy::Title), 180, false, Need::MEDIA),
    (Column::Artist, mark!("Artist"), Some(SortBy::Artist), 150, false, Need::MEDIA),
    (Column::Album, mark!("Album"), Some(SortBy::Album), 150, false, Need::MEDIA),
    (Column::Line, mark!("Found line"), None, 300, false, Need::NOTHING),
];

impl Column {
    /// Those one can choose.
    pub fn all() -> impl Iterator<Item = Column> {
        FACTS.iter().map(|f| f.0).filter(|c| *c != Column::Line)
    }

    fn facts(self) -> &'static Facts {
        &FACTS[self as usize]
    }

    /// The English title, which is also its name in actions.
    pub fn name(self) -> &'static str {
        self.facts().1
    }

    pub fn title(self, trash: bool) -> &'static str {
        match self {
            Column::Folder if trash => t!("Original place"),
            Column::Modified if trash => t!("Deleted"),
            _ => tr(self.facts().1),
        }
    }

    pub fn sort(self) -> Option<SortBy> {
        self.facts().2
    }

    /// Numbers stand on the right, so that they can be compared.
    pub fn is_number(self) -> bool {
        self.facts().4
    }

    pub fn need(self) -> Need {
        self.facts().5
    }
}

/// What has to be read to sort by this.
pub fn need_for(by: SortBy) -> Need {
    FACTS.iter().find(|f| f.2 == Some(by)).map_or(Need::NOTHING, |f| f.5)
}

/// The shown columns with their widths, from left to right.
pub type Columns = Vec<(Column, i32)>;

pub fn standard() -> Columns {
    FACTS[..4].iter().map(|f| (f.0, f.3)).collect()
}

const GAP: i32 = 24;
const RIGHT: i32 = 14;
const NAME_MIN: i32 = 190;

/// Left edge and width of each column in a row `width` wide. The four usual columns give way in a narrow
/// pane; ones that were chosen stay, and the pane scrolls sideways.
fn place(width: i32, text_x: i32, columns: &[(Column, i32)], chosen: bool) -> Vec<(Column, i32, i32)> {
    let mut room = width - text_x - NAME_MIN - RIGHT;
    let mut fits: Vec<Column> = columns.iter().map(|c| c.0).filter(|_| chosen).collect();
    if !chosen {
        // The least useful columns go first.
        for c in [Column::Line, Column::Folder, Column::Size, Column::Modified, Column::Kind] {
            let Some((_, w)) = columns.iter().find(|s| s.0 == c) else { continue };
            if room < w + GAP {
                continue;
            }
            room -= w + GAP;
            fits.push(c);
        }
    }
    let mut x = width - RIGHT;
    let mut out: Vec<_> = columns
        .iter()
        .rev()
        .filter(|c| fits.contains(&c.0))
        .map(|&(c, w)| {
            x -= w;
            let at = (c, x, w);
            x -= GAP;
            at
        })
        .collect();
    out.reverse();
    out
}

/// How wide `c` may become before the name runs out of room and another column would have to go.
fn widest(width: i32, text_x: i32, columns: &[(Column, i32)], c: Column) -> Option<i32> {
    let places = place(width, text_x, columns, false);
    let spare = places.first()?.1 - GAP - text_x - NAME_MIN;
    places.iter().find(|p| p.0 == c).map(|p| p.2 + spare)
}

impl Pane {
    /// The columns of this folder; Folder only counts where files from many folders are listed.
    pub fn columns(&self) -> Columns {
        let mixed = self.lists_many_folders();
        let all = self.imp().columns.borrow();
        let line = matches!(&self.location(), Location::Search { contents, query, .. } if *contents || query.contains("content:"));
        let line = line.then(|| all.iter().copied().find(|c| c.0 == Column::Line).unwrap_or((Column::Line, Column::Line.facts().3)));
        line.into_iter().chain(all.iter().copied().filter(|c| c.0 != Column::Line && (mixed || c.0 != Column::Folder))).collect()
    }

    pub fn lists_many_folders(&self) -> bool {
        matches!(self.location(), Location::Search { .. } | Location::Below(_) | Location::Tag(_) | Location::Recent | Location::Trash)
    }

    /// Column, left edge and width, from left to right, in a row `width` wide.
    pub fn columns_at(&self, width: i32) -> Vec<(Column, i32, i32)> {
        place(width, self.text_x(), &self.columns(), self.chose_columns())
    }

    fn chose_columns(&self) -> bool {
        let standard = standard();
        self.imp().columns.borrow().iter().any(|(c, _)| *c != Column::Line && !standard.iter().any(|s| s.0 == *c))
    }

    /// Narrower than this the details view scrolls sideways.
    pub(super) fn least_width(&self) -> i32 {
        if self.view() != ViewMode::Details || !self.chose_columns() {
            return 0;
        }
        // 18 is the edge and the margin of a row.
        self.text_x() + NAME_MIN + RIGHT + 18 + self.columns().iter().map(|c| c.1 + GAP).sum::<i32>()
    }

    /// Shows these columns. `keep` remembers them for this folder.
    pub fn set_columns(&self, columns: Columns, keep: bool) {
        self.imp().columns.replace(columns.clone());
        if keep {
            look::update(&self.location(), |l| l.columns = Some(columns));
        }
        self.columns_changed();
    }

    /// `row` is how wide a row is.
    pub fn set_column_width(&self, c: Column, mut width: i32, row: i32, keep: bool) {
        // Chosen columns never go; the pane scrolls sideways.
        if !self.chose_columns() && let Some(most) = widest(row, self.text_x(), &self.columns(), c) {
            width = width.min(most);
        }
        let mut columns = self.imp().columns.borrow().clone();
        if let Some(found) = columns.iter_mut().find(|s| s.0 == c) {
            found.1 = width.clamp(56, 480);
        } else if c == Column::Line {
            columns.push((c, width.clamp(56, 480)));
        }
        self.set_columns(columns, keep);
    }

    pub fn has_column(&self, c: Column) -> bool {
        self.imp().columns.borrow().iter().any(|s| s.0 == c)
    }

    pub fn toggle_column(&self, c: Column) {
        let mut columns = self.imp().columns.borrow().clone();
        if self.has_column(c) {
            columns.retain(|s| s.0 != c);
        } else {
            columns.push((c, c.facts().3));
        }
        self.set_columns(columns, true);
        if self.has_column(c) {
            // The new one is the last, which may be out of sight until the rows are laid out wider.
            glib::timeout_add_local_once(std::time::Duration::from_millis(50), glib::clone!(#[weak(rename_to = pane)] self, move || {
                let across = pane.imp().scroller.hadjustment();
                across.set_value(if pane.direction() == gtk::TextDirection::Rtl { 0.0 } else { across.upper() });
            }));
        }
        self.wake_thumbnails();
    }

    /// Puts a column before another one, or at the end.
    pub fn move_column(&self, c: Column, before: Option<Column>) {
        let mut columns = self.imp().columns.borrow().clone();
        let Some(from) = columns.iter().position(|s| s.0 == c).filter(|_| before != Some(c)) else { return };
        let moved = columns.remove(from);
        let to = before.and_then(|b| columns.iter().position(|s| s.0 == b)).unwrap_or(columns.len());
        columns.insert(to, moved);
        self.set_columns(columns, true);
    }

    /// What is chosen here becomes what every folder shows.
    pub fn columns_everywhere(&self) {
        let columns = self.imp().columns.borrow().clone();
        look::forget_columns();
        settings::update(|s| s.columns = columns);
    }

    pub fn standard_columns(&self) {
        look::update(&self.location(), |l| l.columns = None);
        self.set_columns(settings::get().columns.clone(), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_panes_drop_columns() {
        let plain: Columns = standard().into_iter().filter(|c| c.0 != Column::Folder).collect();
        let at = |w| place(w, 46, &plain, false).iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!(at(1000), [Column::Modified, Column::Kind, Column::Size]);
        assert_eq!(at(520), [Column::Modified, Column::Size]);
        assert_eq!(at(300), []);
        let last = *place(1000, 46, &standard(), false).last().unwrap();
        assert_eq!(last.1 + last.2, 1000 - RIGHT);
        assert_eq!(place(300, 46, &plain, true).len(), 3);
        // Dragged as wide as it goes, a column pushes none of the others out.
        for c in [Column::Modified, Column::Kind, Column::Size] {
            let mut wide = plain.clone();
            let most = widest(1000, 46, &plain, c).unwrap();
            wide.iter_mut().find(|w| w.0 == c).unwrap().1 = most;
            assert_eq!(place(1000, 46, &wide, false).len(), 3);
            assert_eq!(widest(1000, 46, &wide, c), Some(most));
            wide.iter_mut().find(|w| w.0 == c).unwrap().1 += 1;
            assert_eq!(place(1000, 46, &wide, false).len(), 2);
        }
    }

    #[test]
    fn every_column_is_in_its_place() {
        assert!(FACTS.iter().enumerate().all(|(i, f)| f.0 as usize == i));
    }
}
