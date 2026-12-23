//! JSON, read as the bytes it is written in: numbers, the order of keys and odd spellings stay as they were, and a
//! file of 100 MB needs no more memory than that.

use super::tree::{Flaw, What};
use crate::t;
use std::io::{self, Write};
use std::ops::Range;

/// Deeper than this nothing is meant to be read.
const DEEP: usize = 10_000;

/// Where the next thing stands: over spaces, and over comments where those are allowed.
pub(super) fn over_space(text: &[u8], mut at: usize, loose: bool) -> usize {
    loop {
        while text.get(at).is_some_and(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t')) {
            at += 1;
        }
        if !loose || text.get(at) != Some(&b'/') {
            return at;
        }
        at = match text.get(at + 1) {
            Some(b'/') => memchr::memchr(b'\n', &text[at..]).map_or(text.len(), |n| at + n),
            Some(b'*') => memchr::memmem::find(&text[at + 2..], b"*/").map_or(text.len(), |n| at + n + 4),
            _ => return at,
        };
    }
}

/// The end of the string that begins here. None: it has none.
fn string(text: &[u8], at: usize) -> Option<usize> {
    let quote = *text.get(at)?;
    let mut on = at + 1;
    loop {
        let next = on + memchr::memchr2(quote, b'\\', text.get(on..)?)?;
        if text[next] == quote {
            return Some(next + 1);
        }
        on = next + 2;
    }
}

fn is_word(b: u8) -> bool {
    !matches!(b, b',' | b':' | b'[' | b']' | b'{' | b'}' | b'"' | b'\'' | b'/' | b' ' | b'\n' | b'\r' | b'\t')
}

fn is_number(word: &[u8]) -> bool {
    let digits = |t: &[u8]| t.iter().take_while(|b| b.is_ascii_digit()).count();
    let mut rest = word.strip_prefix(b"-").unwrap_or(word);
    let whole = digits(rest);
    if whole == 0 || whole > 1 && rest[0] == b'0' {
        return false;
    }
    rest = &rest[whole..];
    if let Some(part) = rest.strip_prefix(b".") {
        let n = digits(part);
        if n == 0 {
            return false;
        }
        rest = &part[n..];
    }
    if let [b'e' | b'E', power @ ..] = rest {
        let power = power.strip_prefix(b"+").or(power.strip_prefix(b"-")).unwrap_or(power);
        return !power.is_empty() && digits(power) == power.len();
    }
    rest.is_empty()
}

