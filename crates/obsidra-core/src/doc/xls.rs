//! Excel's old sheets (97 to 2003), and those of Excel 5 as far as they are alike.

use super::grid::{Across, Body, Cell, Columns, Formats, Grid, MOST_COLUMNS, MOST_ROWS, Range, Sheet, Style, Tell, Value, indexed, letters, needed};
use super::ole::{Ole, cut, f64_at, u16_at, u32_at};
use super::{Border, Look, Read, Rgb, Rise, Stand, Trouble, Under, number};
use crate::Cancel;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

struct Records<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Records<'a> {
    type Item = (usize, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        if self.at + 4 > self.bytes.len() {
            return None;
        }
        let (kind, len) = (u16_at(self.bytes, self.at), u16_at(self.bytes, self.at + 2));
        let data = cut(self.bytes, self.at + 4, len);
        self.at += 4 + len;
        Some((kind, data))
    }
}

/// A text with its length before it, one or two bytes a letter.
fn text(b: &[u8], wide_count: bool, page: &'static encoding_rs::Encoding, old: bool) -> String {
    let (count, at) = if wide_count { (u16_at(b, 0), 2) } else { (b.first().copied().unwrap_or(0) as usize, 1) };
    if old {
        return page.decode_without_bom_handling(cut(b, at, count)).0.into_owned();
    }
    let flags = b.get(at).copied().unwrap_or(0);
    let mut at = at + 1;
    if flags & 8 != 0 {
        at += 2;
    }
    if flags & 4 != 0 {
        at += 4;
    }
    letters_at(cut(b, at, count << (flags & 1)), flags & 1 != 0)
}

fn letters_at(b: &[u8], wide: bool) -> String {
    if wide { encoding_rs::UTF_16LE.decode_without_bom_handling(b).0.into_owned() } else { b.iter().map(|b| *b as char).collect() }
}

/// The texts cells share. They run on over several records, in the middle of a word too.
fn shared(parts: &[&[u8]]) -> Vec<String> {
    let mut out = vec![];
    let (mut part, mut at) = (0, 8);
    let total = parts.first().map_or(0, |p| u32_at(p, 4)) as usize;
    let take = |n: usize, part: &mut usize, at: &mut usize| -> Vec<u8> {
        let mut got = vec![];
        while got.len() < n && *part < parts.len() {
            let piece = cut(parts[*part], *at, n - got.len());
            got.extend_from_slice(piece);
            *at += piece.len();
            if *at >= parts[*part].len() && got.len() < n {
                (*part, *at) = (*part + 1, 0);
            }
        }
        got
    };
    while out.len() < total && part < parts.len() {
        if at >= parts[part].len() {
            (part, at) = (part + 1, 0);
            continue;
        }
        let head = take(3, &mut part, &mut at);
        if head.len() < 3 {
            break;
        }
        let (mut count, mut flags) = (u16_at(&head, 0), head[2]);
        let runs = if flags & 8 != 0 { u16_at(&take(2, &mut part, &mut at), 0) * 4 } else { 0 };
        let more = if flags & 4 != 0 { u32_at(&take(4, &mut part, &mut at), 0) as usize } else { 0 };
        let mut said = String::new();
        while count > 0 && part < parts.len() {
            let wide = flags & 1;
            let here = (parts[part].len().saturating_sub(at) >> wide).min(count);
            said += &letters_at(cut(parts[part], at, here << wide), wide != 0);
            at += here << wide;
            count -= here;
            if count > 0 {
                // The next record says again how wide its letters are.
                (part, at) = (part + 1, 1);
                flags = parts.get(part).and_then(|p| p.first()).copied().unwrap_or(0);
            }
        }
        take((runs + more).min(1 << 26), &mut part, &mut at);
        out.push(said);
    }
    out
}

fn rk(v: u32) -> f64 {
    let n = if v & 2 != 0 { ((v as i32) >> 2) as f64 } else { f64::from_bits(((v & !3) as u64) << 32) };
    if v & 1 != 0 { n / 100.0 } else { n }
}

