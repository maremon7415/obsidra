//! Numbers and dates as a sheet shows them, by format codes such as `#,##0.00;[Red]-#,##0.00`.

use super::Rgb;

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Say(String),
    /// '0', '#' or '?'.
    Digit(char),
    Point,
    Comma,
    Percent,
    /// Whether a plus is written too.
    Exp(bool),
    Slash,
    Text,
    General,
    Year(usize),
    Month(usize),
    Day(usize),
    Hour(usize),
    Minute(usize),
    Second(usize),
    /// Digits after the seconds.
    Fraction(usize),
    /// "AM/PM", or the short "A/P".
    Noon(bool),
    /// Hours, minutes or seconds that go past a day.
    Whole(char, usize),
}

#[derive(Clone, Debug, Default)]
struct Section {
    parts: Vec<Part>,
    when: Option<(String, f64)>,
    colour: Option<Rgb>,
}

#[derive(Clone, Debug)]
pub struct Format {
    sections: Vec<Section>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Written {
    pub text: String,
    pub colour: Option<Rgb>,
}

/// The formats that sheets only name by number.
pub fn built_in(id: u32) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 => "$#,##0;-$#,##0",
        6 => "$#,##0;[Red]-$#,##0",
        7 => "$#,##0.00;-$#,##0.00",
        8 => "$#,##0.00;[Red]-$#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 | 27..=31 | 36 | 50..=54 | 57 | 58 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 | 32..=35 | 55 | 56 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 => "#,##0;(#,##0)",
        38 => "#,##0;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => "General",
    }
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

