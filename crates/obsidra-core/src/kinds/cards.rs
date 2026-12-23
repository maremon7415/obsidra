//! Calendars (RFC 5545) and contacts (vCard 2.1 to 4.0): both are lines of "NAME;PARAMETER=X:value" in boxes.

use super::{base64, days, head, unquote, words};
use crate::doc::{Read, Trouble};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const MOST: u64 = 256 << 20;
const MOST_CARDS: usize = 500_000;

struct Line {
    group: String,
    name: String,
    about: Vec<(String, String)>,
    value: String,
}

impl Line {
    fn says(&self, key: &str) -> Option<&str> {
        self.about.iter().find(|a| a.0 == key).map(|a| a.1.as_str())
    }

    /// The parts between ";" with their escapes undone.
    fn parts(&self) -> Vec<String> {
        split(&self.value, ';').into_iter().map(|p| plain(&p)).collect()
    }
}

/// Cuts at a sign that is not escaped, and leaves the escapes.
fn split(text: &str, at: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        let last = out.last_mut().expect("begins with one");
        match c {
            '\\' => {
                last.push(c);
                last.extend(chars.next());
            }
            c if c == at => out.push(String::new()),
            c => last.push(c),
        }
    }
    out
}

fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(c @ (',' | ';' | '\\' | ':')) => out.push(c),
                Some(c) => out.extend(['\\', c]),
                None => {}
            },
            '\r' => {}
            c => out.push(c),
        }
    }
    out.trim().to_owned()
}

/// Lines that were folded are whole again.
fn lines(bytes: &[u8], mut each: impl FnMut(Line)) {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut whole: Vec<u8> = vec![];
    let mut soft = false;
    for line in bytes.split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l)).chain([&b"."[..]]) {
        if std::mem::take(&mut soft) {
            whole.push(b'\n');
            whole.extend(line);
        } else if let [b' ' | b'\t', rest @ ..] = line {
            whole.extend(rest);
            continue;
        } else {
            if let Some(line) = parse(&whole) {
                each(line);
            }
            whole.clear();
            whole.extend(line);
        }
        // vCard 2.1 folds the way of quoted-printable.
        soft = whole.ends_with(b"=") && whole.split(|b| *b == b':').next().is_some_and(|h| h.to_ascii_uppercase().windows(16).any(|w| w == b"QUOTED-PRINTABLE"));
    }
}

fn parse(line: &[u8]) -> Option<Line> {
    let mut quoted = false;
    let colon = line.iter().position(|b| {
        quoted ^= *b == b'"';
        *b == b':' && !quoted
    })?;
    let head = words(&line[..colon], None);
    let mut parts = vec![String::new()];
    let mut quoted = false;
    for c in head.chars() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => parts.push(String::new()),
            c => parts.last_mut().expect("begins with one").push(c),
        }
    }
    let mut parts = parts.into_iter();
    let name = parts.next()?.trim().to_uppercase();
    let (group, name) = name.rsplit_once('.').map_or((String::new(), name.clone()), |(g, n)| (g.into(), n.into()));
    // The old way has "TEL;CELL;VOICE:" without saying what they are.
    let about: Vec<(String, String)> = parts.take(50).map(|p| match p.split_once('=') {
        Some((k, v)) => (k.trim().to_uppercase(), v.trim().to_owned()),
        None if matches!(p.to_uppercase().as_str(), "QUOTED-PRINTABLE" | "BASE64") => ("ENCODING".into(), p),
        None => ("TYPE".into(), p),
    }).collect();
    let mut made = Line { group, name, about, value: String::new() };
    let value = &line[colon + 1..];
    let coded = made.says("ENCODING").is_some_and(|e| e.eq_ignore_ascii_case("QUOTED-PRINTABLE"));
    made.value = words(&if coded { unquote(value, false) } else { value.to_vec() }, made.says("CHARSET"));
    Some(made)
}

// ---- time

/// A time as it was written: what the clock says there, in seconds since 1970 as if there were no zones.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct When {
    pub clock: i64,
    pub whole_day: bool,
    /// The name of the zone. None is the reader's own.
    pub zone: Option<String>,
    /// Seconds ahead of UTC by the file's own rules, for zones whose name says nothing.
    pub ahead: Option<i64>,
}

impl When {
    pub fn day(&self) -> i64 {
        self.clock.div_euclid(86400)
    }
}

