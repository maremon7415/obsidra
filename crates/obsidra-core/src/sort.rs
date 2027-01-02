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
    // An entry does not know these: they need `sort_with` and somebody who read the files.
    Created,
    Opened,
    Permissions,
    Owner,
    Group,
    Extension,
    Tags,
    Items,
    Target,
    Dimensions,
    Taken,
    Camera,
    Duration,
    Title,
    Artist,
    Album,
    Rating,
    Comment,
    /// The folder a file is in; only in listings that mix folders.
    Folder,
    /// As a search over everything found them. Whoever has the rows keeps them in that order.
    Match,
}

impl SortBy {
    /// Newest, largest and longest come first when someone starts to sort by these.
    pub fn starts_high(self) -> bool {
        use SortBy::*;
        matches!(self, Modified | Size | Created | Opened | Items | Dimensions | Taken | Duration | Rating)
    }
}

/// What a file is sorted by when its entry alone can't tell.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Number(i64),
    Text(Box<str>),
}

impl Value {
    fn compare(&self, other: &Value) -> Ordering {
        match (self, other) {
            (Value::Text(a), Value::Text(b)) => natural(a.as_bytes(), b.as_bytes()),
            _ => self.cmp(other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
    pub folders_first: bool,
    /// Names starting with a dot come first, as a group, whatever the order is by.
    #[serde(default)]
    pub hidden_first: bool,
    /// Among equals: a second column and whether it goes from high to low. Only what an entry knows itself.
    #[serde(default)]
    pub then: Option<(SortBy, bool)>,
}

impl Default for Sort {
    fn default() -> Self {
        Sort { by: SortBy::Name, descending: false, folders_first: true, hidden_first: false, then: None }
    }
}

pub fn sort<T: std::ops::Deref<Target = Entry> + Send + Sync>(entries: &mut [T], how: Sort) {
    let ending = [Some(how.by), how.then.map(|t| t.0)].iter().any(|by| matches!(by, Some(SortBy::Type | SortBy::Extension)));
    if !ending && entries.iter().all(|e| e.name.as_encoded_bytes().is_ascii()) {
        return entries.par_sort_unstable_by(|a, b| compare(a, b, how));
    }
    // What a comparison would have to write down first is written down once for each file.
    type Key = (Option<Vec<u8>>, String, usize);
    fn name<'a>(key: &'a Key, e: &'a Entry) -> &'a [u8] {
        key.0.as_deref().unwrap_or(e.name.as_encoded_bytes())
    }
    let mut keys: Vec<Key> = entries.par_iter().enumerate().map(|(i, e)| {
        let name = e.name.as_encoded_bytes();
        ((!name.is_ascii()).then(|| fold(name)), if ending { e.extension() } else { String::new() }, i)
    }).collect();
    keys.par_sort_unstable_by(|a, b| {
        let (one, two) = (&*entries[a.2], &*entries[b.2]);
        order(one, two, how, || a.1.cmp(&b.1), || natural_bytes(name(a, one), name(b, two)))
    });
    let mut to = vec![0; keys.len()];
    keys.iter().enumerate().for_each(|(at, k)| to[k.2] = at);
    for i in 0..to.len() {
        while to[i] != i {
            let at = to[i];
            entries.swap(i, at);
            to.swap(i, at);
        }
    }
}

/// Like `sort`, by a value found elsewhere. Files without one come last whichever way the order goes.
pub fn sort_with<T: std::ops::Deref<Target = Entry> + Send>(entries: &mut Vec<T>, how: Sort, value: impl Fn(&Entry) -> Option<Value> + Sync) {
    let plain = Sort { by: SortBy::Name, descending: false, ..how };
    let mut rows: Vec<(Option<Value>, T)> = std::mem::take(entries).into_par_iter().map(|e| (value(&e), e)).collect();
    rows.par_sort_unstable_by(|(va, a), (vb, b)| {
        if how.hidden_first && a.is_hidden() != b.is_hidden() {
            return b.is_hidden().cmp(&a.is_hidden());
        }
        if how.folders_first && a.is_dir() != b.is_dir() {
            return b.is_dir().cmp(&a.is_dir());
        }
        let main = match (va, vb) {
            (Some(a), Some(b)) if how.descending => b.compare(a),
            (Some(a), Some(b)) => a.compare(b),
            _ => vb.is_some().cmp(&va.is_some()),
        };
        main.then_with(|| compare(a, b, plain))
    });
    entries.extend(rows.into_iter().map(|(_, e)| e));
}

pub fn compare(a: &Entry, b: &Entry, how: Sort) -> Ordering {
    order(a, b, how, || a.extension().cmp(&b.extension()), || natural(a.name.as_encoded_bytes(), b.name.as_encoded_bytes()))
}

fn order(a: &Entry, b: &Entry, how: Sort, endings: impl Fn() -> Ordering, names: impl Fn() -> Ordering) -> Ordering {
    if how.hidden_first && a.is_hidden() != b.is_hidden() {
        return b.is_hidden().cmp(&a.is_hidden());
    }
    if how.folders_first && a.is_dir() != b.is_dir() {
        return b.is_dir().cmp(&a.is_dir());
    }
    // Files from many folders can share a name; then the folder keeps the order the same every time.
    let names = || names().then_with(|| a.name.cmp(&b.name)).then_with(|| a.dir.cmp(&b.dir));
    let by = |column: SortBy, descending: bool| {
        let order = match column {
            SortBy::Size => a.size.cmp(&b.size),
            SortBy::Modified => a.modified.cmp(&b.modified),
            SortBy::Type | SortBy::Extension => endings(),
            SortBy::Created => a.created.cmp(&b.created),
            SortBy::Folder if a.dir != b.dir => natural(a.dir.as_os_str().as_encoded_bytes(), b.dir.as_os_str().as_encoded_bytes()).then_with(|| a.dir.cmp(&b.dir)),
            SortBy::Permissions => (a.mode & 0o7777).cmp(&(b.mode & 0o7777)),
            _ => names(),
        };
        if descending { order.reverse() } else { order }
    };
    // Equal sizes, dates and types fall back to the second column, and in the end to A to Z.
    by(how.by, how.descending).then_with(|| how.then.map_or(Ordering::Equal, |(column, descending)| by(column, descending))).then_with(names)
}

/// "img2" before "img10", ignoring case and a leading dot. "a.txt" comes before "a (copy).txt" and that before
/// "a (copy 2).txt": where a name or a bracket ends counts before everything that could follow.
pub fn natural(a: &[u8], b: &[u8]) -> Ordering {
    if !a.is_ascii() || !b.is_ascii() {
        return natural_bytes(&fold(a), &fold(b));
    }
    natural_bytes(a, b)
}

fn fold(name: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(name).to_lowercase().into_bytes()
}

fn natural_bytes(a: &[u8], b: &[u8]) -> Ordering {
    let dot = |s: &'_ [u8]| usize::from(s.len() > 1 && s[0] == b'.');
    let (mut i, mut j) = (dot(a), dot(b));
    let rank = |c: u8| match c { b'.' => 0, b')' => 1, c => c.to_ascii_lowercase() };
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
            let by_letter = rank(a[i]).cmp(&rank(b[j]));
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
    fn missing_values_come_last_both_ways() {
        let file = |name: &str| Entry { dir: std::path::Path::new("/").into(), name: name.into(), kind: crate::Kind::File, is_link: false, broken: false, size: 0, modified: 0, created: None, mode: 0, uid: 0, gid: 0 };
        let order = |descending| {
            let mut all: Vec<_> = ["a9", "b", "c10", "d10"].map(|n| Box::new(file(n))).into();
            sort_with(&mut all, Sort { by: SortBy::Artist, descending, folders_first: true, hidden_first: false, then: None }, |e| e.name.to_str().unwrap().get(1..).filter(|t| !t.is_empty()).map(|t| Value::Text(t.into())));
            all.iter().map(|e| e.name.to_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(order(false), ["a9", "c10", "d10", "b"]);
        assert_eq!(order(true), ["c10", "d10", "a9", "b"]);
    }

    #[test]
    fn many_are_sorted_as_two_are_compared() {
        let names = ["b.TXT", "Édith.jpg", "a10.txt", "a2.txt", "éa.jpg", "ছবি ১০.png", "ছবি ২.png", ".hidden", "Zoo", "zoo", "x.JPG", "\u{1f600}"];
        let file = |name: &str| Entry { dir: std::path::Path::new("/").into(), name: name.into(), kind: if name.contains('.') { crate::Kind::File } else { crate::Kind::Dir }, is_link: false, broken: false, size: 0, modified: 0, created: None, mode: 0, uid: 0, gid: 0 };
        for by in [SortBy::Name, SortBy::Type, SortBy::Size] {
            for descending in [false, true] {
                for hidden_first in [false, true] {
                    let how = Sort { by, descending, folders_first: true, hidden_first, then: None };
                    let mut all: Vec<_> = names.map(|n| Box::new(file(n))).into();
                    let mut plain = all.clone();
                    sort(&mut all, how);
                    plain.sort_by(|a, b| compare(a, b, how));
                    assert_eq!(all, plain);
                }
            }
        }
    }

    #[test]
    fn a_second_column() {
        let file = |name: &str, size| Entry { dir: std::path::Path::new("/").into(), name: name.into(), kind: crate::Kind::File, is_link: false, broken: false, size, modified: 0, created: None, mode: 0, uid: 0, gid: 0 };
        let mut all: Vec<_> = [file("a.txt", 1), file("b.jpg", 1), file("c.jpg", 9)].map(Box::new).into();
        sort(&mut all, Sort { by: SortBy::Type, then: Some((SortBy::Size, true)), ..Sort::default() });
        assert_eq!(all.iter().map(|e| e.name.to_str().unwrap()).collect::<Vec<_>>(), ["c.jpg", "b.jpg", "a.txt"]);
    }

    #[test]
    fn hidden_first_puts_dot_names_on_top() {
        let file = |name: &str, kind: crate::Kind| Entry { dir: std::path::Path::new("/").into(), name: name.into(), kind, is_link: false, broken: false, size: 0, modified: 0, created: None, mode: 0, uid: 0, gid: 0 };
        let names = |all: &Vec<Box<Entry>>| all.iter().map(|e| e.name.to_str().unwrap().to_owned()).collect::<Vec<_>>();
        let mut all: Vec<_> = [".config", ".bashrc", "apple", "banana", ".zshrc"].into_iter().map(|n| Box::new(file(n, match n { ".config" | "banana" => crate::Kind::Dir, _ => crate::Kind::File }))).collect();
        // Folders first inside each group, then A to Z ignoring the dot.
        sort(&mut all, Sort { by: SortBy::Name, descending: false, folders_first: true, hidden_first: true, then: None });
        assert_eq!(names(&all), [".config", ".bashrc", ".zshrc", "banana", "apple"]);
        // Mixed: folders first overall, dot names under their letter (.config under c, after banana).
        sort(&mut all, Sort { by: SortBy::Name, descending: false, folders_first: true, hidden_first: false, then: None });
        assert_eq!(names(&all), ["banana", ".config", "apple", ".bashrc", ".zshrc"]);
    }

    #[test]
    fn hidden_first_applies_to_size_both_ways() {
        let file = |name: &str, size| Entry { dir: std::path::Path::new("/").into(), name: name.into(), kind: crate::Kind::File, is_link: false, broken: false, size, modified: 0, created: None, mode: 0, uid: 0, gid: 0 };
        let names = |all: &Vec<Box<Entry>>| all.iter().map(|e| e.name.to_str().unwrap().to_owned()).collect::<Vec<_>>();
        let mut all: Vec<_> = [".small", "big", ".mid", "tiny"].into_iter().map(|n| Box::new(file(n, match n { ".small" => 1, ".mid" => 5, "tiny" => 2, _ => 9 }))).collect();
        sort(&mut all, Sort { by: SortBy::Size, descending: false, folders_first: true, hidden_first: true, then: None });
        assert_eq!(names(&all), [".small", ".mid", "tiny", "big"]);
        // Descending turns each group around, but the hidden group stays on top.
        sort(&mut all, Sort { by: SortBy::Size, descending: true, folders_first: true, hidden_first: true, then: None });
        assert_eq!(names(&all), [".mid", ".small", "big", "tiny"]);
    }

    #[test]
    fn hidden_first_applies_to_sort_with() {
        let file = |name: &str, size| Entry { dir: std::path::Path::new("/").into(), name: name.into(), kind: crate::Kind::File, is_link: false, broken: false, size, modified: 0, created: None, mode: 0, uid: 0, gid: 0 };
        let mut all: Vec<_> = [".a", "b", ".c", "d"].into_iter().map(|n| Box::new(file(n, match n { ".a" => 3, ".c" => 2, "b" => 1, _ => 4 }))).collect();
        sort_with(&mut all, Sort { by: SortBy::Size, descending: false, folders_first: true, hidden_first: true, then: None }, |e| Some(Value::Number(e.size as i64)));
        assert_eq!(all.iter().map(|e| e.name.to_str().unwrap().to_owned()).collect::<Vec<_>>(), [".c", ".a", "b", "d"]);
    }

    #[test]
    fn natural_order() {
        let mut v = ["img10", "IMG2", "img1", ".img3", "Édith", "zoo", "a01", "a1", "a"];
        v.sort_by(|a, b| natural(a.as_bytes(), b.as_bytes()));
        assert_eq!(v, ["a", "a01", "a1", "img1", "IMG2", ".img3", "img10", "zoo", "Édith"]);
        let copies = ["a.txt", "a (copy).txt", "a (copy 2).txt", "a (copy 10).txt", "a-2.txt", "a2.txt"];
        let mut v = copies;
        v.reverse();
        v.sort_by(|a, b| natural(a.as_bytes(), b.as_bytes()));
        assert_eq!(v, copies);
    }
}