impl Format {
    pub fn new(code: &str) -> Format {
        let mut sections = vec![Section::default()];
        let chars: Vec<char> = code.chars().take(1000).collect();
        let mut i = 0;
        let run = |i: usize| chars[i..].iter().take_while(|c| c.eq_ignore_ascii_case(&chars[i])).count();
        while i < chars.len() {
            let now = sections.last_mut().expect("never empty");
            let say = |now: &mut Section, c: char| match now.parts.last_mut() {
                Some(Part::Say(s)) => s.push(c),
                _ => now.parts.push(Part::Say(c.into())),
            };
            let c = chars[i];
            let n = run(i);
            i += 1;
            match c {
                ';' => if sections.len() < 4 { sections.push(Section::default()) } else { break },
                '"' => while i < chars.len() {
                    i += 1;
                    if chars[i - 1] == '"' {
                        break;
                    }
                    say(now, chars[i - 1]);
                },
                '\\' => if let Some(c) = chars.get(i) {
                    say(now, *c);
                    i += 1;
                },
                // As wide as the next letter; a space is near enough.
                '_' => {
                    i += 1;
                    say(now, ' ');
                }
                // Fills the cell with the next letter, which nobody misses.
                '*' => i += 1,
                '[' => {
                    let end = chars[i..].iter().position(|c| *c == ']').map_or(chars.len(), |e| i + e);
                    let inside: String = chars[i..end].iter().collect();
                    i = (end + 1).min(chars.len());
                    let low = inside.to_lowercase();
                    let colour = match low.as_str() { "red" => Some([220, 40, 30]), "blue" => Some([30, 70, 200]), "green" => Some([0, 140, 60]), "black" => Some([0; 3]), "white" => Some([255; 3]), "yellow" => Some([200, 160, 0]), "magenta" => Some([200, 0, 200]), "cyan" => Some([0, 160, 180]), _ => None };
                    if let Some(c) = colour {
                        now.colour = Some(c);
                    } else if let Some(money) = inside.strip_prefix('$') {
                        money.split('-').next().unwrap_or_default().chars().for_each(|c| say(now, c));
                    } else if !low.is_empty() && low.chars().all(|c| c == 'h') || low.chars().all(|c| c == 'm') && !low.is_empty() || !low.is_empty() && low.chars().all(|c| c == 's') {
                        now.parts.push(Part::Whole(low.chars().next().expect("not empty"), low.len()));
                    } else if let Some(at) = inside.find(|c: char| c.is_ascii_digit() || c == '-' || c == '.') && let Ok(value) = inside[at..].parse() {
                        now.when = Some((inside[..at].to_owned(), value));
                    }
                }
                '0' | '#' | '?' => now.parts.push(Part::Digit(c)),
                '.' => {
                    // After seconds a point starts their fraction.
                    let zeros = chars[i..].iter().take_while(|c| **c == '0').count();
                    if zeros > 0 && matches!(now.parts.last(), Some(Part::Second(_) | Part::Whole('s', _))) {
                        now.parts.push(Part::Fraction(zeros.min(6)));
                        i += zeros;
                    } else {
                        now.parts.push(Part::Point);
                    }
                }
                ',' => now.parts.push(Part::Comma),
                '%' => now.parts.push(Part::Percent),
                '/' => now.parts.push(Part::Slash),
                '@' => now.parts.push(Part::Text),
                'E' | 'e' if matches!(chars.get(i), Some('+' | '-')) => {
                    now.parts.push(Part::Exp(chars[i] == '+'));
                    i += 1;
                }
                'G' | 'g' if chars[i - 1..].iter().take(7).collect::<String>().eq_ignore_ascii_case("general") => {
                    now.parts.push(Part::General);
                    i += 6;
                }
                'A' | 'a' if chars[i - 1..].iter().take(5).collect::<String>().eq_ignore_ascii_case("am/pm") => {
                    now.parts.push(Part::Noon(false));
                    i += 4;
                }
                'A' | 'a' if chars[i - 1..].iter().take(3).collect::<String>().eq_ignore_ascii_case("a/p") => {
                    now.parts.push(Part::Noon(true));
                    i += 2;
                }
                'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                    now.parts.push(match c.to_ascii_lowercase() { 'y' => Part::Year(n), 'm' => Part::Month(n), 'd' => Part::Day(n), 'h' => Part::Hour(n), _ => Part::Second(n) });
                    i += n - 1;
                }
                c => say(now, c),
            }
        }
        for s in &mut sections {
            // An "m" next to hours or seconds means minutes.
            let timed: Vec<usize> = (0..s.parts.len()).filter(|&i| matches!(s.parts[i], Part::Year(_) | Part::Month(_) | Part::Day(_) | Part::Hour(_) | Part::Second(_) | Part::Whole(..))).collect();
            for (k, &at) in timed.iter().enumerate() {
                let Part::Month(n) = s.parts[at] else { continue };
                let after = k > 0 && matches!(s.parts[timed[k - 1]], Part::Hour(_) | Part::Whole('h', _));
                let before = timed.get(k + 1).is_some_and(|&j| matches!(s.parts[j], Part::Second(_)));
                if n < 3 && (after || before) {
                    s.parts[at] = Part::Minute(n);
                }
            }
        }
        Format { sections }
    }

    pub fn is_general(&self) -> bool {
        self.sections.len() == 1 && (self.sections[0].parts.is_empty() || self.sections[0].parts == [Part::General])
    }

    pub fn is_date(&self) -> bool {
        self.sections[0].is_date()
    }

    pub fn write(&self, value: f64, from_1904: bool) -> Written {
        let fits = |s: &Section| s.when.as_ref().map(|(how, than)| match how.as_str() { "<" => value < *than, "<=" => value <= *than, ">" => value > *than, ">=" => value >= *than, "<>" => value != *than, _ => value == *than });
        let numbers = if self.sections.len() == 4 { 3 } else { self.sections.len() };
        let own = self.sections[..numbers].iter().any(|s| s.when.is_some());
        let at = if own {
            (0..numbers).find(|&i| fits(&self.sections[i]) != Some(false)).unwrap_or(numbers - 1)
        } else if value < 0.0 && numbers > 1 {
            1
        } else if value == 0.0 && numbers > 2 {
            2
        } else {
            0
        };
        let section = &self.sections[at];
        // A section of its own for negative numbers writes its own sign.
        let negative = |s: &Section| s.when.as_ref().map(|w| w.0.starts_with('<') && w.1 <= 0.0);
        let rest = || self.sections[..at].iter().any(|s| s.when.as_ref().is_some_and(|w| w.0.starts_with('>') && w.1 == 0.0));
        let bare = if own { negative(section).unwrap_or_else(rest) } else { at > 0 };
        let text = section.write(if bare { value.abs() } else { value }, from_1904);
        // Rounded to nothing: no minus left alone.
        Written { text, colour: section.colour }
    }

    pub fn write_text(&self, text: &str) -> Written {
        let section = self.sections.get(3).or_else(|| self.sections.last().filter(|s| s.parts.contains(&Part::Text)));
        let Some(section) = section else { return Written { text: text.into(), colour: None } };
        let out = section.parts.iter().map(|p| match p { Part::Text => text, Part::Say(s) => s, _ => "" }).collect();
        Written { text: out, colour: section.colour }
    }
}