/// "20261228T090000Z", "2026-12-28", "20261228".
fn when(text: &str) -> Option<When> {
    let (day, time) = text.trim().split_once(['T', 't', ' ']).map_or((text.trim(), None), |(d, t)| (d, Some(t)));
    let digits = |t: &str| t.chars().filter(char::is_ascii_digit).collect::<String>();
    let day = digits(day);
    let part = |t: &str, a: usize, b: usize| t.get(a..b).and_then(|p| p.parse::<i64>().ok());
    let (y, m, d) = (part(&day, 0, 4)?, part(&day, 4, 6)?, part(&day, 6, 8)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut out = When { clock: days(y, m, d) * 86400, whole_day: time.is_none(), ..When::default() };
    if let Some(time) = time {
        let of = digits(time);
        out.clock += part(&of, 0, 2)?.min(24) * 3600 + part(&of, 2, 4).unwrap_or(0).min(59) * 60 + part(&of, 4, 6).unwrap_or(0).min(60);
        if time.ends_with(['Z', 'z']) {
            (out.zone, out.ahead) = (Some("UTC".into()), Some(0));
        }
    }
    Some(out)
}

/// Every how many days, weeks and so on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Every {
    Day,
    Week,
    Month,
    Year,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub every: Every,
    pub step: u32,
    pub count: Option<u32>,
    pub until: Option<When>,
    /// Days of the week from Monday, 1, with "the second" or "the last" (-1) before them, or 0.
    pub days: Vec<(i32, u8)>,
    pub month_days: Vec<i32>,
    pub months: Vec<i64>,
}

fn rule(text: &str) -> Option<Rule> {
    let of: HashMap<String, &str> = text.split(';').take(30).filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim().to_uppercase(), v.trim())).collect();
    let every = match of.get("FREQ")?.to_uppercase().as_str() { "DAILY" => Every::Day, "WEEKLY" => Every::Week, "MONTHLY" => Every::Month, "YEARLY" => Every::Year, _ => return None };
    let list = |key: &str| of.get(key).map(|v| v.split(',').take(400).collect::<Vec<_>>()).unwrap_or_default();
    Some(Rule {
        every,
        step: of.get("INTERVAL").and_then(|n| n.parse().ok()).unwrap_or(1).max(1),
        count: of.get("COUNT").and_then(|n| n.parse().ok()),
        until: of.get("UNTIL").and_then(|t| when(t)),
        days: list("BYDAY").into_iter().filter_map(|d| {
            let at = d.len().checked_sub(2).filter(|at| d.is_char_boundary(*at))?;
            let day = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"].iter().position(|n| n.eq_ignore_ascii_case(&d[at..]))? as u8 + 1;
            // "BYDAY=TU;BYSETPOS=2" is the second Tuesday too.
            let nth = if at == 0 { of.get("BYSETPOS").and_then(|n| n.parse().ok()).unwrap_or(0) } else { d[..at].parse().ok()? };
            Some((nth, day))
        }).collect(),
        month_days: list("BYMONTHDAY").iter().filter_map(|d| d.parse().ok()).collect(),
        months: list("BYMONTH").iter().filter_map(|d| d.parse().ok()).collect(),
    })
}

/// A change of the clock in a zone that the file describes.
#[derive(Clone, Debug, Default)]
struct Change {
    start: i64,
    ahead: i64,
    rule: Option<Rule>,
}

impl Change {
    /// The last time it came before then.
    fn before(&self, clock: i64) -> Option<i64> {
        let time = self.start.rem_euclid(86400);
        let year = year_of(clock);
        let Some(rule) = self.rule.as_ref().filter(|r| r.every == Every::Year) else { return (self.start <= clock).then_some(self.start) };
        [year, year - 1].into_iter().filter_map(|year| {
            let month = rule.months.first().copied().filter(|m| (1..=12).contains(m))?;
            let first = days(year, month, 1);
            let next = if month == 12 { days(year + 1, 1, 1) } else { days(year, month + 1, 1) };
            let day = match rule.days.first() {
                // 1970 began on a Thursday.
                Some(&(nth, day)) => {
                    let weekday = |d: i64| (d + 3).rem_euclid(7) + 1;
                    let mut all = (first..next).filter(|d| weekday(*d) == day as i64);
                    if nth < 0 { all.nth_back((-(nth as i64) - 1) as usize)? } else { all.nth((nth.max(1) - 1) as usize)? }
                }
                None => first + *rule.month_days.first()? as i64 - 1,
            };
            Some(day * 86400 + time)
        }).find(|at| *at <= clock && *at >= self.start && rule.until.as_ref().is_none_or(|u| *at <= u.clock + 86400))
    }
}

