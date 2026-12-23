//! Files that are more than their text or bytes: letters, calendars, contacts, databases, packages, torrents and
//! 3D models. They come from anywhere: sizes, depths and counts in them are claims to be checked, a damaged file
//! gives what could be read, and nothing is ever fetched, run or written.

pub mod cards;
pub mod database;
pub mod letter;
pub mod model;
pub mod package;
pub mod torrent;

/// Days since 1970 of a day in our calendar.
pub fn days(year: i64, month: i64, day: i64) -> i64 {
    // Years that begin in March have the leap day at their end.
    let (y, m) = (year - i64::from(month <= 2), (month + 9) % 12);
    let (era, of_year) = (y.div_euclid(400), (153 * m + 2) / 5 + day - 1);
    let of_era = y.rem_euclid(400);
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Year, month and day of a day since 1970.
pub fn date(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let (era, of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let m = (5 * of_year + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    (era * 400 + year + i64::from(month <= 2), month, of_year - (153 * m + 2) / 5 + 1)
}

pub fn to_base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let n = (0..3).fold(0, |n, i| n << 8 | u32::from(*part.get(i).unwrap_or(&0)));
        (0..4).for_each(|i| out.push(if i <= part.len() { char::from(SIGNS[(n >> (18 - 6 * i)) as usize & 63]) } else { '=' }));
    }
    out
}

/// The number at the start of a text.
fn number(text: &str) -> Option<i64> {
    let text = text.trim_start();
    text[..text.bytes().position(|b| !b.is_ascii_digit()).unwrap_or(text.len())].parse().ok()
}

/// Text whose encoding is named, or has to be guessed.
fn words(bytes: &[u8], charset: Option<&str>) -> String {
    match charset.and_then(|c| encoding_rs::Encoding::for_label(c.trim().as_bytes())) {
        Some(e) => e.decode(bytes).0.into_owned(),
        None => match std::str::from_utf8(bytes) {
            Ok(text) => text.into(),
            Err(_) => encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned(),
        },
    }
}

/// "=C3=A9" as bytes. `header` is the way of the head of a letter, where "_" is a space.
fn unquote(text: &[u8], header: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while let Some(&b) = text.get(i) {
        i += 1;
        match b {
            b'=' => {
                let hex = text.get(i..i + 2).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
                if let Some(byte) = hex {
                    out.push(byte);
                    i += 2;
                } else {
                    // The line goes on. Some programs leave spaces behind the sign.
                    let rest = &text[i..];
                    let blank = rest.iter().take_while(|b| matches!(b, b' ' | b'\t' | b'\r')).count();
                    match rest.get(blank) {
                        Some(b'\n') => i += blank + 1,
                        None => i += blank,
                        _ => out.push(b'='),
                    }
                }
            }
            b'_' if header => out.push(b' '),
            b => out.push(b),
        }
    }
    out
}

/// Base64 that may be cut off or have other signs in between.
pub(crate) fn base64(text: &[u8]) -> Vec<u8> {
    let clean: Vec<u8> = text.iter().copied().filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_' | b'=')).collect();
    let mut out = vec![];
    // Parts that were packed on their own have their own end in the middle.
    for part in clean.split(|b| *b == b'=').filter(|p| !p.is_empty()) {
        out.extend(crate::covers::base64(part).unwrap_or_default());
    }
    out
}

/// The first bytes of a file, all of it when it is not longer than `most`.
fn head(path: &std::path::Path, most: u64) -> crate::doc::Read<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|_| crate::doc::Trouble::Missing)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(crate::doc::Trouble::Missing);
    }
    let mut out = vec![];
    file.take(most).read_to_end(&mut out).map_err(|_| crate::doc::Trouble::Missing)?;
    if out.is_empty() { Err(crate::doc::Trouble::Empty) } else { Ok(out) }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    #[test]
    fn days_and_back() {
        for day in (-800_000..800_000).step_by(97) {
            let (y, m, d) = super::date(day);
            assert_eq!(super::days(y, m, d), day);
        }
        assert_eq!(["", "a", "ab", "abc", "abcd"].map(|t| super::to_base64(t.as_bytes())), ["", "YQ==", "YWI=", "YWJj", "YWJjZA=="]);
    }

    use super::*;

    #[test]
    fn days_since_1970() {
        assert_eq!([days(1970, 1, 1), days(2000, 2, 29), days(2026, 12, 23), days(1969, 12, 31)], [0, 11_016, 20_810, -1]);
    }

    #[test]
    fn coded_text() {
        assert_eq!(unquote(b"a=C3=A9_b=\r\nc = d=", false), "aé_bc = d".as_bytes());
        assert_eq!(unquote(b"a_=20b", true), b"a  b");
        assert_eq!(base64(b"SGVs\r\nbG8=\n!!SGk="), b"HelloHi");
        assert_eq!(words(b"caf\xe9", None), "café");
    }
}