impl Section {
    fn is_date(&self) -> bool {
        self.parts.iter().any(|p| matches!(p, Part::Year(_) | Part::Month(_) | Part::Day(_) | Part::Hour(_) | Part::Minute(_) | Part::Second(_) | Part::Whole(..) | Part::Noon(_)))
    }

    fn write(&self, value: f64, from_1904: bool) -> String {
        if !value.is_finite() {
            return "#NUM!".into();
        }
        if self.is_date() {
            return self.date(value, from_1904).unwrap_or_else(|| "########".into());
        }
        let digits = self.parts.iter().any(|p| matches!(p, Part::Digit(_)));
        if !digits {
            let mut out = String::new();
            for p in &self.parts {
                match p {
                    Part::General | Part::Text => out += &general(value),
                    Part::Say(s) => out += s,
                    Part::Percent => out.push('%'),
                    _ => {}
                }
            }
            return if self.parts.is_empty() { general(value) } else { out };
        }
        if self.parts.contains(&Part::Slash) {
            return self.fraction(value);
        }
        let end = self.parts.iter().position(|p| matches!(p, Part::Exp(_))).unwrap_or(self.parts.len());
        let point = self.parts[..end].iter().position(|p| *p == Part::Point).unwrap_or(end);
        let after = self.parts[point..end].iter().filter(|p| matches!(p, Part::Digit(_))).count().min(30);
        let last = self.parts[..end].iter().rposition(|p| matches!(p, Part::Digit(_))).unwrap_or(0);
        let first = self.parts[..end].iter().position(|p| matches!(p, Part::Digit(_))).unwrap_or(0);
        // Commas between digits group them; behind the last one each divides by a thousand.
        let grouped = self.parts[first..point.min(last + 1).max(first)].contains(&Part::Comma);
        let mut value = value;
        for p in &self.parts {
            if *p == Part::Percent {
                value *= 100.0;
            }
        }
        for p in &self.parts[last + 1..end] {
            match p {
                Part::Comma => value /= 1000.0,
                Part::Point => {}
                _ => break,
            }
        }
        let mut exponent = 0;
        if end < self.parts.len() && value != 0.0 {
            let whole = self.parts[..point].iter().filter(|p| matches!(p, Part::Digit(_))).count().max(1) as i32;
            exponent = value.abs().log10().floor() as i32;
            exponent = if whole > 1 { exponent.div_euclid(whole) * whole } else { exponent };
            value /= 10f64.powi(exponent);
            if format!("{:.after$}", value.abs()).parse::<f64>().is_ok_and(|v| v >= 10f64.powi(whole)) {
                value /= 10f64.powi(whole);
                exponent += whole;
            }
        }
        let text = format!("{:.after$}", round(value.abs(), after));
        let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
        let whole = whole.trim_start_matches('0');
        let minus = value < 0.0 && text.bytes().any(|b| (b'1'..=b'9').contains(&b));

        // The whole digits go into their places from the right; the first place takes what is left over.
        let places: Vec<usize> = (0..point).filter(|&i| matches!(self.parts[i], Part::Digit(_))).collect();
        let mut fill: Vec<String> = vec![String::new(); places.len()];
        let mut rest: Vec<char> = whole.chars().collect();
        for (k, &at) in places.iter().enumerate().rev() {
            let count = places.len() - 1 - k;
            let mut piece = String::new();
            let put = |piece: &mut String, c: char, n: usize| {
                if grouped && n > 0 && n.is_multiple_of(3) {
                    piece.insert(0, ',');
                }
                piece.insert(0, c);
            };
            match (rest.pop(), &self.parts[at]) {
                (Some(c), _) => put(&mut piece, c, count),
                (None, Part::Digit('0')) => put(&mut piece, '0', count),
                (None, Part::Digit('?')) => piece.push(' '),
                _ => {}
            }
            if k == 0 {
                let mut n = count + 1;
                while let Some(c) = rest.pop() {
                    put(&mut piece, c, n);
                    n += 1;
                }
            }
            fill[k] = piece;
        }
        let mut out = String::new();
        if minus {
            out.push('-');
        }
        let (mut k, mut decimals) = (0, part.chars());
        let used = part.trim_end_matches('0').len();
        let mut d = 0;
        for (i, p) in self.parts.iter().enumerate() {
            match p {
                Part::Say(s) => out += s,
                Part::Digit(_) if i < point => {
                    out += &fill[k];
                    k += 1;
                }
                Part::Digit(kind) if i < end => {
                    let c = decimals.next().unwrap_or('0');
                    d += 1;
                    match kind { '#' if d > used => {} '?' if d > used => out.push(' '), _ => out.push(c) }
                }
                Part::Point if i == point => {
                    if places.is_empty() {
                        out += whole;
                    }
                    out.push('.');
                }
                Part::Percent => out.push('%'),
                Part::Exp(plus) => {
                    let wide = self.parts[i..].iter().filter(|p| **p == Part::Digit('0')).count();
                    out.push('E');
                    out += if exponent < 0 { "-" } else if *plus { "+" } else { "" };
                    out += &format!("{:0wide$}", exponent.abs());
                }
                Part::General | Part::Text => out += &general(value),
                _ => {}
            }
        }
        out
    }