fn wrong(code: u8) -> &'static str {
    match code { 0x00 => "#NULL!", 0x07 => "#DIV/0!", 0x0F => "#VALUE!", 0x17 => "#REF!", 0x1D => "#NAME?", 0x24 => "#NUM!", _ => "#N/A" }
}

pub fn read(path: &Path, stop: &Cancel, tell: &Tell) -> Read<()> {
    let ole = Ole::open(path)?;
    if ole.locked() {
        return Err(Trouble::Locked);
    }
    let bytes = ole.read("Workbook").or_else(|| ole.read("Book")).ok_or(Trouble::Damaged)?;
    drop(ole);
    let mut records = Records { bytes: &bytes, at: 0 };
    let (mut fonts, mut formats, mut looks, mut sheets, mut palette) = (vec![], HashMap::new(), vec![], vec![], vec![]);
    let mut parts: Vec<&[u8]> = vec![];
    let (mut in_shared, mut from_1904, mut first, mut old) = (false, false, 0, false);
    let mut page = encoding_rs::WINDOWS_1252;
    let mut begun = false;
    while let Some((kind, b)) = records.next() {
        if kind != 0x3C {
            in_shared = false;
        }
        match kind {
            0x0809 if !begun => {
                begun = true;
                old = u16_at(b, 0) < 0x0600;
            }
            0x0A => break,
            0x2F => return Err(Trouble::Locked),
            0x42 => page = match u16_at(b, 0) { 1250 => encoding_rs::WINDOWS_1250, 1251 => encoding_rs::WINDOWS_1251, 1253 => encoding_rs::WINDOWS_1253, 1254 => encoding_rs::WINDOWS_1254, 932 => encoding_rs::SHIFT_JIS, 936 => encoding_rs::GBK, 949 => encoding_rs::EUC_KR, 950 => encoding_rs::BIG5, _ => page },
            0x22 => from_1904 = u16_at(b, 0) == 1,
            0x3D => first = u16_at(b, 10),
            0x31 => {
                let flags = u16_at(b, 2);
                fonts.push(Look {
                    size: (u16_at(b, 0) as f32 / 20.0).clamp(1.0, 409.0),
                    italic: flags & 2 != 0,
                    strike: flags & 8 != 0,
                    bold: u16_at(b, 6) >= 600,
                    rise: match u16_at(b, 8) { 1 => Rise::Super, 2 => Rise::Sub, _ => Rise::None },
                    under: match b.get(10) { Some(1 | 0x21) => Under::Single, Some(2 | 0x22) => Under::Double, _ => Under::None },
                    font: text(cut(b, 14, b.len()), false, page, old).into(),
                    // Kept by number until the palette is known.
                    spacing: u16_at(b, 4) as f32,
                    ..Look::default()
                });
            }
            0x041E => _ = formats.insert(u16_at(b, 0), text(cut(b, 2, b.len()), !old, page, old)),
            0x92 => palette = (0..u16_at(b, 0).min(56)).filter_map(|i| Some([*b.get(2 + i * 4)?, *b.get(3 + i * 4)?, *b.get(4 + i * 4)?])).collect::<Vec<Rgb>>(),
            0xE0 => looks.push(b),
            0x85 => sheets.push((u32_at(b, 0) as usize, b.get(4).copied().unwrap_or(0) & 3 != 0, b.get(5).copied().unwrap_or(0), text(cut(b, 6, b.len()), false, page, old))),
            0xFC => {
                parts.push(b);
                in_shared = true;
            }
            0x3C if in_shared => parts.push(b),
            _ => {}
        }
    }
    if !begun {
        return Err(Trouble::Damaged);
    }
    let paint = |i: usize| if i >= 64 { None } else { indexed(i, &palette) };
    let fonts: Vec<Arc<Look>> = fonts.into_iter().map(|mut f| {
        f.colour = paint(std::mem::take(&mut f.spacing) as usize).filter(|c| *c != [0; 3]);
        Arc::new(f)
    }).collect();
    let mut kept = Formats::default();
    let styles = looks.iter().take(65_000).map(|b| {
        let font = u16_at(b, 0);
        let code = formats.get(&u16_at(b, 2)).map_or_else(|| number::built_in(u16_at(b, 2) as u32), String::as_str);
        let align = u16_at(b, 6);
        let mut out = Style {
            // The number four was never given out.
            look: fonts.get(if font > 4 { font - 1 } else { font }).cloned().unwrap_or_else(|| Style::default().look),
            format: kept.get(code),
            across: match align & 7 { 1 | 4 => Across::Left, 2 => Across::Centre, 3 => Across::Right, 5 | 7 => Across::Justify, 6 => Across::CentreOver, _ => Across::General },
            stand: match (align >> 4) & 7 { 0 => Stand::Top, 1 | 3 | 4 => Stand::Middle, _ => Stand::Bottom },
            wrap: align & 8 != 0,
            ..Style::default()
        };
        if old {
            return out;
        }
        let turn = (align >> 8) as i16;
        out.turn = if (91..=180).contains(&turn) { 90 - turn } else if turn == 255 { 255 } else { turn.min(90) };
        out.indent = b.get(8).copied().unwrap_or(0) & 15;
        let (kinds, c1, c2, c3) = (u16_at(b, 10), u16_at(b, 12), u32_at(b, 14) as usize, u16_at(b, 18));
        let side = |kind: usize, colour: usize| {
            let (width, kind) = match kind { 0 => return None, 1 => (0.75, Under::Single), 2 => (1.5, Under::Single), 5 => (2.25, Under::Single), 6 => (2.25, Under::Double), 7 => (0.4, Under::Dotted), 8 | 10 | 12 => (1.5, Under::Dotted), _ => (0.75, Under::Dotted) };
            Some(Border { width, kind, colour: paint(colour) })
        };
        out.borders = [side((kinds >> 8) & 15, c2 & 127), side((kinds >> 4) & 15, (c1 >> 7) & 127), side((kinds >> 12) & 15, (c2 >> 7) & 127), side(kinds & 15, c1 & 127)];
        let (front, back) = (paint(c3 & 127).unwrap_or([0; 3]), paint((c3 >> 7) & 127).unwrap_or([255; 3]));
        out.fill = match c2 >> 26 {
            0 => None,
            1 => paint(c3 & 127),
            n => {
                let part = match n { 2 => 0.5, 3 => 0.75, 4 => 0.25, 17 => 0.12, 18 => 0.06, _ => 0.3 };
                Some(std::array::from_fn(|i| (front[i] as f32 * part + back[i] as f32 * (1.0 - part)) as u8))
            }
        };
        out
    }).collect();
    let grid = Arc::new(Grid { file: path.into(), styles, from_1904, first, ..Grid::default() });
    grid.keep_all(&mut shared(&parts));
    let names: Vec<String> = sheets.iter().map(|s| s.3.clone()).collect();
    let mut all = vec![];
    for (at, hidden, kind, name) in sheets.into_iter().take(4000) {
        let sheet = Sheet::new(name, hidden || kind != 0);
        grid.add(sheet.clone());
        all.push((sheet, at));
    }
    if all.is_empty() {
        return Err(Trouble::Damaged);
    }
    (tell.ready)(grid.clone());
    let place = first.min(all.len() - 1);
    all.swap(0, place);
    for (sheet, at) in all {
        if stop.is_cancelled() {
            break;
        }
        if !one(&bytes, at, &sheet, &grid, page, old, &names) {
            grid.warn("This file is damaged. Its end is missing.");
        }
        sheet.change(|b| b.done = true);
        (tell.grown)();
    }
    Ok(())
}