/// What the parts of a text are told to, in their order.
enum Part<'a> {
    Open(u8),
    /// The bracket, and whether nothing was in it.
    Close(u8, bool),
    Comma,
    Colon,
    /// A string, a number or a word.
    Plain(&'a [u8]),
    Comment(&'a [u8]),
}

/// Goes through one value from `at` on and gives its end. `loose` allows what JSONC and JSON5 do.
fn walk(text: &[u8], mut at: usize, loose: bool, tell: &mut dyn FnMut(Part) -> io::Result<()>) -> Result<Result<usize, Flaw>, io::Error> {
    let flaw = |at: usize, what: &str| Ok(Err(Flaw { at: at.min(text.len()), what: what.into() }));
    let mut open: Vec<u8> = vec![];
    // Whether a value has to come, or may: after "[" and a comma that is allowed to be the last.
    let (mut must, mut key) = (true, false);
    loop {
        let from = at;
        at = over_space(text, at, loose);
        if loose && at > from {
            let between = text[from..at].trim_ascii();
            if !between.is_empty() {
                tell(Part::Comment(between))?;
            }
        }
        let Some(&b) = text.get(at) else {
            return match open.last() {
                Some(b'{') => flaw(at, t!("A “}” is missing at the end")),
                Some(_) => flaw(at, t!("A “]” is missing at the end")),
                None => flaw(at, t!("A value is missing")),
            };
        };
        let mut done = false;
        if matches!(b, b'}' | b']') {
            let fits = open.last().is_some_and(|o| *o + 2 == b);
            if !fits {
                return flaw(at, t!("This bracket closes nothing"));
            }
            if must && !loose {
                return flaw(at, t!("Nothing follows the comma before this"));
            }
            open.pop();
            tell(Part::Close(b, false))?;
            at += 1;
            done = true;
        } else if key {
            let end = if b == b'"' || loose && b == b'\'' { string(text, at) } else if loose && is_word(b) { Some(at + text[at..].iter().take_while(|b| is_word(**b)).count()) } else { return flaw(at, t!("The name of a value belongs here, in “\"”")) };
            let Some(end) = end else { return flaw(at, t!("This text has no end")) };
            tell(Part::Plain(&text[at..end]))?;
            at = over_space(text, end, loose);
            if text.get(at) != Some(&b':') {
                return flaw(at, t!("A “:” is missing here"));
            }
            tell(Part::Colon)?;
            at += 1;
            (key, must) = (false, true);
            continue;
        } else if matches!(b, b'{' | b'[') {
            if open.len() >= DEEP {
                return flaw(at, t!("This is nested too deeply"));
            }
            open.push(b);
            at += 1;
            let next = over_space(text, at, loose);
            if text.get(next) == Some(&(b + 2)) && text[at..next].trim_ascii().is_empty() {
                open.pop();
                tell(Part::Close(b + 2, true))?;
                at = next + 1;
                done = true;
            } else {
                tell(Part::Open(b))?;
                // In here a value has to come.
                (key, must) = (b == b'{', true);
                continue;
            }
        }
        if !done {
            let end = if b == b'"' || loose && b == b'\'' {
                match string(text, at) {
                    Some(end) => end,
                    None => return flaw(at, t!("This text has no end")),
                }
            } else {
                let end = at + text[at..].iter().take_while(|b| is_word(**b)).count();
                let word = &text[at..end];
                if !(matches!(word, b"true" | b"false" | b"null") || is_number(word) || loose && matches!(word.first(), Some(b'0'..=b'9' | b'+' | b'-' | b'.' | b'N' | b'I'))) {
                    return flaw(at, if word.is_empty() { t!("A value is missing here") } else { t!("This is no value") });
                }
                end
            };
            tell(Part::Plain(&text[at..end]))?;
            at = end;
        }
        // Behind a value.
        let Some(&around) = open.last() else { return Ok(Ok(at)) };
        let next = over_space(text, at, loose);
        match text.get(next) {
            Some(b',') => {
                tell(Part::Comma)?;
                at = next + 1;
                (key, must) = (around == b'{', true);
            }
            Some(b'}' | b']') | None => (key, must) = (false, false),
            Some(_) => return flaw(next, t!("A “,” is missing before this")),
        }
    }
}

/// The first mistake, if there is one.
pub fn check(text: &[u8], loose: bool) -> Option<Flaw> {
    let begin = if text.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    match walk(text, begin, loose, &mut |_| Ok(())) {
        Ok(Ok(end)) => {
            let next = over_space(text, end, loose);
            (next < text.len()).then(|| Flaw { at: next, what: t!("This is behind the end of the value").into() })
        }
        Ok(Err(flaw)) => Some(flaw),
        Err(_) => None,
    }
}

/// Writes the value with each part on a line of its own, or, without an `indent`, in as little space as there can be.
pub fn write(text: &[u8], indent: Option<&str>, loose: bool, out: &mut dyn Write) -> io::Result<Result<(), Flaw>> {
    if let Some(flaw) = check(text, loose) {
        return Ok(Err(flaw));
    }
    let begin = if text.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    let mut depth = 0;
    let line = |out: &mut dyn Write, depth: usize| -> io::Result<()> {
        let Some(indent) = indent else { return Ok(()) };
        out.write_all(b"\n")?;
        (0..depth).try_for_each(|_| out.write_all(indent.as_bytes()))
    };
    // A line is begun only when something comes on it: behind the last comma of JSON5 nothing may.
    let mut fresh = false;
    let end = walk(text, begin, loose, &mut |part| {
        if std::mem::take(&mut fresh) && !matches!(part, Part::Close(_, false)) {
            line(out, depth)?;
        }
        match part {
            Part::Open(b) => {
                out.write_all(&[b])?;
                depth += 1;
                fresh = true;
            }
            Part::Close(b, true) => out.write_all(&[b - 2, b])?,
            Part::Close(b, false) => {
                depth -= 1;
                line(out, depth)?;
                out.write_all(&[b])?;
            }
            Part::Comma => {
                out.write_all(b",")?;
                fresh = true;
            }
            Part::Colon => out.write_all(if indent.is_some() { b": " } else { b":" })?,
            Part::Plain(text) => out.write_all(text)?,
            Part::Comment(text) if indent.is_some() => {
                out.write_all(text)?;
                fresh = true;
            }
            // Behind "//" nothing could follow on the same line.
            Part::Comment(_) => {}
        }
        Ok(())
    })?;
    if let (true, Ok(end)) = (loose && indent.is_some(), end) {
        let rest = text[end..].trim_ascii();
        if !rest.is_empty() {
            out.write_all(b"\n")?;
            out.write_all(rest)?;
        }
    }
    if indent.is_some() {
        out.write_all(b"\n")?;
    }
    Ok(Ok(()))
}

/// `write` for a text.
pub fn format(text: &str, indent: Option<&str>, loose: bool) -> Result<String, Flaw> {
    let mut out = Vec::with_capacity(text.len() * 5 / 4);
    write(text.as_bytes(), indent, loose, &mut out).unwrap_or(Ok(()))?;
    Ok(String::from_utf8(out).unwrap_or_default())
}

/// A value in a file: where its name begins (for one without: itself), where the name ends, and the value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub from: u32,
    pub named: u32,
    pub start: u32,
    pub end: u32,
}

