/// 1536 -> "1.5 KB", in steps of 1024.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    // 1023.95 would print as "1024.0".
    while value >= 1023.95 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value < 100.0 { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

pub fn count(n: usize, one: &str, many: &str) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    format!("{out} {}", if n == 1 { one } else { many })
}

/// A moment in the time zone of the computer.
pub fn local_time(seconds: i64) -> libc::tm {
    // SAFETY: an all-zero tm is valid, and localtime_r fills in the one it is given.
    unsafe {
        let mut out: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut out);
        out
    }
}

/// "2026-05-31 14:05:00", in the time zone of the computer.
pub fn stamp(seconds: i64) -> String {
    let t = local_time(seconds);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec)
}

/// Reads what `stamp` writes; the seconds, or the whole time of day, can be missing.
pub fn parse_stamp(text: &str) -> Option<i64> {
    let (day, clock) = text.trim().split_once([' ', 'T']).unwrap_or((text.trim(), "0:0"));
    let numbers = |text: &str, mark: char| text.trim().split(mark).map(|n| n.parse::<u16>().ok().map(i32::from)).collect::<Option<Vec<_>>>();
    let ([year, month, date], clock) = (numbers(day, '-')?.try_into().ok()?, numbers(clock, ':')?);
    let (hour, minute, second) = match clock[..] {
        [h, m] => (h, m, 0),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    if year < 1000 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // SAFETY: an all-zero tm is valid, and mktime only reads and corrects the one it is given.
    unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        (t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec, t.tm_isdst) = (year - 1900, month - 1, date, hour, minute, second, -1);
        let at = libc::mktime(&mut t);
        // The 31st of February would become a day in March.
        (t.tm_mon == month - 1 && t.tm_mday == date).then_some(at)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stamps() {
        use super::{parse_stamp, stamp};
        let at = parse_stamp("2024-05-03 10:20:30").unwrap();
        assert_eq!(stamp(at), "2024-05-03 10:20:30");
        assert_eq!(parse_stamp(" 2024-5-3T10:20 "), Some(at - 30));
        assert_eq!(parse_stamp("2024-05-03"), Some(at - 10 * 3600 - 20 * 60 - 30));
        for bad in ["", "2024-02-31 10:00", "2024-13-01", "2024-01-00", "10:20", "2024-01-01 25:00", "2024-01-01 1:2:3:4", "24-01-01"] {
            assert_eq!(parse_stamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(super::size(1023), "1023 B");
        assert_eq!(super::size(1536), "1.5 KB");
        assert_eq!(super::size(1024 * 1024 - 1), "1.0 MB");
        assert_eq!(super::count(1234567, "item", "items"), "1,234,567 items");
    }
}
