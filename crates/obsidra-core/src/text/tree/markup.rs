//! XML with the places of its parts. Unlike `doc::markup`, which forgives everything, this one says what is wrong.

use super::{Flaw, Key, Nodes, What};
use crate::doc::markup::unescape;
use crate::t;
use std::collections::HashMap;

struct Open<'a> {
    name: &'a str,
    id: Option<u32>,
    text: String,
    /// Where the text begins that is not in any element inside.
    from: Option<usize>,
}

pub fn read(text: &str, plist: bool) -> (Nodes, Option<Flaw>) {
    let mut nodes = Nodes::new();
    let flaw = fill(&mut nodes, text);
    if plist {
        let list = shape(&nodes);
        if !list.all[0].kids.is_empty() {
            return (list, flaw);
        }
    }
    (nodes, flaw)
}

fn fill(nodes: &mut Nodes, text: &str) -> Option<Flaw> {
    let flaw = |at: usize, what: String| Some(Flaw { at, what });
    let mut open: Vec<Open> = vec![];
    let mut at = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut roots = 0;
    let bytes = text.as_bytes();
    while at < bytes.len() {
        let rest = &text[at..];
        if !rest.starts_with('<') {
            let end = memchr::memchr(b'<', rest.as_bytes()).unwrap_or(rest.len());
            let words = &rest[..end];
            match open.last_mut() {
                Some(o) => {
                    if !words.trim().is_empty() {
                        o.from.get_or_insert(at + words.len() - words.trim_start().len());
                    }
                    o.text.push_str(&unescape(words));
                }
                None if !words.trim().is_empty() => return flaw(at + words.len() - words.trim_start().len(), t!("There is text outside of any element").into()),
                None => {}
            }
            at += end;
            continue;
        }
        // What has an end of its own and holds nothing for the tree.
        let skipped = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")].into_iter().find(|s| rest.starts_with(s.0));
        if let Some((begin, stop)) = skipped {
            let Some(end) = rest[begin.len()..].find(stop) else { return flaw(at, t!("This has no end").into()) };
            if begin == "<![CDATA[" && let Some(o) = open.last_mut() {
                o.from.get_or_insert(at);
                o.text.push_str(&rest[begin.len()..begin.len() + end]);
            }
            at += begin.len() + end + stop.len();
            continue;
        }
        if rest.starts_with("<!") {
            // A document type, with declarations in brackets.
            let mut depth = 0;
            let end = rest.bytes().position(|b| {
                depth += i32::from(b == b'[') - i32::from(b == b']');
                b == b'>' && depth <= 0
            });
            let Some(end) = end else { return flaw(at, t!("This has no end").into()) };
            at += end + 1;
            continue;
        }
        // The end of the tag; ">" may stand in a value.
        let mut quote = 0;
        let end = rest.bytes().position(|b| {
            if quote != 0 {
                if b == quote { quote = 0 }
            } else if matches!(b, b'"' | b'\'') {
                quote = b;
            }
            quote == 0 && b == b'>'
        });
        let Some(end) = end else { return flaw(at, t!("This has no end").into()) };
        let inner = &rest[1..end];
        let after = at + end + 1;
        if let Some(name) = inner.strip_prefix('/') {
            let name = name.trim();
            let Some(o) = open.pop() else { return flaw(at, t!("“{name}” is closed here, but was not opened", name)) };
            if o.name != name {
                let wanted = o.name;
                return flaw(at, t!("“{name}” is closed here, but “{wanted}” is still open", name, wanted));
            }
            close(nodes, o, after, at);
            at = after;
            continue;
        }
        let empty = inner.ends_with('/');
        let inner = inner.strip_suffix('/').unwrap_or(inner);
        let name = &inner[..inner.find(char::is_whitespace).unwrap_or(inner.len())];
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit() || c.is_ascii_punctuation() && c != '_' && c != ':') {
            return flaw(at, t!("This is no element").into());
        }
        if open.is_empty() {
            roots += 1;
            if roots > 1 {
                return flaw(at, t!("There is more than one outermost element").into());
            }
        }
        let above = open.last().map_or(Some(0), |o| o.id);
        let id = above.and_then(|a| nodes.add(a, Key::Name(name.into()), What::Object, String::new(), at..after));
        let mut on = at + 1 + name.len();
        let stop = at + 1 + inner.len();
        while on < stop {
            on += text[on..stop].len() - text[on..stop].trim_start().len();
            let part = &text[on..stop];
            if part.is_empty() {
                break;
            }
            let equals = part.find('=').map(|e| (part[..e].trim_end(), part[e + 1..].trim_start()));
            let Some((key, value)) = equals.filter(|(key, value)| !key.is_empty() && !key.contains(char::is_whitespace) && value.starts_with(['"', '\''])) else { return flaw(on, t!("An attribute needs a value in quotes").into()) };
            let from = stop - value.len();
            let Some(long) = value[1..].find(&value[..1]) else { return flaw(on, t!("This has no end").into()) };
            if let Some(id) = id {
                nodes.add(id, Key::Name(key.into()), What::Side, unescape(&value[1..1 + long]).into_owned(), on..from + long + 2);
            }
            on = from + long + 2;
        }
        if !empty {
            open.push(Open { name, id, text: String::new(), from: None });
        }
        at = after;
    }
    let left = open.pop();
    if let Some(o) = left {
        let at = o.id.map_or(text.len(), |id| nodes.all[id as usize].at.start);
        let name = o.name;
        close(nodes, o, text.len(), text.len());
        open.into_iter().rev().for_each(|o| close(nodes, o, text.len(), text.len()));
        return flaw(at, t!("“{name}” is opened here and never closed", name));
    }
    (roots == 0).then(|| Flaw { at: 0, what: t!("There is no element in this file").into() })
}

