//! Subtitle files that lie beside a film: SubRip (.srt) and WebVTT (.vtt).

use crate::covers::unescape;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Milliseconds.
    pub from: i64,
    pub to: i64,
    pub text: String,
}

/// Files named like the film, with what tells them apart: "" or "en" in "film.en.srt".
pub fn beside(film: &Path) -> Vec<(String, PathBuf)> {
    let (Some(dir), Some(stem)) = (film.parent(), film.file_stem().and_then(|s| s.to_str())) else { return vec![] };
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let rest = name.strip_prefix(stem)?;
            let (label, ext) = rest.rsplit_once('.')?;
            let fits = matches!(ext.to_lowercase().as_str(), "srt" | "vtt") && (label.is_empty() || label.starts_with(['.', '-', '_', ' ']));
            fits.then(|| (label.trim_matches(['.', '-', '_', ' ']).to_owned(), e.path()))
        })
        .collect();
    found.sort();
    found
}

pub fn read(text: &str) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    let mut open = false;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if let Some((from, to)) = line.split_once("-->")
            && let (Some(from), Some(to)) = (time(from.trim()), time(to.trim().split(' ').next().unwrap_or_default()))
        {
            out.push(Line { from, to, text: String::new() });
            open = true;
        } else if line.is_empty() {
            open = false;
        } else if let Some(last) = out.last_mut().filter(|_| open) {
            if !last.text.is_empty() {
                last.text.push('\n');
            }
            last.text.push_str(&plain(line));
        }
    }
    out.retain(|l| !l.text.is_empty() && l.to > l.from);
    out.sort_by_key(|l| l.from);
    out
}

/// Advanced SubStation (.ass, .ssa): "Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,Text, with commas".
pub fn read_ass(text: &str) -> Vec<Line> {
    let mut out: Vec<Line> = text
        .lines()
        .filter_map(|l| {
            let mut parts = l.trim().strip_prefix("Dialogue:")?.splitn(10, ',');
            let (from, to) = (time(parts.nth(1)?.trim())?, time(parts.next()?.trim())?);
            Some(Line { from, to, text: plain(parts.nth(6)?).replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ") })
        })
        .filter(|l| !l.text.trim().is_empty() && l.to > l.from)
        .collect();
    out.sort_by_key(|l| l.from);
    out
}

/// "01:02:03,450", "02:03.450"
fn time(text: &str) -> Option<i64> {
    let (clock, rest) = text.split_once([',', '.']).unwrap_or((text, "0"));
    let seconds = clock.split(':').try_fold(0i64, |all, part| all.checked_mul(60)?.checked_add(part.parse::<u32>().ok()? as i64))?;
    let rest: i64 = format!("{rest:0<3}").get(..3)?.parse().ok()?;
    seconds.checked_mul(1000)?.checked_add(rest)
}

/// Without `<i>` and `{\an8}`.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut until = None;
    for (i, c) in line.char_indices() {
        match (until, c) {
            (Some(end), c) if c == end => until = None,
            (Some(_), _) => {}
            (None, '<') if line[i..].contains('>') => until = Some('>'),
            (None, '{') if line[i..].starts_with("{\\") => until = Some('}'),
            (None, c) => out.push(c),
        }
    }
    unescape(&out)
}

/// What is said at this moment.
pub fn at(lines: &[Line], now: i64) -> Option<&str> {
    let after = lines.partition_point(|l| l.from <= now);
    lines[..after].iter().rev().take(4).find(|l| now < l.to).map(|l| l.text.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_kinds() {
        let srt = read("\u{feff}1\r\n00:00:01,500 --> 00:00:03,000\r\n<i>Hello</i>\r\nthere {\\an8}you\r\n\r\n2\r\n01:00:00,000 --> 01:00:02,000\r\nBye\r\n");
        assert_eq!(srt[0], Line { from: 1500, to: 3000, text: "Hello\nthere you".into() });
        assert_eq!((at(&srt, 1499), at(&srt, 2000), at(&srt, 3000), at(&srt, 3_601_000)), (None, Some("Hello\nthere you"), None, Some("Bye")));
        let vtt = read("WEBVTT\n\nNOTE x\n\nintro\n00:01.000 --> 00:02.5 align:start\nA &amp; 1 < 2\n");
        assert_eq!(vtt, [Line { from: 1000, to: 2500, text: "A & 1 < 2".into() }]);
        for odd in ["-->", "1:2:3:4:5:6:7:8:9:9:9:9:9:9 --> 2", "a --> b", "99999999999 --> 1"] {
            read(odd);
        }
    }
}