    fn fraction(&self, value: f64) -> String {
        let slash = self.parts.iter().position(|p| *p == Part::Slash).expect("checked");
        let places = |parts: &[Part]| parts.iter().filter(|p| matches!(p, Part::Digit(_))).count();
        let fixed = match self.parts.get(slash + 1) { Some(Part::Say(s)) => s.trim().parse::<u64>().ok().filter(|n| (1..100_000).contains(n)), _ => None };
        let most = 10u64.pow(places(&self.parts[slash..]).clamp(1, 4) as u32) - 1;
        // A whole part has its own place before a space.
        let own = self.parts[..slash].iter().position(|p| matches!(p, Part::Say(s) if s.contains(' '))).is_some_and(|at| places(&self.parts[..at]) > 0);
        let size = value.abs();
        let (mut whole, rest) = if own { (size.trunc(), size.fract()) } else { (0.0, size) };
        let (mut up, down) = match fixed {
            Some(d) => ((rest * d as f64).round(), d),
            None => (1..=most).map(|d| ((rest * d as f64).round(), d)).min_by(|a, b| (rest - a.0 / a.1 as f64).abs().total_cmp(&(rest - b.0 / b.1 as f64).abs())).unwrap_or((0.0, 1)),
        };
        if own && up == down as f64 {
            (whole, up) = (whole + 1.0, 0.0);
        }
        let sign = if value < 0.0 { "-" } else { "" };
        match (own, up == 0.0, whole == 0.0) {
            (true, true, _) => format!("{sign}{whole}"),
            (true, _, false) => format!("{sign}{whole} {up}/{down}"),
            _ => format!("{sign}{up}/{down}"),
        }
    }