/// Reads one sheet; false when it breaks off.
fn one(bytes: &[u8], at: usize, sheet: &Sheet, grid: &Grid, page: &'static encoding_rs::Encoding, old: bool, names: &[String]) -> bool {
    let mut body = Body { width: 48.0, height: 12.75, ..Body::default() };
    // Cells of numbers and of texts come in any order.
    let mut cells: BTreeMap<(u32, u32), (u16, Value)> = BTreeMap::new();
    let mut rows: BTreeMap<u32, (f32, bool)> = BTreeMap::new();
    let mut formulas: Vec<(u32, u32, u32)> = vec![];
    let mut sharing: HashMap<(u32, u32), &[u8]> = HashMap::new();
    let mut waiting: Vec<(u32, u32, &[u8])> = vec![];
    let mut last = (0, 0);
    let mut frozen = false;
    let (mut deep, mut ended) = (0, false);
    for (kind, b) in (Records { bytes, at }) {
        let here = (u16_at(b, 0) as u32, u16_at(b, 2) as u32);
        let style = u16_at(b, 4) as u16;
        match kind {
            0x0809 => deep += 1,
            0x0A => {
                deep -= 1;
                if deep <= 0 {
                    ended = true;
                    break;
                }
            }
            // A chart that lies in the sheet has records of its own.
            _ if deep > 1 => {}
            0x0208 => {
                let height = u16_at(b, 6);
                let flags = u16_at(b, 12);
                rows.insert(here.0, (if height & 0x8000 != 0 { 0.0 } else { (height & 0x7FFF) as f32 / 20.0 }, flags & 0x20 != 0));
            }
            0x0203 => _ = cells.insert(here, (style, Value::Number(f64_at(b, 6)))),
            0x027E => _ = cells.insert(here, (style, Value::Number(rk(u32_at(b, 6))))),
            0xBD => for i in 0..(b.len().saturating_sub(6)) / 6 {
                cells.insert((here.0, here.1 + i as u32), (u16_at(b, 4 + i * 6) as u16, Value::Number(rk(u32_at(b, 6 + i * 6)))));
            },
            0xBE => for i in 0..(b.len().saturating_sub(6)) / 2 {
                cells.insert((here.0, here.1 + i as u32), (u16_at(b, 4 + i * 2) as u16, Value::Empty));
            },
            0x0201 => _ = cells.insert(here, (style, Value::Empty)),
            0xFD => _ = cells.insert(here, (style, Value::Text(u32_at(b, 6)))),
            0x0204 | 0xD6 => _ = cells.insert(here, (style, Value::Text(grid.keep(&text(cut(b, 6, b.len()), true, page, old))))),
            0x0205 => {
                let v = b.get(6).copied().unwrap_or(0);
                cells.insert(here, (style, if b.get(7) == Some(&1) { Value::Wrong(grid.keep(wrong(v))) } else { Value::Truth(v != 0) }));
            }
            0x06 => {
                last = here;
                let r = cut(b, 6, 8);
                let value = if u16_at(r, 6) != 0xFFFF { Value::Number(f64_at(r, 0)) } else { match r[0] { 1 => Value::Truth(r[2] != 0), 2 => Value::Wrong(grid.keep(wrong(r[2]))), _ => Value::Empty } };
                cells.insert(here, (style, value));
                let code = cut(b, 22, u16_at(b, 20));
                if code.first() == Some(&1) {
                    waiting.push((here.0, here.1, code));
                } else if !old && let Some(f) = formula(code, here, names) {
                    formulas.push((here.0, here.1, grid.keep(&f)));
                }
            }
            0x04BC => _ = sharing.insert(last, cut(b, 10, u16_at(b, 8))),
            // The text that a formula made.
            0x0207 => if let Some(c) = cells.get_mut(&last) {
                c.1 = Value::Text(grid.keep(&text(b, true, page, old)));
            },
            0x7D => {
                let (first, last) = (here.0.min(255), here.1.min(255));
                if first <= last && body.columns.last().is_none_or(|c| c.last < first) {
                    body.columns.push(Columns { first, last, width: Some((u16_at(b, 4) as f32 / 256.0 * 7.0).round() * 0.75), hidden: u16_at(b, 8) & 1 != 0, style: u16_at(b, 6) as u16 });
                }
            }
            0x55 => body.width = (here.0 as f32 * 7.0 + 5.0) * 0.75,
            0x99 => body.width = (here.0 as f32 / 256.0 * 7.0).round() * 0.75,
            0x0225 => body.height = (u16_at(b, 2) as f32 / 20.0).clamp(1.0, 400.0),
            0xE5 => for i in 0..here.0 as usize {
                let r = cut(b, 2 + i * 8, 8);
                if r.len() == 8 {
                    let r = Range { top: u16_at(r, 0) as u32, bottom: u16_at(r, 2) as u32, left: u16_at(r, 4) as u32, right: u16_at(r, 6) as u32 };
                    if r.top <= r.bottom && r.left <= r.right && body.merged.len() < 500_000 {
                        body.merged.push(r);
                    }
                }
            },
            0x023E => {
                body.lines = here.0 & 2 != 0;
                frozen = here.0 & 8 != 0;
            }
            0x41 => if frozen {
                body.frozen = (here.1.min(1000), here.0.min(255));
            },
            _ => {}
        }
        if cells.len() > 12_000_000 {
            break;
        }
    }
    for (row, column, code) in waiting {
        let from = (u16_at(code, 1) as u32, u16_at(code, 3) as u32);
        if let Some(f) = sharing.get(&from).and_then(|c| formula(c, (row, column), names)) {
            formulas.push((row, column, grid.keep(&f)));
        }
    }
    formulas.sort_unstable();
    let mut cells = cells.into_iter().peekable();
    let mut rows = rows.into_iter().peekable();
    loop {
        let number = match (cells.peek().map(|c| c.0.0), rows.peek().map(|r| r.0)) { (Some(a), Some(b)) => a.min(b), (Some(a), None) | (None, Some(a)) => a, _ => break };
        let (height, hidden) = rows.next_if(|r| r.0 == number).map(|r| r.1).unwrap_or_default();
        body.row(number.min(MOST_ROWS - 1), height, hidden);
        while let Some(((_, column), (style, value))) = cells.next_if(|c| c.0.0 == number) {
            let value = match value { Value::Number(n) if !n.is_finite() => Value::Empty, v => v };
            body.cell(Cell::new(column.min(MOST_COLUMNS - 1), style, value));
        }
        if height == 0.0 {
            let need = needed(&body, body.rows.len() - 1, grid);
            if need > body.height + 2.0 && let Some(r) = body.rows.last_mut() {
                r.height = need;
            }
        }
    }
    for (r, c, f) in formulas {
        body.formula(r, c, f);
    }
    body.merged.sort_unstable_by_key(|m| (m.top, m.left));
    sheet.change(|b| *b = body);
    ended
}

