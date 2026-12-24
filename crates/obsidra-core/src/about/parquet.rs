//! The list of columns at the end of a Parquet file: what is in it, not the values. It is written in the compact form
//! of Thrift, where each field says how far its number is from the one before.

use super::*;

/// Deeper than the list of columns goes.
const DEEPEST: u32 = 16;

enum Item {
    Number(i64),
    Bytes(Vec<u8>),
    List(Vec<Item>),
    /// By the numbers of the fields.
    Fields(Vec<(i64, Item)>),
}

impl Item {
    fn get(&self, field: i64) -> Option<&Item> {
        if let Item::Fields(all) = self { all.iter().find(|f| f.0 == field).map(|f| &f.1) } else { None }
    }

    fn number(&self, field: i64) -> Option<i64> {
        if let Some(Item::Number(n)) = self.get(field) { Some(*n) } else { None }
    }

    fn text(&self, field: i64) -> String {
        if let Some(Item::Bytes(b)) = self.get(field) { short(b) } else { String::new() }
    }

    fn list(&self, field: i64) -> &[Item] {
        if let Some(Item::List(all)) = self.get(field) { all } else { &[] }
    }
}

struct Thrift<'a>(&'a [u8]);

impl Thrift<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*b)
    }

    fn plain(&mut self) -> Option<u64> {
        let mut n = 0;
        for i in 0..10 {
            let b = self.byte()?;
            n |= u64::from(b & 127).checked_shl(7 * i).unwrap_or(0);
            if b & 128 == 0 {
                return Some(n);
            }
        }
        None
    }

    /// Small negative numbers are short as well.
    fn number(&mut self) -> Option<i64> {
        self.plain().map(|n| (n >> 1) as i64 ^ -((n & 1) as i64))
    }

    fn item(&mut self, kind: u8, depth: u32) -> Option<Item> {
        if depth > DEEPEST {
            return None;
        }
        Some(match kind {
            1 | 2 => Item::Number(i64::from(kind == 1)),
            3 => Item::Number(self.byte()? as i8 as i64),
            4..=6 => Item::Number(self.number()?),
            7 => {
                self.0 = self.0.get(8..)?;
                Item::Number(0)
            }
            8 => {
                let len = usize::try_from(self.plain()?).ok()?;
                let part = self.0.get(..len)?.to_vec();
                self.0 = &self.0[len..];
                Item::Bytes(part)
            }
            9 | 10 => {
                let head = self.byte()?;
                let count = if head >> 4 == 15 { self.plain()? } else { u64::from(head >> 4) };
                // Every item takes a byte, so no more can be there.
                if count > self.0.len() as u64 {
                    return None;
                }
                let kind = head & 15;
                // In a list, a truth value is a byte of its own.
                let one = |t: &mut Self| if kind <= 2 { t.byte().map(|b| Item::Number(i64::from(b == 1))) } else { t.item(kind, depth + 1) };
                Item::List((0..count).map(|_| one(self)).collect::<Option<_>>()?)
            }
            12 => {
                let mut all = vec![];
                let mut last = 0;
                loop {
                    let head = self.byte()?;
                    if head == 0 {
                        break;
                    }
                    last = if head >> 4 == 0 { self.number()? } else { last + i64::from(head >> 4) };
                    all.push((last, self.item(head & 15, depth + 1)?));
                }
                Item::Fields(all)
            }
            _ => return None,
        })
    }
}

/// A name, cut: it is written again for everything that lies below it.
fn short(name: &[u8]) -> String {
    String::from_utf8_lossy(&name[..name.len().min(300)]).into_owned()
}