/// The end of a value, without a look at whether it is right.
fn skip(text: &[u8], at: usize, loose: bool) -> usize {
    match text.get(at) {
        Some(b'"') => return string(text, at).unwrap_or(text.len()),
        Some(b'\'') if loose => return string(text, at).unwrap_or(text.len()),
        Some(b'{' | b'[') => {}
        _ => return at + text[at.min(text.len())..].iter().take_while(|b| is_word(**b)).count(),
    }
    let (mut depth, mut on) = (0usize, at);
    while let Some(b) = text.get(on) {
        match b {
            b'"' => on = string(text, on).unwrap_or(text.len()),
            b'\'' if loose => on = string(text, on).unwrap_or(text.len()),
            b'/' if loose => on = over_space(text, on, true).max(on + 1),
            b'{' | b'[' => {
                depth += 1;
                on += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                on += 1;
                if depth == 0 {
                    return on;
                }
            }
            _ => on += 1,
        }
    }
    text.len()
}

/// What is directly inside of the value that begins here. Broken text gives what stands before the break.
pub fn inside(text: &[u8], at: usize, loose: bool, each: &mut dyn FnMut(Place) -> bool) {
    let Some(kind @ (b'{' | b'[')) = text.get(at) else { return };
    let mut on = at + 1;
    loop {
        on = over_space(text, on, loose);
        let from = on;
        let mut named = on;
        if *kind == b'{' {
            match text.get(on) {
                Some(b'}') | None => return,
                Some(b'"') => named = string(text, on).unwrap_or(text.len()),
                Some(b'\'') if loose => named = string(text, on).unwrap_or(text.len()),
                Some(b) if loose && is_word(*b) => named = on + text[on..].iter().take_while(|b| is_word(**b)).count(),
                Some(_) => return,
            }
            on = over_space(text, named, loose);
            if text.get(on) != Some(&b':') {
                return;
            }
            on = over_space(text, on + 1, loose);
        } else if matches!(text.get(on), Some(b']') | None) {
            return;
        }
        let end = skip(text, on, loose);
        if end == on || !each(Place { from: from as u32, named: named as u32, start: on as u32, end: end as u32 }) {
            return;
        }
        on = over_space(text, end, loose);
        if text.get(on) != Some(&b',') {
            return;
        }
        on += 1;
    }
}

/// The lines of a file that has a value on each.
pub fn lines(text: &[u8], each: &mut dyn FnMut(Place) -> bool) {
    let mut from = 0;
    while from < text.len() {
        let end = memchr::memchr(b'\n', &text[from..]).map_or(text.len(), |n| from + n);
        let line = &text[from..end];
        let start = from + (line.len() - line.trim_ascii_start().len());
        let stop = start + text[start..end].trim_ascii_end().len();
        if stop > start && !each(Place { from: start as u32, named: start as u32, start: start as u32, end: stop as u32 }) {
            return;
        }
        from = end + 1;
    }
}

pub fn what(text: &[u8], start: usize) -> What {
    match text.get(start) {
        Some(b'{') => What::Object,
        Some(b'[') => What::List,
        Some(b'"' | b'\'') => What::Text,
        Some(b't' | b'f' | b'n') => What::Word,
        _ => What::Number,
    }
}

