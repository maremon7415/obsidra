//! Cutting a listing into groups with a title: by letter, kind, date, size or tag.

use crate::{lang::{self, tr}, mark, t, tn};
use crate::entry::Entry;
use crate::format::{self, local_time};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupBy {
    #[default]
    Nothing,
    Name,
    Kind,
    Date,
    Size,
    Tag,
    /// Only in listings that mix folders.
    Folder,
}

/// Rows `start` to `start + len` of the listing belong together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub title: String,
    pub start: u32,
    pub len: u32,
}

/// Moves the entries of each group together and keeps their order inside it. `rank` gives the place
/// of the group and what it is called.
pub fn gather(entries: &mut Vec<Arc<Entry>>, backwards: bool, rank: impl Fn(&Entry) -> (i64, String) + Sync) -> Vec<Group> {
    let mut rows: Vec<(i64, String, Arc<Entry>)> = std::mem::take(entries)
        .into_par_iter()
        .map(|e| {
            let (at, title) = rank(&e);
            (if backwards { -at } else { at }, title, e)
        })
        .collect();
    // Stable: the listing is sorted already.
    rows.par_sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut groups: Vec<Group> = vec![];
    entries.reserve(rows.len());
    for (_, title, e) in rows {
        match groups.last_mut() {
            Some(g) if g.title == title => g.len += 1,
            _ => groups.push(Group { title, start: entries.len() as u32, len: 1 }),
        }
        entries.push(e);
    }
    groups
}

/// The first letter; digits and signs share a group of their own before the letters.
pub fn letter(name: &str) -> (i64, String) {
    let first = name.trim_start_matches('.').chars().next().unwrap_or('#');
    if first.is_numeric() {
        return (1, t!("0 to 9").into());
    }
    if !first.is_alphabetic() {
        return (0, t!("Signs").into());
    }
    let upper = first.to_uppercase().next().unwrap_or(first);
    (2 + upper as i64, upper.into())
}

pub fn size(bytes: u64) -> (i64, String) {
    const BANDS: [(u64, &str); 7] = [(1 << 30, mark!("Over 1 GB")), (100 << 20, mark!("100 MB to 1 GB")), (10 << 20, mark!("10 to 100 MB")), (1 << 20, mark!("1 to 10 MB")), (100 << 10, mark!("100 KB to 1 MB")), (1, mark!("Under 100 KB")), (0, mark!("Empty"))];
    let at = BANDS.iter().position(|(from, _)| bytes >= *from).expect("0 is the last band");
    (at as i64, tr(BANDS[at].1).into())
}

/// Days of the calendar since 1970, counted where the computer is.
fn day(tm: &libc::tm) -> i64 {
    // SAFETY: timegm reads the plain struct it is given.
    unsafe { libc::timegm(&mut libc::tm { tm_hour: 0, tm_min: 0, tm_sec: 0, ..*tm }).div_euclid(86_400) }
}

/// The calendar around one moment, so that 100,000 dates are judged against the same "today".
pub struct Calendar {
    today: i64,
    week: i64,
    year: i32,
    month: i32,
    /// Every month of every year gets a group, not only those of this year.
    months: bool,
}

impl Calendar {
    pub fn new(now: i64, months: bool) -> Self {
        let tm = local_time(now);
        let today = day(&tm);
        // shortcut: weeks start on Monday, ask the locale when someone misses Sunday.
        Calendar { today, week: today - i64::from(tm.tm_wday + 6) % 7, year: tm.tm_year + 1900, month: tm.tm_mon, months }
    }