    fn date(&self, value: f64, from_1904: bool) -> Option<String> {
        if !(0.0..2_958_466.0).contains(&value) {
            // Lengths of time may be longer, but dates may not.
            if !self.parts.iter().any(|p| matches!(p, Part::Whole(..))) || value.abs() > 1e9 {
                return None;
            }
        }
        let places = self.parts.iter().find_map(|p| if let Part::Fraction(n) = p { Some(*n) } else { None }).unwrap_or(0);
        let unit = 10i64.pow(places as u32);
        let ticks = (value.abs() * 86400.0 * unit as f64).round() as i64;
        let (seconds, part) = (ticks / unit, ticks % unit);
        let (days, clock) = (seconds / 86400, seconds % 86400);
        let (h, m, s) = (clock / 3600, clock / 60 % 60, clock % 60);
        let (year, month, day, weekday) = calendar(days, from_1904);
        let noon = self.parts.iter().any(|p| matches!(p, Part::Noon(_)));
        let mut out = String::new();
        if value < 0.0 {
            out.push('-');
        }
        for p in &self.parts {
            match p {
                Part::Say(s) => out += s,
                Part::Year(n) => out += &if *n > 2 { format!("{year:04}") } else { format!("{:02}", year % 100) },
                Part::Month(n) => {
                    let name = MONTHS[month as usize - 1];
                    out += &match n { 1 => month.to_string(), 2 => format!("{month:02}"), 3 => name[..3].into(), 5 => name[..1].into(), _ => name.into() };
                }
                Part::Day(n) => out += &match n { 1 => day.to_string(), 2 => format!("{day:02}"), 3 => DAYS[weekday][..3].into(), _ => DAYS[weekday].into() },
                Part::Hour(n) => {
                    let h = if noon { (h + 11) % 12 + 1 } else { h };
                    out += &if *n > 1 { format!("{h:02}") } else { h.to_string() };
                }
                Part::Minute(n) => out += &if *n > 1 { format!("{m:02}") } else { m.to_string() },
                Part::Second(n) => out += &if *n > 1 { format!("{s:02}") } else { s.to_string() },
                Part::Fraction(n) => out += &format!(".{part:0n$}"),
                Part::Noon(short) => out += match (h < 12, short) { (true, false) => "AM", (false, false) => "PM", (true, true) => "A", _ => "P" },
                Part::Whole(what, n) => {
                    let all = match what { 'h' => seconds / 3600, 'm' => seconds / 60, _ => seconds };
                    out += &format!("{all:0n$}");
                }
                Part::Slash => out.push('/'),
                Part::Comma => out.push(','),
                Part::Point => out.push('.'),
                Part::Digit(c) => out.push(*c),
                _ => {}
            }
        }
        Some(out)
    }
}

/// Halves away from zero, as people round, also where the binary number lies a hair below.
fn round(value: f64, places: usize) -> f64 {
    let k = 10f64.powi(places as i32);
    let scaled = value * k;
    if scaled < 1e15 && (scaled.fract() - 0.5).abs() < 1e-6 * scaled.clamp(1.0, 1e3) / 1e3 { scaled.ceil() / k } else { value }
}

/// Year, month, day and day of the week of a sheet's day number.
fn calendar(days: i64, from_1904: bool) -> (i64, i64, i64, usize) {
    if !from_1904 && days == 60 {
        // The day that never was, kept for the sake of Lotus 1-2-3.
        return (1900, 2, 29, 3);
    }
    // Days since 1970.
    let days = if from_1904 { days - 24107 } else if days < 60 { days - 25568 } else { days - 25569 };
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1, (days + 4).rem_euclid(7) as usize)
}

/// The day number of a date, the way back.
pub fn serial(year: i64, month: i64, day: i64) -> f64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 + 25569;
    (if days < 61 { days - 1 } else { days }) as f64
}