/// The text of a string without its quotes and escapes; anything else as it is.
pub fn plain(raw: &str) -> String {
    let Some(inner) = raw.strip_prefix(['"', '\'']).map(|r| r.strip_suffix(['"', '\'']).unwrap_or(r)) else { return raw.into() };
    if !inner.contains('\\') {
        return inner.into();
    }
    serde_json::from_str(raw).unwrap_or_else(|_| inner.into())
}

/// Text as a string.
pub fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// The bytes that a value takes in a text of this length, never past its end.
pub fn within(place: Range<u32>, text: &[u8]) -> Range<usize> {
    let end = (place.end as usize).min(text.len());
    (place.start as usize).min(end)..end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nice(text: &str) -> Result<String, Flaw> {
        format(text, Some("  "), false)
    }

    #[test]
    fn only_the_space_changes() {
        let odd = "{\"b\":1.0,\"a\" : [1,2 , {} ,[ ]],\n\"é\\\"{,\":12345678901234567890123,\"x\":{\"y\":null}}";
        let made = nice(odd).unwrap();
        assert_eq!(made, "{\n  \"b\": 1.0,\n  \"a\": [\n    1,\n    2,\n    {},\n    []\n  ],\n  \"é\\\"{,\": 12345678901234567890123,\n  \"x\": {\n    \"y\": null\n  }\n}\n");
        assert_eq!(nice(&made).unwrap(), made);
        assert_eq!(format(&made, None, false).unwrap(), "{\"b\":1.0,\"a\":[1,2,{},[]],\"é\\\"{,\":12345678901234567890123,\"x\":{\"y\":null}}");
        assert_eq!(nice(" 5 ").unwrap(), "5\n");
        assert_eq!(format("// a\n{ // b\n x: 'y', /* c */ }", Some(" "), true).unwrap(), "// a\n{\n // b\n x: 'y',\n /* c */\n}\n");
    }

    #[test]
    fn mistakes_are_found_where_serde_finds_them() {
        for bad in ["{\"a\":}", "[1,]", "[1 2]", "{\"a\" 1}", "{a:1}", "[1}", "\"abc", "[", "{", "", "01", "1.", "-", "[tru]", "5 5", "{,}", "[,1]", "{\"a\":1,}", "]", "'a'", "// c\n1", "1e", "[1,,2]"] {
            assert!(check(bad.as_bytes(), false).is_some() && serde_json::from_str::<serde_json::Value>(bad).is_err(), "{bad}");
        }
        for good in ["{}", "[]", "[[],{}]", "-1.5e+10", "0", "\"\\\"\"", "{\"a\":[1,{\"b\":null}],\"c\":true}", " [ 1 , 2 ] "] {
            assert!(check(good.as_bytes(), false).is_none() && serde_json::from_str::<serde_json::Value>(good).is_ok(), "{good}");
        }
        assert!(check(b"{a:1,'b':[0x1f,+2,.5,],}//x", true).is_none());
        assert_eq!(check(b"[1,\n 2 3]", false).unwrap().at, 7);
        assert!(check(&b"[".repeat(1_000_000), false).is_some());
    }

    #[test]
    fn what_is_inside() {
        let all = |text: &str, loose| {
            let mut out = vec![];
            inside(text.as_bytes(), 0, loose, &mut |p| {
                out.push((text[p.from as usize..p.named as usize].to_owned(), text[p.start as usize..p.end as usize].to_owned()));
                true
            });
            out
        };
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(all(r#"{"a": [1,"]"] , "b":{"c":"}"}, "d":1.5}"#, false), [pair("\"a\"", r#"[1,"]"]"#), pair("\"b\"", r#"{"c":"}"}"#), pair("\"d\"", "1.5")]);
        assert_eq!(all("[1, [2], \"x\"]", false), [pair("", "1"), pair("", "[2]"), pair("", "\"x\"")]);
        assert_eq!(all("{a: 1, /* , */ 'b': [ // ]\n ],}", true), [pair("a", "1"), pair("'b'", "[ // ]\n ]")]);
        for broken in ["{", "[", "[1", "{\"a", "{\"a\":", "{\"a\":[", "[}", "[,", "{\"a\"}", "[\"\\"] {
            all(broken, false);
            all(broken, true);
        }
        assert_eq!(plain(r#""a\nb\u00e9""#), "a\nb\u{e9}");
    }
}