fn close(nodes: &mut Nodes, o: Open, end: usize, inner: usize) {
    let Some(id) = o.id else { return };
    let node = &mut nodes.all[id as usize];
    node.at.end = end;
    let words = o.text.trim();
    if words.is_empty() {
        return;
    }
    if node.kids.is_empty() {
        node.text = words.into();
        node.what = What::Text;
    } else if let Some(from) = o.from {
        nodes.add(id, Key::Number(0), What::Text, words.into(), from..inner);
    }
}

/// A property list as what it means: names and values instead of elements.
fn shape(from: &Nodes) -> Nodes {
    let mut out = Nodes::new();
    let kids = |id: u32| from.all[id as usize].kids.iter().copied().filter(|k| from.all[*k as usize].what != What::Side);
    let name = |id: u32| match &from.all[id as usize].key { Key::Name(n) => n.as_str(), Key::Number(_) => "" };
    let Some(top) = kids(0).find(|k| name(*k) == "plist").and_then(|p| kids(p).next()) else { return out };
    // Which node of the new tree each one goes into, with its key and where that begins.
    let mut work = vec![];
    let mut into = HashMap::new();
    let mut spread = |id: u32, to: u32, work: &mut Vec<(u32, u32, Key, usize)>| {
        let mut key = None;
        let mut found = vec![];
        for (i, kid) in kids(id).enumerate() {
            let node = &from.all[kid as usize];
            if name(id) != "dict" {
                found.push((kid, to, Key::Number(i), node.at.start));
            } else if name(kid) == "key" {
                key = Some((node.text.clone(), node.at.start));
            } else if let Some((key, at)) = key.take() {
                found.push((kid, to, Key::Name(key), at));
            }
        }
        // The last in, the first out.
        work.extend(found.into_iter().rev());
        into.insert(id, to);
    };
    if matches!(name(top), "dict" | "array") { spread(top, 0, &mut work) } else { work.push((top, 0, Key::Number(0), from.all[top as usize].at.start)) }
    while let Some((id, to, key, start)) = work.pop() {
        let node = &from.all[id as usize];
        let (what, text) = match name(id) {
            "dict" => (What::Object, String::new()),
            "array" => (What::List, String::new()),
            "true" | "false" => (What::Word, name(id).to_owned()),
            "integer" | "real" => (What::Number, node.text.clone()),
            _ => (What::Text, node.text.clone()),
        };
        let Some(new) = out.add(to, key, what, text, start..node.at.end) else { break };
        if matches!(what, What::Object | What::List) {
            spread(id, new, &mut work);
        }
    }
    out
}
