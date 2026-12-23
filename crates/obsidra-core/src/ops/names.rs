//! Picking file names: free ones, copies, and which ones are allowed.

use crate::{t, tc};
use super::sys;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Longest name Linux filesystems take, in bytes.
pub const MAX: usize = 255;

/// Splits "a.tar.gz" into "a" and ".tar.gz"; dotfiles and folders have no extension.
pub fn split(name: &OsStr, is_dir: bool) -> (&[u8], &[u8]) {
    let name = name.as_bytes();
    let dot = |s: &[u8]| s.iter().rposition(|&b| b == b'.').filter(|&at| at > 0 && at + 1 < s.len());
    let Some(at) = dot(name).filter(|_| !is_dir) else { return (name, b"") };
    // "Report v1. final draft" has no extension.
    if name[at..].contains(&b' ') {
        return (name, b"");
    }
    let at = match dot(&name[..at]) {
        Some(tar) if name[tar..at].eq_ignore_ascii_case(b".tar") => tar,
        _ => at,
    };
    name.split_at(at)
}

/// stem + middle + ext, with the stem cut to fit in `max` bytes and never inside a character.
pub fn join(stem: &[u8], middle: &str, ext: &[u8], max: usize) -> OsString {
    let mut end = stem.len().min(max.saturating_sub(middle.len() + ext.len()));
    while end < stem.len() && end > 0 && stem[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    OsString::from_vec([&stem[..end], middle.as_bytes(), ext].concat())
}

/// A name nobody uses: "a (copy).txt", "a (copy 2).txt" for copies, "a (2).txt" otherwise.
pub fn free(path: &Path, is_dir: bool, copy: bool, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let (stem, ext) = split(sys::name(path), is_dir);
    let word = if copy { tc!("in the name of a file", "copy") } else { "" };
    // The copy of "a (copy)" is "a (copy 2)", not "a (copy) (copy)".
    let (base, from) = numbered(stem, word).unwrap_or((stem, 1));
    (from..)
        .map(|n| match (copy, n) {
            (true, 1) => format!(" ({word})"),
            (true, n) => format!(" ({word} {n})"),
            (false, n) => format!(" ({})", n + 1),
        })
        .map(|middle| path.with_file_name(join(base, &middle, ext, MAX)))
        .find(|p| !taken(p) && !sys::exists(p))
        .expect("numbers do not run out")
}

/// "a (copy 3)" -> ("a", 4) for "copy"; "a (3)" -> ("a", 3), as plain numbers start at 2.
fn numbered<'a>(stem: &'a [u8], word: &str) -> Option<(&'a [u8], u32)> {
    let open = stem.iter().rposition(|&b| b == b'(').filter(|&at| at > 1 && stem[at - 1] == b' ')?;
    let inner = std::str::from_utf8(stem[open + 1..].strip_suffix(b")")?).ok()?;
    let base = &stem[..open - 1];
    if word.is_empty() {
        // A year in brackets is part of the name.
        return inner.parse().ok().filter(|n| (2..1000).contains(n)).map(|n| (base, n));
    }
    let rest = inner.strip_prefix(word)?;
    if rest.is_empty() { Some((base, 2)) } else { rest.trim().parse::<u32>().ok().filter(|n| *n < 1_000_000).map(|n| (base, n + 1)) }
}

/// Why a name can't be used, in words for the person typing it.
pub fn problem(name: &OsStr) -> Option<&'static str> {
    let bytes = name.as_bytes();
    match bytes {
        b"" => Some(t!("Type a name")),
        b"." | b".." => Some(t!("\".\" and \"..\" have a special meaning, use another name")),
        _ if bytes.contains(&b'/') => Some(t!("A name can not contain \"/\"")),
        _ if bytes.contains(&0) => Some(t!("A name can not contain a null character")),
        _ if bytes.len() > MAX => Some(t!("This name is too long")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn free_in(taken: &[&str], name: &str, is_dir: bool, copy: bool) -> String {
        let t = tempfile::tempdir().unwrap();
        taken.iter().for_each(|n| std::fs::write(t.path().join(n), "").unwrap());
        free(&t.path().join(name), is_dir, copy, |_| false).file_name().unwrap().to_string_lossy().into()
    }

    #[test]
    fn copies_get_readable_names() {
        assert_eq!(free_in(&[], "a.tar.gz", false, true), "a (copy).tar.gz");
        assert_eq!(free_in(&["a (copy).tar.gz"], "a.tar.gz", false, true), "a (copy 2).tar.gz");
        assert_eq!(free_in(&[], "a (copy).tar.gz", false, true), "a (copy 2).tar.gz");
        assert_eq!(free_in(&[], "a (copy 9).txt", false, true), "a (copy 10).txt");
        assert_eq!(free_in(&[], ".bashrc", false, true), ".bashrc (copy)");
        assert_eq!(free_in(&[], "v1.2", true, true), "v1.2 (copy)");
        assert_eq!(free_in(&[], "a.txt", false, false), "a (2).txt");
        assert_eq!(free_in(&["a (2).txt"], "a.txt", false, false), "a (3).txt");
        assert_eq!(free_in(&[], "a (2).txt", false, false), "a (3).txt");
        assert_eq!(free_in(&[], "Film (1999).mkv", false, false), "Film (1999) (2).mkv");
    }

    #[test]
    fn long_and_odd_names_fit() {
        let long = format!("{}.txt", "é".repeat(125));
        let new = free_in(&[], &long, false, true);
        assert!(new.len() <= MAX && new.ends_with("é (copy).txt"), "{new}");
        let odd = Path::new("/nowhere").join(OsStr::from_bytes(b"\xff.txt"));
        assert_eq!(free(&odd, false, true, |_| false).file_name().unwrap().as_bytes(), b"\xff (copy).txt");
        assert!(problem(OsStr::new("a/b")).is_some() && problem(OsStr::new("a b")).is_none());
    }
}
