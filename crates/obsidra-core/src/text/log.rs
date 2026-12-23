//! What a line of a log says about itself: how bad it is, and when it was written.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
}

/// Nobody writes the level further in than this.
const HEAD: usize = 240;

/// "app.log", "app.log.3", "app-2024.log.gz", "syslog": names that only logs have.
pub fn is_log(name: &str) -> bool {
    let name = name.to_lowercase();
    let bare = [".gz", ".xz", ".zst", ".bz2"].iter().find_map(|e| name.strip_suffix(e)).unwrap_or(&name);
    // What a rotation adds: ".1", "-20240131", ".2024-01-31", ".old".
    let bare = bare.strip_suffix(".old").unwrap_or(bare).trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '-' | '.' | '_'));
    bare.strip_suffix(".log").is_some_and(|rest| !rest.is_empty()) || ["syslog", "messages", "dmesg", "catalina.out", "nohup.out"].contains(&bare)
}

/// Whether most of the first lines begin with a time.
pub fn looks_like(head: &str) -> bool {
    let lines: Vec<&str> = head.lines().filter(|l| !l.trim().is_empty()).take(20).collect();
    let timed = lines.iter().filter(|l| time(l.as_bytes()).is_some_and(|t| t.1.start < 40)).count();
    timed >= 3 && timed * 3 >= lines.len() * 2
}