fn year_of(clock: i64) -> i64 {
    let day = clock.div_euclid(86400);
    let guess = 1970 + day.div_euclid(366);
    (guess..guess + 200).take_while(|y| days(*y, 1, 1) <= day).last().unwrap_or(guess)
}

fn ahead(text: &str) -> Option<i64> {
    let (sign, rest) = match text.trim().split_at_checked(1)? { ("-", r) => (-1, r), ("+", r) => (1, r), _ => return None };
    let part = |a: usize| rest.get(a..a + 2).and_then(|p| p.parse::<i64>().ok());
    Some(sign * (part(0)?.min(26) * 3600 + part(2)?.min(59) * 60 + part(4).unwrap_or(0).min(59)))
}

/// "PT1H30M", "P2D".
fn duration(text: &str) -> Option<i64> {
    let mut all = 0i64;
    let mut n = 0i64;
    for c in text.trim().trim_start_matches('+').strip_prefix('P')?.chars() {
        let unit = match c {
            '0'..='9' => {
                n = n.saturating_mul(10).saturating_add(c as i64 - 48).min(1 << 40);
                continue;
            }
            'T' => 0,
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        all = all.saturating_add(n.saturating_mul(unit));
        n = 0;
    }
    Some(all.min(1 << 40))
}

// ---- calendars

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    pub title: String,
    pub place: String,
    pub about: String,
    pub link: String,
    pub start: Option<When>,
    /// The end of an event, or the day a to-do has to be done by.
    pub end: Option<When>,
    pub rule: Option<Rule>,
    pub host: String,
    pub guests: Vec<String>,
    pub cancelled: bool,
    pub todo: bool,
    pub done: bool,
}

#[derive(Debug, Default)]
pub struct Calendar {
    pub name: String,
    /// To-dos first, then events by day.
    pub events: Vec<Event>,
}

pub fn calendar(path: &Path) -> Read<Calendar> {
    read_calendar(&head(path, MOST)?)
}

fn read_calendar(bytes: &[u8]) -> Read<Calendar> {
    let mut out = Calendar::default();
    let mut boxes: Vec<String> = vec![];
    let mut zones: HashMap<String, Vec<Change>> = HashMap::new();
    let (mut zone, mut change) = (String::new(), Change::default());
    let mut event = Event::default();
    let mut long = None;
    let mut seen = false;
    lines(bytes, |line| {
        let kind = line.value.trim().to_uppercase();
        match line.name.as_str() {
            "BEGIN" => {
                seen |= kind == "VCALENDAR";
                match kind.as_str() {
                    "VEVENT" | "VTODO" => (event, long) = (Event { todo: kind == "VTODO", ..Event::default() }, None),
                    "STANDARD" | "DAYLIGHT" => change = Change::default(),
                    _ => {}
                }
                if boxes.len() < 64 {
                    boxes.push(kind);
                }
                return;
            }
            "END" => {
                while boxes.pop().is_some_and(|b| b != kind) {}
                match kind.as_str() {
                    "VEVENT" | "VTODO" if out.events.len() < MOST_CARDS => {
                        let mut event = std::mem::take(&mut event);
                        if let (None, Some(start), Some(long)) = (&event.end, &event.start, long.take()) {
                            event.end = Some(When { clock: start.clock + long, ..start.clone() });
                        }
                        out.events.push(event);
                    }
                    "STANDARD" | "DAYLIGHT" => zones.entry(zone.clone()).or_default().push(change.clone()),
                    _ => {}
                }
                return;
            }
            _ => {}
        }
        match boxes.last().map(String::as_str) {
            Some("VCALENDAR") if matches!(line.name.as_str(), "X-WR-CALNAME" | "NAME") => out.name = plain(&line.value),
            Some("VTIMEZONE") if line.name == "TZID" => zone = line.value.trim().to_owned(),
            Some("STANDARD" | "DAYLIGHT") => match line.name.as_str() {
                "DTSTART" => change.start = when(&line.value).map_or(0, |w| w.clock),
                "TZOFFSETTO" => change.ahead = ahead(&line.value).unwrap_or(0),
                "RRULE" => change.rule = rule(&line.value),
                _ => {}
            },
            Some("VEVENT" | "VTODO") => {
                let time = || when(&line.value).map(|w| When { zone: w.zone.clone().or(line.says("TZID").map(Into::into)), ..w });
                // "CN=Anna Lee:mailto:anna@example.org"
                let person = || line.says("CN").map(str::to_owned).filter(|n| !n.is_empty()).unwrap_or_else(|| {
                    let value = line.value.trim();
                    value.get(..7).filter(|p| p.eq_ignore_ascii_case("mailto:")).map_or(value, |_| &value[7..]).to_owned()
                });
                match line.name.as_str() {
                    "SUMMARY" => event.title = plain(&line.value),
                    "LOCATION" => event.place = plain(&line.value),
                    "DESCRIPTION" => event.about = plain(&line.value),
                    "URL" => event.link = line.value.trim().to_owned(),
                    "DTSTART" => event.start = time(),
                    "DTEND" | "DUE" => event.end = time(),
                    "DURATION" => long = duration(&line.value),
                    "RRULE" => event.rule = rule(&line.value),
                    "ORGANIZER" => event.host = person(),
                    "ATTENDEE" if event.guests.len() < 1000 => event.guests.push(person()),
                    "STATUS" => (event.cancelled, event.done) = (kind == "CANCELLED", event.done || kind == "COMPLETED"),
                    "COMPLETED" => event.done = true,
                    _ => {}
                }
            }
            _ => {}
        }
    });
    if !seen {
        return Err(Trouble::Damaged);
    }
    for time in out.events.iter_mut().flat_map(|e| [&mut e.start, &mut e.end]).flatten().filter(|t| t.ahead.is_none()) {
        let changes = time.zone.as_ref().and_then(|z| zones.get(z));
        time.ahead = changes.and_then(|all| all.iter().filter_map(|c| Some((c.before(time.clock)?, c.ahead))).max().map(|c| c.1).or(all.first().map(|c| c.ahead)));
    }
    out.events.sort_by_key(|e| {
        let at = if e.todo { e.end.as_ref().or(e.start.as_ref()) } else { e.start.as_ref() };
        (!e.todo, e.todo && e.done, at.map_or(i64::MAX, |w| w.clock - w.ahead.unwrap_or(0)))
    });
    Ok(out)
}