const FUNCTIONS: &[(usize, &str)] = &[
    (0, "COUNT"), (1, "IF"), (2, "ISNA"), (3, "ISERROR"), (4, "SUM"), (5, "AVERAGE"), (6, "MIN"), (7, "MAX"), (8, "ROW"), (9, "COLUMN"), (10, "NA"), (11, "NPV"), (12, "STDEV"), (13, "DOLLAR"), (14, "FIXED"), (15, "SIN"), (16, "COS"), (17, "TAN"), (18, "ATAN"), (19, "PI"), (20, "SQRT"), (21, "EXP"),
    (22, "LN"), (23, "LOG10"), (24, "ABS"), (25, "INT"), (26, "SIGN"), (27, "ROUND"), (28, "LOOKUP"), (29, "INDEX"), (30, "REPT"), (31, "MID"), (32, "LEN"), (33, "VALUE"), (34, "TRUE"), (35, "FALSE"), (36, "AND"), (37, "OR"), (38, "NOT"), (39, "MOD"), (46, "VAR"), (48, "TEXT"), (56, "PV"), (57, "FV"),
    (58, "NPER"), (59, "PMT"), (60, "RATE"), (62, "IRR"), (63, "RAND"), (64, "MATCH"), (65, "DATE"), (66, "TIME"), (67, "DAY"), (68, "MONTH"), (69, "YEAR"), (70, "WEEKDAY"), (71, "HOUR"), (72, "MINUTE"), (73, "SECOND"), (74, "NOW"), (76, "ROWS"), (77, "COLUMNS"), (78, "OFFSET"), (82, "SEARCH"),
    (83, "TRANSPOSE"), (97, "ATAN2"), (98, "ASIN"), (99, "ACOS"), (100, "CHOOSE"), (101, "HLOOKUP"), (102, "VLOOKUP"), (105, "ISREF"), (109, "LOG"), (111, "CHAR"), (112, "LOWER"), (113, "UPPER"), (114, "PROPER"), (115, "LEFT"), (116, "RIGHT"), (117, "EXACT"), (118, "TRIM"), (119, "REPLACE"),
    (120, "SUBSTITUTE"), (121, "CODE"), (124, "FIND"), (126, "ISERR"), (127, "ISTEXT"), (128, "ISNUMBER"), (129, "ISBLANK"), (130, "T"), (131, "N"), (140, "DATEVALUE"), (141, "TIMEVALUE"), (148, "INDIRECT"), (162, "CLEAN"), (169, "COUNTA"), (183, "PRODUCT"), (184, "FACT"), (193, "STDEVP"), (194, "VARP"),
    (197, "TRUNC"), (198, "ISLOGICAL"), (212, "ROUNDUP"), (213, "ROUNDDOWN"), (216, "RANK"), (219, "ADDRESS"), (220, "DAYS360"), (221, "TODAY"), (227, "MEDIAN"), (228, "SUMPRODUCT"), (229, "SINH"), (230, "COSH"), (231, "TANH"), (269, "AVEDEV"), (276, "COMBIN"), (279, "EVEN"), (285, "FLOOR"), (288, "CEILING"),
    (298, "ODD"), (299, "PERMUT"), (321, "SUMSQ"), (325, "LARGE"), (326, "SMALL"), (327, "QUARTILE"), (328, "PERCENTILE"), (330, "MODE"), (336, "CONCATENATE"), (337, "POWER"), (342, "RADIANS"), (343, "DEGREES"), (344, "SUBTOTAL"), (345, "SUMIF"), (346, "COUNTIF"), (347, "COUNTBLANK"), (359, "HYPERLINK"),
];

