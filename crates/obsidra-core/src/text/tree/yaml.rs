//! YAML by the `saphyr-parser` crate. References stay what they are: a file can not grow by them.

use super::{Flaw, Key, Nodes, What};
use saphyr_parser::{Event, Parser, ScalarStyle};

/// Counts places in characters, in rising order mostly, as bytes.
struct Bytes<'a> {
    text: &'a str,
    chars: usize,
    bytes: usize,
}

impl Bytes<'_> {
    fn of(&mut self, chars: usize) -> usize {
        if chars < self.chars {
            // One step back at most: the end of what was before.
            let back = self.chars - chars;
            return self.text[..self.bytes].char_indices().rev().nth(back - 1).map_or(0, |(i, _)| i);
        }
        while self.chars < chars && self.bytes < self.text.len() {
            self.bytes += self.text[self.bytes..].chars().next().map_or(1, char::len_utf8);
            self.chars += 1;
        }
        self.bytes
    }
}

struct Open {
    id: Option<u32>,
    list: bool,
    count: usize,
    /// The name that waits for its value, and where it begins.
    key: Option<(String, usize)>,
    /// A name that is no plain text itself, so what is in it is not shown.
    hidden: bool,
}

pub fn read(text: &str) -> (Nodes, Option<Flaw>) {
    let mut nodes = Nodes::new();
    let mut bytes = Bytes { text, chars: 0, bytes: 0 };
    let mut open: Vec<Open> = vec![];
    // The top of each document.
    let mut tops: Vec<u32> = vec![];
    let mut flaw = None;
    for event in Parser::new_from_str(text) {
        let (event, span) = match event {
            Ok(e) => e,
            Err(e) => {
                flaw = Some(Flaw { at: bytes.of(e.marker().index()), what: e.info().to_owned() });
                break;
            }
        };
        let start = bytes.of(span.start.index());
        let (what, shown) = match event {
            Event::StreamEnd => break,
            Event::Scalar(value, style, ..) => {
                let plain = matches!(style, ScalarStyle::Plain);
                (match &*value {
                    "true" | "false" | "null" | "~" | "" if plain => What::Word,
                    v if plain && v.parse::<f64>().is_ok() => What::Number,
                    _ => What::Text,
                }, value.into_owned())
            }
            Event::Alias(_) => {
                let end = bytes.of(span.end.index());
                (What::Word, text.get(start..end).unwrap_or_default().trim().to_owned())
            }
            Event::SequenceStart(..) => (What::List, String::new()),
            Event::MappingStart(..) => (What::Object, String::new()),
            Event::SequenceEnd | Event::MappingEnd => {
                let end = bytes.of(span.end.index());
                let done = open.pop();
                if let Some(id) = done.as_ref().and_then(|d| d.id) {
                    let from = nodes.all[id as usize].at.start;
                    nodes.all[id as usize].at.end = from + text.get(from..end.max(from)).unwrap_or_default().trim_end().len();
                }
                if done.is_some_and(|d| d.hidden) && let Some(around) = open.last_mut() {
                    around.key = Some(("?".into(), start));
                }
                continue;
            }
            _ => continue,
        };
        let holds = matches!(what, What::List | What::Object);
        let end = if holds { start } else { bytes.of(span.end.index()) };
        let hidden = open.last().is_some_and(|o| o.hidden || !o.list && o.key.is_none()) && holds;
        let mut from = start;
        let id = match open.last_mut() {
            Some(around) if around.hidden => None,
            Some(around) => {
                let key = if around.list {
                    around.count += 1;
                    Key::Number(around.count - 1)
                } else if let Some((name, at)) = around.key.take() {
                    from = at;
                    Key::Name(name)
                } else {
                    if !holds {
                        around.key = Some((shown, start));
                        continue;
                    }
                    Key::Number(0)
                };
                around.id.filter(|_| !hidden).and_then(|above| nodes.add(above, key, what, shown, from.min(start)..end.max(start)))
            }
            None => {
                let id = nodes.add(0, Key::Number(tops.len()), what, shown, start..end);
                tops.extend(id);
                id
            }
        };
        if holds {
            open.push(Open { id, list: what == What::List, count: 0, key: None, hidden });
        }
        if nodes.full {
            break;
        }
    }
    // Where a mistake cut it off.
    for o in open {
        if let Some(id) = o.id {
            nodes.all[id as usize].at.end = text.len();
        }
    }
    // One document needs no row of its own around it.
    if let [only] = tops[..] && matches!(nodes.all[only as usize].what, What::List | What::Object) {
        let kids = std::mem::take(&mut nodes.all[only as usize].kids);
        nodes.all[0].kids = kids;
    }
    (nodes, flaw)
}