// ---- contacts

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    Phone,
    Mail,
    Chat,
    Address,
    Web,
    Birthday,
    Anniversary,
    Note,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub what: What,
    /// "HOME", "WORK", "CELL", "FAX", or the user's own word for it.
    pub of: String,
    pub value: String,
}

#[derive(Clone, Debug, Default)]
pub struct Contact {
    pub name: String,
    pub nick: String,
    /// Where they work, and as what.
    pub work: String,
    pub photo: Option<Arc<[u8]>>,
    pub facts: Vec<Fact>,
}

/// Year, month and day, as far as they are known.
pub fn birthday(text: &str) -> Option<(Option<i32>, i32, i32)> {
    let text = text.trim();
    let part = |t: &str| t.get(..2).and_then(|p| p.parse::<i32>().ok());
    let (year, m, d) = if let Some(rest) = text.strip_prefix("--") {
        let rest = rest.replace('-', "");
        (None, part(&rest)?, part(rest.get(2..)?)?)
    } else {
        let digits: String = text.split(['T', ' ']).next()?.chars().filter(char::is_ascii_digit).collect();
        (digits.get(..4)?.parse().ok(), part(digits.get(4..)?)?, part(digits.get(6..)?)?)
    };
    // 1604 is what some phones write for "no year".
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((year.filter(|y| *y > 1604), m, d))
}

pub fn contacts(path: &Path) -> Read<Vec<Contact>> {
    read_contacts(&head(path, MOST)?)
}

