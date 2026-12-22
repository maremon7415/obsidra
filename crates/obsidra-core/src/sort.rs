use crate::entry::Entry;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
    pub folders_first: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Sort { by: SortBy::Name, descending: false, folders_first: true }
    }
}

pub fn sort<T: std::ops::Deref<Target = Entry> + Send>(entries: &mut [T], how: Sort) {
    entries.par_sort_unstable_by(|a, b| compare(a, b, how));
}

pub fn compare(a: &Entry, b: &Entry, how: Sort) -> Ordering {
    if how.folders_first && a.is_dir() != b.is_dir() {
        return b.is_dir().cmp(&a.is_dir());
    }
    let names = || natural(a.name.as_encoded_bytes(), b.name.as_encoded_bytes()).then_with(|| a.name.cmp(&b.name));
    let main = match how.by {
        SortBy::Name => names(),
        SortBy::Size => a.size.cmp(&b.size),
        SortBy::Modified => a.modified.cmp(&b.modified),
        SortBy::Type => a.extension().cmp(&b.extension()),
    };
    // Equal sizes, dates and types always fall back to A to Z.
    (if how.descending { main.reverse() } else { main }).then_with(names)
}

/// "img2" before "img10", ignoring case and a leading dot.
pub fn natural(a: &[u8], b: &[u8]) -> Ordering {
    if !a.is_ascii() || !b.is_ascii() {
        let fold = |s: &[u8]| String::from_utf8_lossy(s).to_lowercase().into_bytes();
        return natural_bytes(&fold(a), &fold(b));
    }
    natural_bytes(a, b)
}

fn natural_bytes(a: &[u8], b: &[u8]) -> Ordering {
    let dot = |s: &'_ [u8]| usize::from(s.len() > 1 && s[0] == b'.');
    let (mut i, mut j) = (dot(a), dot(b));
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let run = |s: &[u8], mut at: usize| {
                while at < s.len() && s[at] == b'0' {
                    at += 1;
                }
                let start = at;
                while at < s.len() && s[at].is_ascii_digit() {
                    at += 1;
                }
                (start, at)
            };
            let ((s1, e1), (s2, e2)) = (run(a, i), run(b, j));
            let by_value = (e1 - s1).cmp(&(e2 - s2)).then_with(|| a[s1..e1].cmp(&b[s2..e2]));
            if by_value != Ordering::Equal {
                return by_value;
            }
            (i, j) = (e1, e2);
        } else {
            let by_letter = a[i].to_ascii_lowercase().cmp(&b[j].to_ascii_lowercase());
            if by_letter != Ordering::Equal {
                return by_letter;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = ["img10", "IMG2", "img1", ".img3", "Édith", "zoo", "a01", "a1", "a"];
        v.sort_by(|a, b| natural(a.as_bytes(), b.as_bytes()));
        assert_eq!(v, ["a", "a01", "a1", "img1", "IMG2", ".img3", "img10", "zoo", "Édith"]);
    }
}