pub fn read(source: &Source) -> Read<About> {
    let end = source.at(source.len.saturating_sub(8), 8);
    if end.len() < 8 || &end[4..] != b"PAR1" {
        return Err(Trouble::Damaged);
    }
    let len = u64::from(u32::from_le_bytes(end[..4].try_into().expect("is long enough")));
    if len > LARGEST_SMALL {
        return Err(Trouble::TooLarge);
    }
    let bytes = source.at((source.len - 8).checked_sub(len).ok_or(Trouble::Damaged)?, len);
    let told = Thrift(&bytes).item(12, 0).ok_or(Trouble::Damaged)?;
    let rows = told.number(3).unwrap_or(0).max(0) as u64;
    let groups = told.list(4);

    // The size of each column over all groups of rows, by its way through the table.
    let mut sizes = std::collections::HashMap::<Vec<String>, (u64, i64)>::new();
    for column in groups.iter().flat_map(|g| g.list(1)).filter_map(|c| c.get(3)) {
        let way = column.list(3).iter().map(|n| if let Item::Bytes(b) = n { short(b) } else { String::new() }).collect();
        let entry = sizes.entry(way).or_default();
        *entry = (entry.0.saturating_add(column.number(7).unwrap_or(0).max(0) as u64), column.number(4).unwrap_or(-1));
    }
    let mut table = Table::new(t!("Columns"), &[t!("Name"), t!("Type"), t!("May be empty"), t!("Size"), t!("Packed with")], 0);
    // Columns lie in each other: how many are still to come at each step.
    let mut open: Vec<(String, i64)> = vec![];
    for column in told.list(2).iter().skip(1) {
        while open.last().is_some_and(|o| o.1 <= 0) {
            open.pop();
        }
        if let Some(last) = open.last_mut() {
            last.1 -= 1;
        }
        let way: Vec<String> = open.iter().map(|o| o.0.clone()).chain([column.text(4)]).collect();
        let kids = column.number(5).unwrap_or(0);
        let size = sizes.get(&way);
        let row = vec![
            Value::Code(way.join(".").chars().take(1000).collect()),
            Value::Text(kind(column).into()),
            Value::Text(match column.number(3) { Some(1) => t!("Yes"), Some(2) => t!("Several values"), _ => t!("No") }.into()),
            size.map_or(Value::Text(String::new()), |s| Value::Size(s.0)),
            Value::Text(size.map_or("", |s| packed(s.1)).into()),
        ];
        if kids > 0 && open.len() < 64 {
            open.push((column.text(4), kids));
        }
        if !table.add(row) {
            break;
        }
    }
    let mut card = Card::new("");
    card.add(t!("Rows"), Value::Number(rows));
    card.add(t!("Groups of rows"), Value::Number(groups.len() as u64));
    card.text(t!("Made with"), told.text(6));
    let line = format!("{} · {}", tn!("{n} row", "{n} rows", n = rows), tn!("{n} column", "{n} columns", n = sizes.len()));
    Ok(About { line, cards: vec![card], tables: vec![table], ..About::default() })
}

fn kind(column: &Item) -> &'static str {
    if column.number(5).unwrap_or(0) > 0 {
        return t!("Group");
    }
    // What it stands for, else how it is stored.
    match (column.number(6), column.number(1)) {
        (Some(0 | 4 | 19), _) => t!("Text"),
        (Some(5), _) => t!("Decimal number"),
        (Some(6), _) => t!("Date"),
        (Some(7 | 8), _) => t!("Time of day"),
        (Some(9 | 10), _) | (_, Some(3)) => t!("Date and time"),
        (_, Some(0)) => t!("Yes or no"),
        (_, Some(1 | 2)) if column.get(10).and_then(|l| l.get(8)).is_some() => t!("Date and time"),
        (_, Some(1)) if column.get(10).and_then(|l| l.get(6)).is_some() => t!("Date"),
        (_, Some(1)) => t!("Whole number, 32-bit"),
        (_, Some(2)) => t!("Whole number, 64-bit"),
        (_, Some(4)) => t!("Number, 32-bit"),
        (_, Some(5)) => t!("Number, 64-bit"),
        _ => t!("Bytes"),
    }
}

fn packed(with: i64) -> &'static str {
    match with {
        0 => t!("Not packed"),
        1 => "Snappy",
        2 => "Gzip",
        3 => "LZO",
        4 => "Brotli",
        5 | 7 => "LZ4",
        6 => "Zstandard",
        _ => "",
    }
}
