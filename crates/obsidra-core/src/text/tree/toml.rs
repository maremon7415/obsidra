//! TOML by the `toml` crate, whose values know where they stand.

use super::{Flaw, Key, Nodes, What};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

pub fn read(text: &str) -> (Nodes, Option<Flaw>) {
    let mut nodes = Nodes::new();
    // What stands before a mistake is shown all the same.
    let (table, flaws) = DeTable::parse_recoverable(text);
    fill(&mut nodes, 0, table.get_ref(), text);
    // The first in the text.
    let flaw = flaws.iter().map(|e| Flaw { at: e.span().map_or(0, |s| s.start), what: e.message().to_owned() }).min_by_key(|f| f.at);
    (nodes, flaw)
}

fn fill(nodes: &mut Nodes, above: u32, table: &DeTable, text: &str) {
    // As they are written, not by the alphabet.
    let mut all: Vec<_> = table.iter().collect();
    all.sort_by_key(|(name, _)| name.span().start);
    for (name, value) in all {
        put(nodes, above, Key::Name(name.get_ref().to_string()), name.span().start, value, text);
    }
}

fn put(nodes: &mut Nodes, above: u32, key: Key, from: usize, value: &Spanned<DeValue>, text: &str) {
    let mut at = from.min(value.span().start)..value.span().end.max(from);
    let raw = || text.get(value.span()).unwrap_or_default().to_owned();
    let (what, shown) = match value.get_ref() {
        DeValue::Table(_) => (What::Object, String::new()),
        DeValue::Array(_) => (What::List, String::new()),
        DeValue::String(s) => (What::Text, s.to_string()),
        DeValue::Boolean(b) => (What::Word, b.to_string()),
        _ => (What::Number, raw()),
    };
    let Some(id) = nodes.add(above, key, what, shown, at.clone()) else { return };
    match value.get_ref() {
        DeValue::Table(table) => fill(nodes, id, table, text),
        DeValue::Array(list) => list.iter().enumerate().for_each(|(i, v)| put(nodes, id, Key::Number(i), v.span().start, v, text)),
        _ => return,
    }
    // A "[table]" is only its heading to the parser; it holds what stands below it.
    for kid in nodes.all[id as usize].kids.clone() {
        let inner = nodes.all[kid as usize].at.clone();
        at = at.start.min(inner.start)..at.end.max(inner.end);
    }
    nodes.all[id as usize].at = at;
}
