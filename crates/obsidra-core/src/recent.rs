//! Recently used files, from the list every desktop app shares (recently-used.xbel).

use crate::{Entry, Kind, list};
use rayon::prelude::*;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// Files that still exist with the time they were last used, newest first.
pub fn files(limit: usize) -> Vec<(Entry, i64)> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data = std::env::var_os("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
    let mut used = parse(&std::fs::read_to_string(data.join("recently-used.xbel")).unwrap_or_default());
    used.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
    used.truncate(limit);
    used.into_par_iter().filter_map(|(p, at)| list::entry_for(&p).filter(|e| e.kind == Kind::File && !e.broken).map(|e| (e, at))).collect()
}

fn parse(xbel: &str) -> Vec<(PathBuf, i64)> {
    xbel.split("<bookmark ")
        .skip(1)
        .filter_map(|b| {
            let tag = b.split('>').next()?;
            let attr = |name: &str| tag.split_once(&format!("{name}=\""))?.1.split('"').next();
            let used = ["modified", "visited"].into_iter().filter_map(|n| epoch(attr(n)?)).max()?;
            Some((from_uri(&attr("href")?.replace("&apos;", "'").replace("&amp;", "&"))?, used))
        })
        .collect()
}

fn from_uri(uri: &str) -> Option<PathBuf> {
    let mut raw = uri.strip_prefix("file://")?.bytes();
    let mut out = vec![];
    while let Some(b) = raw.next() {
        out.push(match b {
            b'%' => {
                let hex = [raw.next()?, raw.next()?];
                u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
            }
            b => b,
        });
    }
    let path = PathBuf::from(OsString::from_vec(out));
    Path::is_absolute(&path).then_some(path)
}

/// "2026-12-22T07:07:36.123Z" to seconds since the epoch.
fn epoch(iso: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    // Days since 1970 in the Gregorian calendar, counting years from March.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719468;
    Some(days * 86400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_shared_list() {
        let x = r#"<xbel><bookmark href="file:///a/b%20c&amp;d.txt" added="2020-01-01T00:00:00Z" modified="2026-12-22T07:07:36.5Z" visited="2000-03-01T00:00:00Z"><info/></bookmark>
            <bookmark href="sftp://x/y" modified="2026-12-22T07:07:36Z"/><bookmark href="file:///bad" modified="?"/></xbel>"#;
        assert_eq!(parse(x), [(PathBuf::from("/a/b c&d.txt"), 1797923256)]);
        assert_eq!(epoch("2000-03-01T00:00:00Z"), Some(951868800));
    }
}