fn read_contacts(bytes: &[u8]) -> Read<Vec<Contact>> {
    let mut all: Vec<Contact> = vec![];
    let mut now: Option<(Contact, HashMap<String, String>, Vec<String>)> = None;
    let mut depth = 0;
    lines(bytes, |line| {
        let card = line.value.trim().eq_ignore_ascii_case("VCARD");
        match line.name.as_str() {
            "BEGIN" if card => {
                depth += 1;
                if depth == 1 {
                    now = Some(Default::default());
                }
                return;
            }
            "END" if card => {
                depth = (depth - 1).max(0);
                if depth == 0 && let Some((mut one, names, groups)) = now.take().filter(|_| all.len() < MOST_CARDS) {
                    // "item1.X-ABLabel:Boat" names "item1.TEL:…".
                    for (fact, group) in one.facts.iter_mut().zip(&groups) {
                        if let Some(name) = names.get(group).filter(|_| !group.is_empty()) {
                            fact.of = name.clone();
                        }
                    }
                    one.facts.sort_by_key(|f| f.what);
                    if one.name.is_empty() {
                        one.name = [&one.nick, &one.work].into_iter().find(|n| !n.is_empty()).or(one.facts.first().map(|f| &f.value)).cloned().unwrap_or_default();
                    }
                    all.push(one);
                }
                return;
            }
            _ => {}
        }
        let Some((one, names, groups)) = now.as_mut().filter(|_| depth == 1) else { return };
        let join = |parts: &[String], by: &str| parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(by);
        let value = || plain(&line.value);
        let mut fact = |what: What, value: String| {
            let kinds: Vec<String> = line.about.iter().filter(|a| a.0 == "TYPE").flat_map(|a| a.1.split(',')).map(|t| t.trim().to_uppercase()).collect();
            let of = ["CELL", "FAX", "PAGER", "HOME", "WORK"].into_iter().find(|k| kinds.iter().any(|t| t == k)).unwrap_or("");
            if !value.is_empty() && one.facts.len() < 2000 {
                one.facts.push(Fact { what, of: of.into(), value });
                groups.push(line.group.clone());
            }
        };
        match line.name.as_str() {
            "FN" => one.name = value(),
            "N" if one.name.is_empty() => {
                let p = line.parts();
                let at = |i: usize| p.get(i).cloned().unwrap_or_default();
                one.name = join(&[at(3), at(1), at(2), at(0), at(4)], " ");
            }
            "NICKNAME" => one.nick = value(),
            "ORG" => one.work = join(&[one.work.clone(), join(&line.parts(), ", ")], " · "),
            "TITLE" => one.work = join(&[value(), one.work.clone()], " · "),
            "TEL" => fact(What::Phone, value().trim_start_matches("tel:").to_owned()),
            "EMAIL" => fact(What::Mail, value()),
            "IMPP" | "X-SKYPE" | "X-JABBER" | "X-SIGNAL" | "X-TELEGRAM" | "X-MATRIX" => fact(What::Chat, value()),
            "URL" => fact(What::Web, value()),
            "NOTE" => fact(What::Note, value()),
            "BDAY" => fact(What::Birthday, value()),
            "ANNIVERSARY" | "X-ANNIVERSARY" => fact(What::Anniversary, value()),
            "ADR" => {
                let p = line.parts();
                let at = |i: usize| p.get(i).cloned().unwrap_or_default();
                fact(What::Address, join(&[at(0), at(2), at(1), join(&[at(5), at(3)], " "), at(4), at(6)], "\n"));
            }
            "PHOTO" => {
                let value = line.value.trim();
                let data = match value.get(..5).filter(|s| s.eq_ignore_ascii_case("data:")) {
                    Some(_) => value.split_once(',').map(|d| d.1),
                    None => line.says("ENCODING").map(|_| value),
                };
                one.photo = data.map(|d| base64(d.as_bytes()).into());
            }
            // Apple's own words come as "_$!<Home>!$_".
            "X-ABLABEL" => _ = names.insert(line.group.clone(), value().trim_start_matches("_$!<").trim_end_matches(">!$_").to_owned()),
            _ => {}
        }
    });
    if all.is_empty() {
        return Err(Trouble::Damaged);
    }
    all.sort_by_cached_key(|c| c.name.to_lowercase());
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendars() {
        let text = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Work\r\nBEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nDTSTART;TZID=\"W. Europe Standard Time\":20260701T090000\r\nDURATION:PT1H30M\r\nSUMMARY:Long\r\n  line\\, with a comma\\nand two\r\nATTENDEE;CN=\"Lee; Anna\":mailto:a@x\r\nORGANIZER:MAILTO:b@x\r\nRRULE:FREQ=MONTHLY;BYDAY=2TU,-1FR;UNTIL=20270101;INTERVAL=2\r\nBEGIN:VALARM\r\nDESCRIPTION:no\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART;TZID=W. Europe Standard Time:20260101T090000\r\nEND:VEVENT\r\nBEGIN:VTODO\r\nSUMMARY:Buy\r\nDUE;VALUE=DATE:20260105\r\nSTATUS:COMPLETED\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let c = read_calendar(text.as_bytes()).unwrap();
        assert_eq!((c.name.as_str(), c.events.len()), ("Work", 3));
        assert!(c.events[0].todo && c.events[0].done && c.events[0].end.as_ref().unwrap().whole_day);
        assert_eq!(c.events[1].start.as_ref().unwrap().ahead, Some(3600), "winter");
        let e = &c.events[2];
        assert_eq!((e.title.as_str(), e.about.as_str(), e.guests[0].as_str(), e.host.as_str()), ("Long line, with a comma\nand two", "", "Lee; Anna", "b@x"));
        let start = e.start.as_ref().unwrap();
        assert_eq!((start.ahead, start.day()), (Some(7200), days(2026, 7, 1)), "summer");
        assert_eq!(e.end.as_ref().unwrap().clock - start.clock, 5400);
        let r = e.rule.as_ref().unwrap();
        assert_eq!((r.every, r.step, r.days.as_slice(), r.until.is_some()), (Every::Month, 2, &[(2, 2), (-1, 5)][..], true));
    }

    #[test]
    fn contacts_of_every_age() {
        let old = "BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:M=FCller;J=\r\nan;;;\r\nTEL;CELL;VOICE:+49 1\r\nADR;WORK;ENCODING=QUOTED-PRINTABLE:;;Pier=204;Hamburg;;20457;Germany\r\nPHOTO;ENCODING=BASE64;JPEG:\r\n SGVs\r\n bG8=\r\n\r\nEND:VCARD\r\n";
        let new = "BEGIN:VCARD\nVERSION:4.0\nFN:Anna Lee\nORG:Harbour\\; Office;Pier 4\nTITLE:Captain\nTEL;VALUE=uri;TYPE=\"home,voice\":tel:+1-2\nitem1.EMAIL:a@x\nitem1.X-ABLabel:_$!<Boat>!$_\nBDAY:--0412\nPHOTO:data:image/png;base64,SGk=\nNOTE:one\\ntwo\nEND:VCARD\n";
        let all = read_contacts(format!("{old}{new}").as_bytes()).unwrap();
        assert_eq!((all[0].name.as_str(), all[0].work.as_str(), all[0].photo.as_deref()), ("Anna Lee", "Captain · Harbour; Office, Pier 4", Some(&b"Hi"[..])));
        let facts = |c: &Contact| c.facts.iter().map(|f| format!("{:?}/{}/{}", f.what, f.of, f.value)).collect::<Vec<_>>();
        assert_eq!(facts(&all[0]), ["Phone/HOME/+1-2", "Mail/Boat/a@x", "Birthday//--0412", "Note//one\ntwo"]);
        assert_eq!((all[1].name.as_str(), all[1].photo.as_deref()), ("Jan Müller", Some(&b"Hello"[..])));
        assert_eq!(facts(&all[1]), ["Phone/CELL/+49 1", "Address/WORK/Pier 4\n20457 Hamburg\nGermany"]);
        assert_eq!([birthday("--0412"), birthday("1985-04-12T00:00:00Z"), birthday("16040229"), birthday("x"), birthday("1985")], [Some((None, 4, 12)), Some((Some(1985), 4, 12)), Some((None, 2, 29)), None, None]);
    }

    #[test]
    fn hostile_cards() {
        for text in ["", "BEGIN:VCARD", ":::", "END:VCARD\nEND:VCARD\n", "BEGIN:VEVENT\nDTSTART:é\n"] {
            assert!(read_contacts(text.as_bytes()).is_err() && read_calendar(text.as_bytes()).is_err());
        }
        let deep = format!("BEGIN:VCALENDAR\n{}END:VEVENT\nEND:VCALENDAR", "BEGIN:VEVENT\n".repeat(100_000));
        read_calendar(deep.as_bytes()).unwrap();
        for value in ["99999999T999999Z", "00000101", "20260230", "2026é101", "T"] {
            let text = format!("BEGIN:VCALENDAR\nBEGIN:VTIMEZONE\nTZID:a\nBEGIN:STANDARD\nDTSTART:{value}\nTZOFFSETTO:-é\nRRULE:FREQ=YEARLY;BYMONTH=13,2;BYDAY=-9é,99MO\nEND:STANDARD\nEND:VTIMEZONE\nBEGIN:VEVENT\nDTSTART;TZID=a:{value}\nDURATION:P99999999999999999999W\nRRULE:FREQ=DAILY;INTERVAL=0;BYDAY=é,x\nEND:VEVENT\nEND:VCALENDAR");
            read_calendar(text.as_bytes()).unwrap();
        }
    }
}