/// How bad a line is, and the word that says so.
pub fn level(line: &[u8]) -> Option<(Level, Range<usize>)> {
    let head = &line[..line.len().min(HEAD)];
    // "E0102 15:04:05" of glog.
    if let [c @ (b'I' | b'W' | b'E' | b'F'), a, b, c2, d, b' ', ..] = head
        && [a, b, c2, d].iter().all(|x| x.is_ascii_digit())
    {
        return Some((letter(*c)?, 0..1));
    }
    let mut at = 0;
    while at < head.len() {
        if !head[at].is_ascii_alphabetic() {
            // "GET / HTTP/1.1" 500 1234: the status of a web server.
            if head[at] == b'"'
                && let [b'"', b' ', a @ b'1'..=b'5', b, c, b' ', ..] = &head[at..]
                && b.is_ascii_digit() && c.is_ascii_digit()
            {
                return Some((match a { b'5' => Level::Error, b'4' => Level::Warning, _ => Level::Info }, at + 2..at + 5));
            }
            at += 1;
            continue;
        }
        let end = at + head[at..].iter().take_while(|b| b.is_ascii_alphabetic()).count();
        let (before, after) = (at.checked_sub(1).map(|i| head[i]), head.get(end).copied());
        let joined = |b: Option<u8>| b.is_some_and(|b| b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.') || b >= 0x80);
        // "level":50 of pino.
        if &head[at..end] == b"level"
            && let [b'"', b':', a @ b'1'..=b'6', b'0', ..] = &head[end..]
        {
            return Some((match a { b'1' | b'2' => Level::Debug, b'3' => Level::Info, b'4' => Level::Warning, _ => Level::Error }, end + 2..end + 4));
        }
        if !joined(before) && !joined(after) {
            let word = &head[at..end];
            // Small letters are in every sentence; only with such signs around them do they name a level.
            let framed = word.iter().all(u8::is_ascii_uppercase) || matches!(after, Some(b':' | b']' | b'>' | b'"' | b'|')) || matches!(before, Some(b'=' | b'[' | b'<' | b'"'));
            // "E/Tag" and " E " of Android.
            let single = word.len() == 1 && (after == Some(b'/') && at == 0 || before == Some(b' ') && after == Some(b' ') && head.first().is_some_and(u8::is_ascii_digit));
            if let Some(level) = if single { letter(word[0]) } else if framed { named(word) } else { None } {
                return Some((level, at..end));
            }
        }
        at = end;
    }
    None
}

fn letter(c: u8) -> Option<Level> {
    Some(match c {
        b'V' | b'D' | b'T' => Level::Debug,
        b'I' | b'N' => Level::Info,
        b'W' => Level::Warning,
        b'E' | b'F' | b'C' => Level::Error,
        _ => return None,
    })
}

fn named(word: &[u8]) -> Option<Level> {
    if !(3..=9).contains(&word.len()) {
        return None;
    }
    let mut small = [0; 9];
    small[..word.len()].copy_from_slice(word);
    small.make_ascii_lowercase();
    Some(match &small[..word.len()] {
        b"trace" | b"debug" | b"dbg" | b"verbose" | b"fine" | b"finer" | b"finest" => Level::Debug,
        b"info" | b"inf" | b"notice" | b"information" => Level::Info,
        b"warn" | b"warning" | b"wrn" => Level::Warning,
        b"error" | b"err" | b"fatal" | b"ftl" | b"critical" | b"crit" | b"severe" | b"panic" | b"emerg" | b"alert" => Level::Error,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Time {
    /// Seconds since 1970, as the clock on the wall said it: zones are not looked at.
    Moment(i64),
    /// Without the year: month, and seconds from the start of the month.
    Yearless(u8, i64),
    /// Seconds since midnight, or since the machine started.
    Clock(i64),
}

impl Time {
    /// In seconds, for a file that was last written at this moment.
    pub fn at(self, written: i64) -> i64 {
        match self {
            Time::Moment(s) | Time::Clock(s) => s,
            Time::Yearless(month, rest) => {
                let of = |year| crate::kinds::days(year, i64::from(month), 1) * 86400 + rest;
                let year = 1970 + written.div_euclid(31_556_952);
                // Two days for zones and clocks that run wrong.
                if of(year) > written + 2 * 86400 { of(year - 1) } else { of(year) }
            }
        }
    }
}

/// The first time in a line, and where it stands.
pub fn time(line: &[u8]) -> Option<(Time, Range<usize>)> {
    let head = &line[..line.len().min(HEAD)];
    for at in 0..head.len() {
        let rest = &head[at..];
        let edge = at == 0 || !head[at - 1].is_ascii_alphanumeric() && !matches!(head[at - 1], b'.' | b'-' | b':') || head[..at].ends_with(b"\":");
        if !edge {
            continue;
        }
        let found = match rest[0] {
            b'0'..=b'9' => full(rest).or_else(|| web(rest)).or_else(|| short(rest).filter(|_| at < 40)).or_else(|| epoch(rest).filter(|_| at == 0 || head[at - 1] == b'(' || head[..at].ends_with(b"\"ts\":") || head[..at].ends_with(b"ime\":"))),
            b'A'..=b'Z' => syslog(rest),
            b'[' => boot(rest).filter(|_| at < 8),
            _ => None,
        };
        if let Some((time, len)) = found {
            return Some((time, at..at + len));
        }
    }
    None
}

fn number(text: &[u8]) -> Option<i64> {
    (!text.is_empty() && text.len() < 12 && text.iter().all(u8::is_ascii_digit)).then(|| text.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
}

/// "22:13:20", with parts of a second behind it, and "22:13".
fn clock(text: &[u8]) -> Option<(i64, usize)> {
    let (hour, minute) = (number(text.get(..2)?)?, number(text.get(3..5)?)?);
    if text[2] != b':' || hour > 23 || minute > 59 {
        return None;
    }
    let mut len = 5;
    let mut second = 0;
    if text.get(5) == Some(&b':') && let Some(s) = text.get(6..8).and_then(number) {
        second = s;
        len = 8;
        if matches!(text.get(8), Some(b'.' | b',')) {
            len += 1 + text[9..].iter().take_while(|b| b.is_ascii_digit()).count();
        }
    }
    (second < 61 && !text.get(len).is_some_and(u8::is_ascii_digit)).then_some((hour * 3600 + minute * 60 + second, len))
}

fn short(text: &[u8]) -> Option<(Time, usize)> {
    clock(text).map(|(s, len)| (Time::Clock(s), len))
}

/// "2023-11-14T22:13:20.5Z", "2023/11/14 22:13:20,500", "2023-11-14".
fn full(text: &[u8]) -> Option<(Time, usize)> {
    let (year, month, day) = (number(text.get(..4)?)?, number(text.get(5..7)?)?, number(text.get(8..10)?)?);
    let sign = text[4];
    if !matches!(sign, b'-' | b'/' | b'.') || text[7] != sign || !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    let date = crate::kinds::days(year, month, day) * 86400;
    let Some((s, len)) = text.get(10).filter(|b| matches!(b, b'T' | b' ' | b'_')).and_then(|_| clock(&text[11..])) else { return Some((Time::Moment(date), 10)) };
    let mut len = 11 + len;
    match text.get(len) {
        Some(b'Z') => len += 1,
        Some(b'+' | b'-') => len += 1 + text[len + 1..].iter().take(5).take_while(|b| b.is_ascii_digit() || **b == b':').count(),
        _ => {}
    }
    Some((Time::Moment(date + s), len))
}

fn month(text: &[u8]) -> Option<i64> {
    [b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec"].iter().position(|m| text.starts_with(*m)).map(|i| i as i64 + 1)
}

/// "14/Nov/2023:22:13:20 +0000" of web servers.
fn web(text: &[u8]) -> Option<(Time, usize)> {
    let (day, year) = (number(text.get(..2)?)?, number(text.get(7..11)?)?);
    if text[2] != b'/' || text[6] != b'/' || text.get(11) != Some(&b':') || !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    let (s, len) = clock(&text[12..])?;
    let zone = if text.get(12 + len) == Some(&b' ') && matches!(text.get(13 + len), Some(b'+' | b'-')) { 6.min(text.len() - 12 - len) } else { 0 };
    Some((Time::Moment(crate::kinds::days(year, month(&text[3..])?, day) * 86400 + s), 12 + len + zone))
}

/// "Nov 14 22:13:20", "Nov  4 22:13:20".
fn syslog(text: &[u8]) -> Option<(Time, usize)> {
    let month = month(text)?;
    let day = number(text.get(4..6)?.trim_ascii_start())?;
    let (s, len) = clock(text.get(7..)?)?;
    (text[3] == b' ' && text[6] == b' ' && (1..=31).contains(&day)).then_some((Time::Yearless(month as u8, (day - 1) * 86400 + s), 7 + len))
}

/// "1700000000", "1700000000.123", and in thousandths.
fn epoch(text: &[u8]) -> Option<(Time, usize)> {
    let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
    let seconds = match digits {
        10 | 13 => number(&text[..10])?,
        _ => return None,
    };
    let rest = if text.get(digits) == Some(&b'.') { 1 + text[digits + 1..].iter().take_while(|b| b.is_ascii_digit()).count() } else { 0 };
    (seconds > 900_000_000 && seconds < 4_000_000_000).then_some((Time::Moment(seconds), digits + rest))
}

/// "[ 1234.567890]" of the kernel.
fn boot(text: &[u8]) -> Option<(Time, usize)> {
    let close = text.iter().take(24).position(|b| *b == b']')?;
    let (whole, part) = text[1..close].trim_ascii_start().split_at_checked(text[1..close].trim_ascii_start().iter().position(|b| *b == b'.')?)?;
    number(&part[1..])?;
    Some((Time::Clock(number(whole)?), close + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for yes in ["a.log", "A.LOG", "a.log.1", "a.log.gz", "a.log.2.xz", "syslog", "syslog.1", "messages-20240131", "a.log-20240131", "a.log.old", "kern.log.2024-01-31.zst", "dmesg"] {
            assert!(is_log(yes), "{yes}");
        }
        for no in ["log", "log.txt", "catalog", ".log", "blog.md", "a.gz", "1", "changelog.gz"] {
            assert!(!is_log(no), "{no}");
        }
    }

    #[test]
    fn levels() {
        let of = |line: &str| level(line.as_bytes()).map(|(l, r)| (l, line[r].to_owned()));
        for (line, want) in [
            ("2023-11-14 22:13:20 ERROR no such thing", Some((Level::Error, "ERROR"))),
            ("[warn] low on space", Some((Level::Warning, "warn"))),
            ("time=1 level=info msg=\"an error happened\"", Some((Level::Info, "info"))),
            (r#"{"level":"debug","msg":"x"}"#, Some((Level::Debug, "debug"))),
            (r#"{"level":50,"time":1700000000000}"#, Some((Level::Error, "50"))),
            ("main.c:3:1: error: expected ';'", Some((Level::Error, "error"))),
            ("E0102 15:04:05.123 1 x.go:3] bad", Some((Level::Error, "E"))),
            ("W/Activity( 12): slow", Some((Level::Warning, "W"))),
            ("11-14 22:13:20.500  123  456 E Tag: bad", Some((Level::Error, "E"))),
            (r#"1.2.3.4 - - [14/Nov/2023:22:13:20 +0000] "GET / HTTP/1.1" 503 12 "-""#, Some((Level::Error, "503"))),
            ("everything is fine and no error at all", None),
            ("ERROR_CODE=3 no-error-here", None),
            ("", None),
        ] {
            assert_eq!(of(line), want.map(|(l, w)| (l, w.to_owned())), "{line}");
        }
    }

    #[test]
    fn times() {
        let moment = 1_700_000_000;
        let of = |line: &str| time(line.as_bytes()).map(|(t, r)| (t.at(moment + 100), line[r].to_owned()));
        for (line, want) in [
            ("2023-11-14T22:13:20.123Z x", (moment, "2023-11-14T22:13:20.123Z")),
            ("[2023-11-14 22:13:20,123] x", (moment, "2023-11-14 22:13:20,123")),
            ("2023/11/14 22:13:20 x", (moment, "2023/11/14 22:13:20")),
            ("2023-11-14T22:13:20+06:00", (moment, "2023-11-14T22:13:20+06:00")),
            ("Nov 14 22:13:20 host x", (moment, "Nov 14 22:13:20")),
            ("Dec  4 22:13:20 host x", (moment - 345 * 86400, "Dec  4 22:13:20")),
            (r#"1.2.3.4 - - [14/Nov/2023:22:13:20 +0000] "GET"#, (moment, "14/Nov/2023:22:13:20 +0000")),
            ("1700000000.5 x", (moment, "1700000000.5")),
            (r#"{"level":30,"time":1700000000000,"#, (moment, "1700000000000")),
            ("[ 1234.567890] usb", (1234, "[ 1234.567890]")),
            ("22:13:20 x", (80000, "22:13:20")),
            ("22:13", (79980, "22:13")),
        ] {
            assert_eq!(of(line), Some((want.0, want.1.to_owned())), "{line}");
        }
        for no in ["", "2023-13-14", "10.20.30.40 x", "127.0.0.1:8080", "99:99:99", "1700", "[abc.def]", "Nov", "[", "version 1.2.3"] {
            assert_eq!(of(no), None, "{no}");
        }
        assert!(looks_like("2023-11-14 22:13:20 a\n  at x\n2023-11-14 22:13:20 b\n2023-11-14 22:13:21 c\n"));
        assert!(!looks_like("# Notes\nMet at 12:30\nand so on\nand on\n"));
    }

    #[test]
    fn nothing_in_a_line_panics() {
        // Every piece of real lines, and noise.
        let mut lines = vec![br#"E0102 "x" 500 [14/Nov/2023:22:13:20 +0000] Nov 14 22:13:20 2023-11-14T22:13:20+06:00 [ 12.5] "level":50 1700000000.5"#.to_vec()];
        let mut seed = 7u32;
        lines.extend((0..300).map(|_| (0..60).map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            b"0123456789:-/.[]TZ \"NovE=+\xff"[(seed >> 16) as usize % 27]
        }).collect()));
        for line in &lines {
            for from in 0..line.len() {
                for to in [from, (from + 7).min(line.len()), (from + 19).min(line.len()), line.len()] {
                    let _ = (level(&line[from..to]), time(&line[from..to]).map(|t| t.0.at(0)));
                }
            }
        }
    }
}