/// A number without a format: up to eleven digits, as in a cell that nobody dressed.
pub fn general(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let size = value.abs();
    if !(1e-9..1e11).contains(&size) {
        let text = format!("{value:.5e}");
        let (number, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let number = if number.contains('.') { number.trim_end_matches('0').trim_end_matches('.') } else { number };
        let e: i32 = exponent.parse().unwrap_or(0);
        return format!("{number}E{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    let before = size.log10().floor().max(0.0) as usize + 1;
    let text = format!("{value:.*}", 10usize.saturating_sub(before).min(9));
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').into() } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_a_sheet_shows_them() {
        for (code, value, wanted) in [
            ("General", 1234.5, "1234.5"), ("General", 0.1 + 0.2, "0.3"), ("General", 1e15, "1E+15"), ("General", -2.0, "-2"), ("0", 2.5, "3"), ("0.00", 1.005, "1.01"),
            ("#,##0.00", 1234567.891, "1,234,567.89"), ("#,##0", 0.0, "0"), ("#,##0", 999.6, "1,000"), ("#,###", 0.0, ""), ("0.0#", 1.5, "1.5"), ("0.0#", 1.256, "1.26"),
            ("$#,##0.00;[Red]-$#,##0.00", -5.0, "-$5.00"), ("#,##0;(#,##0)", -1200.0, "(1,200)"), ("0;-0;\"none\"", 0.0, "none"), ("0%", 0.256, "26%"), ("0.0%", 0.2564, "25.6%"),
            ("0.00E+00", 12345.0, "1.23E+04"), ("0.00E+00", 0.00012, "1.20E-04"), ("##0.0E+0", 12345.0, "12.3E+3"), ("0.00E+00", 9.999, "1.00E+01"), ("0,", 1234567.0, "1235"), ("0.0,,\"M\"", 1234567.0, "1.2M"),
            ("000-0000", 5551234.0, "555-1234"), ("00000", 42.0, "00042"), ("# ?/?", 1.25, "1 1/4"), ("# ??/??", 0.333333, "1/3"), ("?/8", 0.5, "4/8"), ("[>=1000]0,\"k\";0", 2500.0, "3k"), ("[>=1000]0,\"k\";0", 25.0, "25"),
            ("yyyy-mm-dd", 45000.0, "2023-03-15"), ("d mmm yy", 1.0, "1 Jan 00"), ("dddd", 45000.0, "Wednesday"), ("m/d/yyyy", 60.0, "2/29/1900"), ("m/d/yyyy", 61.0, "3/1/1900"), ("h:mm AM/PM", 0.75, "6:00 PM"),
            ("hh:mm:ss", 0.999999, "24:00:00"), ("[h]:mm:ss", 1.5, "36:00:00"), ("mm:ss.0", 0.00071, "01:01.3"), ("yyyy/mm/dd hh:mm", 45000.5, "2023/03/15 12:00"), ("[$€-407] #,##0.00", 3.0, "€ 3.00"),
            ("_(* #,##0.00_)", 3.0, " 3.00 "), ("0.00", -0.001, "0.00"), (".00", 0.5, ".50"), ("@", 5.0, "5"),
        ] {
            let got = Format::new(code).write(value, false).text;
            // Rounding up to midnight starts a new day.
            let wanted = if code == "hh:mm:ss" { "00:00:00" } else { wanted };
            assert_eq!(got, wanted, "{code} of {value}");
        }
        assert_eq!(Format::new("0;[Red]-0").write(-1.0, false), Written { text: "-1".into(), colour: Some([220, 40, 30]) });
        assert_eq!(Format::new("0;0;0;\"<\"@\">\"").write_text("a").text, "<a>");
        assert_eq!(Format::new("yyyy").write(0.0, true).text, "1904");
        assert_eq!((serial(2023, 3, 15), serial(1900, 1, 1)), (45000.0, 1.0));
        for odd in ["", ";;;;", "[", "[]", "\"", "\\", "_", "*", "E+", "0E+", "/", "?/", "/0", ".", ",", "[h", "[>]0", "[>é]0", "0.0.0", "s.000000000", "yyyyyyyyy", "é", "%%%", "0,,,,"] {
            for value in [0.0, -1.5, 1e300, f64::NAN, f64::MAX, -1e-300, 45000.123] {
                Format::new(odd).write(value, false);
            }
            Format::new(odd).write_text("x");
        }
        for id in 0..60 {
            Format::new(built_in(id)).write(1234.5, true);
        }
    }
}