/// How many values each function takes that does not say so itself.
fn taken(f: usize) -> usize {
    match f { 10 | 19 | 34 | 35 | 63 | 74 | 221 => 0, 27 | 30 | 39 | 48 | 97 | 117 | 212 | 213 | 276 | 285 | 288 | 299 | 325 | 326 | 327 | 328 | 337 | 346 => 2, 31 | 65 | 66 => 3, 119 => 4, _ => 1 }
}

/// Writes out a formula, which is kept as steps of a calculator. None where a step is not known.
fn formula(code: &[u8], at: (u32, u32), names: &[String]) -> Option<String> {
    let mut stack: Vec<String> = vec![];
    let mut i = 0;
    let place = |row: usize, column: usize, relative: bool| {
        let (fixed_row, fixed_column) = (column & 0x8000 == 0, column & 0x4000 == 0);
        let (mut r, mut c) = (row as u32, (column & 0xFF) as u32);
        if relative {
            // Counted from the cell that the formula is in.
            r = if fixed_row { r } else { at.0.wrapping_add(row as u16 as i16 as u32) & 0xFFFF };
            c = if fixed_column { c } else { at.1.wrapping_add((column & 0xFF) as u8 as i8 as u32) & 0xFF };
        }
        format!("{}{}{}{}", if fixed_column { "$" } else { "" }, letters(c), if fixed_row { "$" } else { "" }, r + 1)
    };
    while i < code.len() {
        let kind = code[i];
        i += 1;
        // The same steps come in three classes.
        let base = if kind >= 0x60 { kind - 0x40 } else if kind >= 0x40 { kind - 0x20 } else { kind };
        let rest = cut(code, i, code.len());
        match base {
            0x03..=0x11 => {
                let (b, a) = (stack.pop()?, stack.pop()?);
                let sign = ["+", "-", "*", "/", "^", "&", "<", "<=", "=", ">=", ">", "<>", " ", ",", ":"][base as usize - 3];
                stack.push(format!("{a}{sign}{b}"));
            }
            0x12 => {}
            0x13 => stack.last_mut()?.insert(0, '-'),
            0x14 => stack.last_mut()?.push('%'),
            0x15 => {
                let a = stack.pop()?;
                stack.push(format!("({a})"));
            }
            0x16 => stack.push(String::new()),
            0x17 => {
                let (count, wide) = (*rest.first()? as usize, rest.get(1)? & 1);
                stack.push(format!("\"{}\"", letters_at(cut(rest, 2, count << wide), wide != 0).replace('"', "\"\"")));
                i += 2 + (count << wide);
            }
            0x19 => {
                let flags = *rest.first()?;
                let n = u16_at(rest, 1);
                i += 3;
                if flags & 4 != 0 {
                    i += (n + 1) * 2;
                }
                if flags & 0x10 != 0 {
                    let a = stack.pop()?;
                    stack.push(format!("SUM({a})"));
                }
            }
            0x1C => {
                stack.push(wrong(*rest.first()?).into());
                i += 1;
            }
            0x1D => {
                stack.push(if *rest.first()? != 0 { "TRUE" } else { "FALSE" }.into());
                i += 1;
            }
            0x1E => {
                stack.push(u16_at(rest, 0).to_string());
                i += 2;
            }
            0x1F => {
                stack.push(number::general(f64_at(rest, 0)));
                i += 8;
            }
            0x21 | 0x22 => {
                let (count, f) = if base == 0x22 { (*rest.first()? as usize & 0x7F, u16_at(rest, 1) & 0x7FFF) } else { (taken(u16_at(rest, 0)), u16_at(rest, 0)) };
                i += if base == 0x22 { 3 } else { 2 };
                let from = stack.len().checked_sub(count)?;
                let values = stack.split_off(from).join(",");
                let name = FUNCTIONS.iter().find(|n| n.0 == f)?.1;
                stack.push(format!("{name}({values})"));
            }
            0x24 | 0x2C => {
                stack.push(place(u16_at(rest, 0), u16_at(rest, 2), base == 0x2C));
                i += 4;
            }
            0x25 | 0x2D => {
                stack.push(format!("{}:{}", place(u16_at(rest, 0), u16_at(rest, 4), base == 0x2D), place(u16_at(rest, 2), u16_at(rest, 6), base == 0x2D)));
                i += 8;
            }
            0x3A if names.len() == 1 => {
                stack.push(format!("{}!{}", names[0], place(u16_at(rest, 2), u16_at(rest, 4), false)));
                i += 6;
            }
            _ => return None,
        }
        if stack.len() > 1000 || stack.last().is_some_and(|s| s.len() > 20_000) {
            return None;
        }
    }
    if stack.len() == 1 { stack.pop() } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_formulas() {
        assert_eq!((rk(0x3FF0_0000), rk((123 << 2) | 2), rk((12345 << 2) | 3)), (1.0, 123.0, 123.45));
        // SUM(A1:B$2)*2
        let code = [0x25, 0, 0, 1, 0, 0x00, 0xC0, 0x01, 0x40, 0x22, 1, 4, 0, 0x1E, 2, 0, 0x05];
        assert_eq!(formula(&code, (0, 0), &[]).as_deref(), Some("SUM(A1:B$2)*2"));
        // One row up, one column to the left.
        assert_eq!(formula(&[0x2C, 0xFF, 0xFF, 0xFF, 0xC0], (4, 2), &[]).as_deref(), Some("B4"));
        assert_eq!(formula(&[3], (0, 0), &[]), None);
    }

    #[test]
    fn shared_texts_over_two_records() {
        let a = [&[2, 0, 0, 0, 2, 0, 0, 0, 4, 0, 0][..], b"ab"].concat();
        let b = [&[1][..], b"c\0d\0", &[1, 0, 0], b"x"].concat();
        assert_eq!(shared(&[&a, &b]), ["abcd", "x"]);
    }
}
