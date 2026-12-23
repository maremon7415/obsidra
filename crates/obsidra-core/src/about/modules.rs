//! Modules of WebAssembly and compiled files of Python.

use super::*;

/// Numbers of WebAssembly take 7 bits from each byte.
fn number(from: &mut &[u8]) -> Option<u64> {
    let mut n = 0;
    for i in 0..10 {
        let (&b, rest) = from.split_first()?;
        *from = rest;
        n |= u64::from(b & 127) << (7 * i).min(63);
        if b & 128 == 0 {
            return Some(n);
        }
    }
    None
}

fn take<'a>(from: &mut &'a [u8], len: u64) -> Option<&'a [u8]> {
    let part = from.get(..usize::try_from(len).ok()?)?;
    *from = &from[part.len()..];
    Some(part)
}

fn name(from: &mut &[u8]) -> Option<String> {
    let len = number(from)?;
    take(from, len).map(|n| String::from_utf8_lossy(n).into_owned())
}

pub fn wasm(source: &Source) -> Read<About> {
    let head = source.at(0, 8);
    let version = head.get(4..6).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
    // Components have another layer number, and parts of their own kind.
    let component = head.get(6).is_some_and(|l| *l != 0);
    let mut card = Card::new("");
    card.text(t!("Version"), version.to_string());
    let kind = |n| match n {
        0 => t!("Function"),
        1 => t!("Table"),
        2 => t!("Memory"),
        3 => t!("Variable"),
        _ => "",
    };
    let (mut brings, mut needs, mut parts) = (Table::new(t!("Exports"), &[t!("Name"), t!("Kind")], 0), Table::new(t!("Imports"), &[t!("From"), t!("Name"), t!("Kind")], 1), Table::new(t!("Sections"), &[t!("Name"), t!("Size")], 0));
    let mut at = 8;
    while at < source.len && !component {
        let head = source.at(at, 11);
        let mut rest = &head[1.min(head.len())..];
        let (Some(id), Some(size)) = (head.first(), number(&mut rest)) else { break };
        let start = at + (head.len() - rest.len()) as u64;
        let body = source.at(start, size.min(LARGEST_SMALL));
        let mut rest = &body[..];
        let title = match id {
            0 => name(&mut rest).unwrap_or_default(),
            1 => t!("Kinds of functions").into(),
            2 => t!("Imports").into(),
            3 => t!("Functions").into(),
            4 => t!("Tables").into(),
            5 => t!("Memory").into(),
            6 => t!("Variables").into(),
            7 => t!("Exports").into(),
            8 => t!("What runs at the start").into(),
            10 => t!("The code").into(),
            11 => t!("Data").into(),
            n => n.to_string(),
        };
        parts.add(vec![Value::Text(title), Value::Size(size)]);
        let count = if matches!(id, 2 | 3 | 7) { number(&mut rest).unwrap_or(0) } else { 0 };
        match id {
            3 => card.add(t!("Functions"), Value::Number(count)),
            2 => _ = (0..count).try_for_each(|_| {
                let (from, name, what) = (name(&mut rest)?, name(&mut rest)?, *take(&mut rest, 1)?.first()?);
                // Behind it stands its type, which each kind writes in its own way.
                match what {
                    0 => _ = number(&mut rest)?,
                    1 | 2 => {
                        if what == 1 { take(&mut rest, 1)?; }
                        let limits = number(&mut rest)?;
                        number(&mut rest)?;
                        if limits & 1 != 0 { number(&mut rest)?; }
                    }
                    3 => _ = take(&mut rest, 2)?,
                    _ => return None,
                }
                needs.add(vec![Value::Code(from), Value::Code(name), Value::Text(kind(what).into())]).then_some(())
            }),
            7 => _ = (0..count).try_for_each(|_| {
                let (name, what) = (name(&mut rest)?, *take(&mut rest, 1)?.first()?);
                number(&mut rest)?;
                brings.add(vec![Value::Code(name), Value::Text(kind(what).into())]).then_some(())
            }),
            _ => {}
        }
        at = start.saturating_add(size);
    }
    let mut tables = vec![brings, needs, parts];
    tables.retain(|t| !t.rows.is_empty());
    Ok(About { line: if component { t!("Component of WebAssembly").into() } else { t!("Module of WebAssembly").into() }, cards: vec![card], tables, ..About::default() })
}

pub fn pyc(source: &Source) -> Read<About> {
    let head = source.at(0, 16);
    if head.len() < 16 || head[2..4] != *b"\r\n" {
        return Err(Trouble::Damaged);
    }
    let four = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().expect("is long enough"));
    let magic = u16::from_le_bytes([head[0], head[1]]);
    // Each version counts on from the one before; these are the first of each.
    let versions = [(3390, "3.7"), (3400, "3.8"), (3420, "3.9"), (3430, "3.10"), (3450, "3.11"), (3500, "3.12"), (3550, "3.13"), (3600, "3.14"), (3650, "3.15"), (3700, "")];
    let version = versions.windows(2).find(|w| (w[0].0..w[1].0).contains(&magic)).map_or("", |w| w[0].1);
    let mut card = Card::new("");
    card.text(t!("Version"), if version.is_empty() { format!("Python ({magic})") } else { format!("Python {version}") });
    if four(4) & 1 == 0 {
        card.add(t!("Source changed"), Value::Time(four(8).into()));
        card.add(t!("Size of the source"), Value::Size(four(12).into()));
    } else {
        card.add(t!("Checksum of the source"), Value::Code(head[8..].iter().map(|b| format!("{b:02x}")).collect()));
    }
    Ok(About { line: t!("Compiled Python").into(), cards: vec![card], ..About::default() })
}
