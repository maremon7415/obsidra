//! Which files a program wants to be offered: names as in a shell, or kinds of files.

use gtk::{gio, prelude::*};
use obsidra_core::{Entry, Kind};

/// What other programs may make us look at for every file.
const PATTERNS: usize = 300;
const LETTERS: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub name: String,
    /// As in the portal: 0 and a pattern, or 1 and a type such as "image/*".
    pub rules: Vec<(u32, String)>,
}

enum Part {
    Any,
    One,
    Is(char),
    /// Whether it is about all other characters, and from which to which.
    In(bool, Vec<(char, char)>),
}

/// `*`, `?`, `[abc]`, `[a-z]`, `[!x]` and `\` before a character that means itself.
fn parts(pattern: &str) -> Vec<Part> {
    let all: Vec<char> = pattern.chars().take(LETTERS).collect();
    let mut parts = vec![];
    let mut i = 0;
    while i < all.len() {
        let c = all[i];
        i += 1;
        parts.push(match c {
            '*' => Part::Any,
            '?' => Part::One,
            '\\' if i < all.len() => {
                i += 1;
                Part::Is(all[i - 1])
            }
            '[' => {
                let not = matches!(all.get(i), Some('!' | '^'));
                let from = i + not as usize;
                // A bracket that comes first is one of the characters.
                match all.iter().skip(from + 1).position(|c| *c == ']').map(|n| from + 1 + n) {
                    Some(end) => {
                        let (mut set, mut at) = (vec![], from);
                        while at < end {
                            let range = at + 2 < end && all[at + 1] == '-';
                            set.push((all[at], if range { all[at + 2] } else { all[at] }));
                            at += if range { 3 } else { 1 };
                        }
                        i = end + 1;
                        Part::In(not, set)
                    }
                    None => Part::Is('['),
                }
            }
            c => Part::Is(c),
        });
    }
    parts
}

/// Takes no longer than both lengths multiplied, whatever the pattern.
fn matches(parts: &[Part], name: &[char]) -> bool {
    let (mut p, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        let fits = match parts.get(p) {
            Some(Part::Any) => {
                star = Some((p, n));
                p += 1;
                continue;
            }
            Some(Part::One) => true,
            Some(Part::Is(c)) => *c == name[n],
            Some(Part::In(not, set)) => set.iter().any(|(a, z)| (*a..=*z).contains(&name[n])) != *not,
            None => false,
        };
        if fits {
            (p, n) = (p + 1, n + 1);
        } else if let Some((sp, sn)) = star {
            // The last star takes one more.
            star = Some((sp, sn + 1));
            (p, n) = (sp + 1, sn + 1);
        } else {
            return false;
        }
    }
    parts[p..].iter().all(|p| matches!(p, Part::Any))
}

impl Filter {
    /// Folders always fit: they lead to the files. May look into a file whose name says nothing.
    pub fn test(&self) -> impl Fn(&Entry) -> bool + Send + Sync + use<> {
        let of = |kind: u32| self.rules.iter().filter(move |r| r.0 == kind).map(|r| r.1.as_str()).take(PATTERNS);
        let names: Vec<Vec<Part>> = of(0).map(parts).collect();
        let types: Vec<String> = of(1).map(Into::into).collect();
        move |entry| {
            if entry.is_dir() {
                return true;
            }
            let name: Vec<char> = entry.display_name().chars().collect();
            if names.iter().any(|p| matches(p, &name)) {
                return true;
            }
            if types.is_empty() {
                return false;
            }
            let wanted = |kind: &str| types.iter().any(|t| t == "*/*" || t == "*" || gio::content_type_is_mime_type(kind, t));
            let (kind, unsure) = gio::content_type_guess(Some(&entry.name), None::<&[u8]>);
            if wanted(&kind) {
                return true;
            }
            let info = (unsure && entry.kind == Kind::File && !entry.broken)
                .then(|| gio::File::for_path(entry.path()).query_info("standard::content-type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok())
                .flatten();
            info.and_then(|i| i.content_type()).is_some_and(|k| wanted(&k))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(pattern: &str, name: &str) -> bool {
        matches(&parts(pattern), &name.chars().collect::<Vec<_>>())
    }

    #[test]
    fn names_as_in_a_shell() {
        assert!(fits("*.png", "a.b.png") && !fits("*.png", "a.PNG") && !fits("*.png", "a.png2"));
        assert!(fits("*.[pP][nN][gG]", "a.PnG") && fits("[a-c]?", "bx") && !fits("[!a-c]?", "bx") && fits("[^a]", "b"));
        assert!(fits("[]]", "]") && fits("[ab", "[ab") && fits("\\*", "*") && !fits("\\*", "x") && fits("a\\", "a\\"));
        assert!(fits("*", "") && fits("", "") && !fits("", "a") && fits("ছ*", "ছবি"));
        assert!(!fits(&"*a".repeat(400), &"a".repeat(255)));
    }

    #[test]
    fn types_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &[u8]| {
            std::fs::write(dir.path().join(name), text).unwrap();
            obsidra_core::list::entry_for(&dir.path().join(name)).unwrap()
        };
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let sub = obsidra_core::list::entry_for(&dir.path().join("sub")).unwrap();
        let test = Filter { name: "x".into(), rules: vec![(1, "image/*".into()), (0, "*.txt".into()), (9, "*".into())] }.test();
        assert!(test(&file("a.png", b"")) && test(&file("a.txt", b"")) && test(&sub));
        assert!(!test(&file("a.zip", b"")));
        assert!(test(&file("picture", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")) && !test(&file("plain", b"hello")));
    }
}