    pub fn group(&self, at: i64) -> (i64, String) {
        const MONTHS: [&str; 12] = [mark!("January"), mark!("February"), mark!("March"), mark!("April"), mark!("May"), mark!("June"), mark!("July"), mark!("August"), mark!("September"), mark!("October"), mark!("November"), mark!("December")];
        let tm = local_time(at);
        let (day, year, month) = (day(&tm), tm.tm_year + 1900, tm.tm_mon);
        let near = if day > self.today {
            Some((0, t!("Later than today")))
        } else if day == self.today {
            Some((1, t!("Today")))
        } else if day == self.today - 1 {
            Some((2, t!("Yesterday")))
        } else if day >= self.week {
            Some((3, t!("Earlier this week")))
        } else if day >= self.week - 7 {
            Some((4, t!("Last week")))
        } else if (year, month) == (self.year, self.month) {
            Some((5, t!("Earlier this month")))
        } else {
            None
        };
        if let Some((rank, title)) = near {
            return (rank, title.into());
        }
        let back = i64::from(self.year - year) * 12 + i64::from(self.month - month);
        if year == self.year {
            (10 + back, tr(MONTHS[month as usize]).into())
        } else if self.months {
            (10 + back, t!("{month} {year}", month = tr(MONTHS[month as usize]), year))
        } else {
            (10 + i64::from(self.year - year) * 12, year.to_string())
        }
    }
}

/// "1,204 items", and how many of them are picked.
pub fn count(len: usize, picked: usize) -> String {
    let all = tn!("{n} item", "{n} items", n = len);
    match picked {
        0 => all,
        n if n == len => t!("{all}, all selected", all),
        n => t!("{all}, {count} selected", all, count = lang::number(n as u64)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: i32, d: i32) -> i64 {
        // SAFETY: a zeroed tm with a date is all mktime needs.
        unsafe { libc::mktime(&mut libc::tm { tm_year: y - 1900, tm_mon: m - 1, tm_mday: d, tm_hour: 12, tm_isdst: -1, ..std::mem::zeroed() }) }
    }

    #[test]
    fn dates() {
        // A Tuesday.
        let c = Calendar::new(at(2026, 12, 22), false);
        let title = |y, m, d| c.group(at(y, m, d)).1;
        let all = [(2026, 12, 23), (2026, 12, 22), (2026, 12, 21), (2026, 12, 20), (2026, 12, 14), (2026, 12, 13), (2026, 11, 30), (2026, 1, 1), (2025, 12, 31), (2019, 1, 1)];
        let titles = ["Later than today", "Today", "Yesterday", "Last week", "Last week", "Earlier this month", "November", "January", "2025", "2019"];
        assert_eq!(all.map(|(y, m, d)| title(y, m, d)), titles);
        let ranks = all.map(|(y, m, d)| c.group(at(y, m, d)).0);
        assert!(ranks.is_sorted(), "{ranks:?}");
        assert_eq!(Calendar::new(at(2026, 12, 25), false).group(at(2026, 12, 22)).1, "Earlier this week");
        assert_eq!(Calendar::new(at(2026, 12, 22), true).group(at(2025, 3, 2)).1, "March 2025");
    }

    #[test]
    fn letters_and_sizes() {
        assert_eq!([letter(".bashrc").1, letter("édith").1, letter("7up").1, letter("_x").1, letter("ছবি").1], ["B", "É", "0 to 9", "Signs", "ছ"]);
        assert!(letter("7").0 < letter("a").0 && letter("a").0 < letter("Z").0);
        assert_eq!([size(0).1, size(5).1, size(1 << 20).1, size(u64::MAX).1], ["Empty", "Under 100 KB", "1 to 10 MB", "Over 1 GB"]);
        assert!(size(u64::MAX).0 < size(0).0);
    }

    #[test]
    fn groups_keep_the_order_inside() {
        let file = |name: &str| Arc::new(Entry { dir: std::path::Path::new("/").into(), name: name.into(), kind: crate::Kind::File, is_link: false, broken: false, size: 0, modified: 0, created: None, mode: 0, uid: 0, gid: 0 });
        let mut all: Vec<_> = ["b2", "a1", "b1", "a2"].map(file).into();
        let groups = gather(&mut all, false, |e| letter(&e.display_name()));
        assert_eq!(all.iter().map(|e| e.display_name()).collect::<Vec<_>>(), ["a1", "a2", "b2", "b1"]);
        assert_eq!(groups, [Group { title: "A".into(), start: 0, len: 2 }, Group { title: "B".into(), start: 2, len: 2 }]);
        assert_eq!(gather(&mut all, true, |e| letter(&e.display_name()))[0].title, "B");
    }
}
