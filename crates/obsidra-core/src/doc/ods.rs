//! OpenDocument's sheets.

use crate::t;
use super::grid::{Across, Body, Cell, Columns, Drawn, Formats, Grid, MOST_COLUMNS, MOST_ROWS, Over, Range, Sheet, Style, Tell, Value, needed};
use super::markup::{Markup, Node, Token};
use super::odf::{self, Odf, Styles, borders, length};
use super::pack::Pack;
use super::{Doc, Look, Looks, Read, Stand, Trouble};
use crate::Cancel;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const PART: u64 = 6 << 30;
const BATCH: usize = 2000;

pub fn read(path: &Path, stop: &Cancel, tell: &Tell) -> Read<()> {
    let mut styles = Styles::default();
    if super::ending(path) == "fods" {
        let file = std::fs::File::open(path).map_err(|_| Trouble::Missing)?;
        return whole(path, Markup::new(std::io::BufReader::new(file)), styles, HashMap::new(), stop, tell).map(|_| ());
    }
    let mut pack = Pack::open(path)?;
    if odf::locked(&mut pack) {
        return Err(Trouble::Locked);
    }
    if let Some(tree) = pack.tree("styles.xml") {
        tree.kids.into_iter().for_each(|k| styles.take(k, true));
    }
    let settings = pack.tree("settings.xml").map(|t| views(&t)).unwrap_or_default();
    let stream = pack.stream("content.xml", PART).ok_or(Trouble::Damaged)?;
    let (styles, over) = whole(path, Markup::new(stream), styles, settings, stop, tell)?;
    // Pictures and charts come last: the file can't be read in two places at once.
    let mut doc = Doc::default();
    let mut looks = Looks::default();
    let mut placed: Vec<(Arc<Sheet>, Vec<Drawn>)> = vec![];
    let mut odf = Odf::new(&mut doc, &mut looks, styles, Some(&mut pack));
    odf.base = odf.plain("graphic");
    for (sheet, drawn) in over {
        let all = drawn.into_iter().filter_map(|(at, node)| {
            let mut shape = odf.shape(&node)?;
            let from = match at { Some((row, column)) => (column, row, shape.x, shape.y), None => (0, 0, shape.x, shape.y) };
            (shape.x, shape.y) = (0.0, 0.0);
            Some(Drawn { from, to: None, shape: Arc::new(shape) })
        }).collect();
        placed.push((sheet, all));
    }
    let doc = Arc::new(doc.finish(path));
    for (sheet, all) in placed {
        sheet.change(|b| b.over = Some(Arc::new(Over { doc: doc.clone(), all })));
        (tell.grown)();
    }
    Ok(())
}

/// Frozen rows and columns and hidden lines, by the name of the sheet.
fn views(tree: &Node) -> HashMap<String, ((u32, u32), bool)> {
    let mut out = HashMap::new();
    fn walk<'n>(node: &'n Node, found: &mut Vec<&'n Node>) {
        for k in &node.kids {
            if &*k.name == "config-item-map-named" && k.attr("name") == Some("Tables") {
                found.extend(k.each("config-item-map-entry"));
            } else {
                walk(k, found);
            }
        }
    }
    let mut tables = vec![];
    walk(tree, &mut tables);
    for t in tables {
        let get = |name: &str| t.each("config-item").find(|i| i.attr("name") == Some(name)).map(|i| i.all_text());
        let split = |mode: &str, at: &str| if get(mode).as_deref() == Some("2") { get(at).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0).min(1000) } else { 0 };
        out.insert(t.attr("name").unwrap_or_default().to_owned(), ((split("VerticalSplitMode", "VerticalSplitPosition"), split("HorizontalSplitMode", "HorizontalSplitPosition")), get("ShowGrid").as_deref() != Some("false")));
    }
    out
}

/// All cell styles, and their numbers by name.
fn cell_styles(styles: &Styles) -> (Vec<Style>, HashMap<String, u16>) {
    let mut formats = Formats::default();
    let mut names = HashMap::new();
    let mut out = vec![];
    let mut look = Look { font: "Liberation Sans".into(), size: 10.0, ..Look::default() };
    if let Some(t) = styles.defaults.get("table-cell").and_then(|d| d.kid("text-properties")) {
        styles.letters(&mut look, t);
    }
    let plain = Style { look: Arc::new(look), ..Style::default() };
    for name in std::iter::once("Default".to_owned()).chain(styles.names("table-cell").into_iter().filter(|n| n != "Default")).take(65_000) {
        let mut chain = styles.chain(false, "table-cell", Some(&name));
        // All go back to "Default", said or not.
        if chain.first().is_none_or(|s| s.attr("style:name") != Some("Default")) {
            chain.splice(0..0, styles.one(false, "table-cell", "Default").cloned());
        }
        let mut one = plain.clone();
        let mut look = (*one.look).clone();
        for s in &chain {
            if let Some(t) = s.kid("text-properties") {
                styles.letters(&mut look, t);
            }
            if let Some(p) = s.kid("table-cell-properties") {
                if p.attr("fo:background-color").is_some() {
                    one.fill = odf::rgb_of(p, "fo:background-color");
                }
                one.borders = borders(p, one.borders);
                one.wrap = p.attr("fo:wrap-option").map_or(one.wrap, |w| w == "wrap");
                one.stand = match p.attr("vertical-align") { Some("top") => Stand::Top, Some("middle") => Stand::Middle, Some(_) => Stand::Bottom, None => one.stand };
                if let Some(a) = p.attr("rotation-angle").and_then(|a| a.trim_end_matches("deg").parse::<f32>().ok()).filter(|a| a.is_finite()) {
                    let a = a.rem_euclid(360.0) as i16;
                    one.turn = if a > 180 { (a - 360).max(-90) } else { a.min(90) };
                }
                if p.attr("direction") == Some("ttb") {
                    one.turn = 255;
                }
            }
            if let Some(p) = s.kid("paragraph-properties") {
                one.across = match p.attr("fo:text-align") { Some("center") => Across::Centre, Some("end" | "right") => Across::Right, Some("justify") => Across::Justify, Some(_) => Across::Left, None => one.across };
                one.indent = p.attr("fo:margin-left").and_then(length).map_or(one.indent, |m| (m / 9.0).round().clamp(0.0, 60.0) as u8);
            }
            if let Some(f) = s.attr("data-style-name").and_then(|n| ["number-style", "currency-style", "percentage-style", "date-style", "time-style", "text-style", "boolean-style"].iter().find_map(|k| styles.other(k, n))) {
                one.format = formats.get(&odf::format_code(f, styles, 0));
            }
        }
        one.look = Arc::new(look);
        names.insert(name, out.len() as u16);
        out.push(one);
    }
    (out, names)
}

type Shapes = Vec<(Arc<Sheet>, Vec<(Option<(u32, u32)>, Node)>)>;

fn whole(path: &Path, mut markup: Markup, mut styles: Styles, views: HashMap<String, ((u32, u32), bool)>, stop: &Cancel, tell: &Tell) -> Read<(Styles, Shapes)> {
    if !odf::before_body(&mut markup, &mut styles) {
        return Err(Trouble::Damaged);
    }
    let (looks, names) = cell_styles(&styles);
    let grid = Arc::new(Grid { file: path.into(), styles: looks, ..Grid::default() });
    let mut over: Shapes = vec![];
    let (mut told, mut ended) = (false, false);
    while let Some(token) = markup.next() {
        match token {
            Token::Open(t) if &*t.name == "table" => {
                let name = t.attr("table:name").unwrap_or_default().into_owned();
                let hidden = styles.chain(false, "table", t.attr("style-name").as_deref()).iter().rev().find_map(|s| s.kid("table-properties")?.attr("table:display").map(|d| d == "false")).unwrap_or(false);
                let sheet = Sheet::new(name.clone(), hidden);
                let row_height = styles.defaults.get("table-row").and_then(|d| odf::len(d.kid("table-row-properties")?, "row-height")).unwrap_or(12.8);
                sheet.change(|b| {
                    (b.width, b.height) = (64.0, row_height);
                    if let Some((frozen, lines)) = views.get(&name) {
                        (b.frozen, b.lines) = (*frozen, *lines);
                    }
                });
                if grid.sheets().len() >= 4000 {
                    break;
                }
                grid.add(sheet.clone());
                if !std::mem::replace(&mut told, true) {
                    (tell.ready)(grid.clone());
                }
                if t.empty {
                    continue;
                }
                let shapes = one(&mut markup, &sheet, &grid, &styles, &names, stop, tell);
                if !shapes.is_empty() {
                    over.push((sheet.clone(), shapes));
                }
                sheet.change(|b| b.done = true);
                (tell.grown)();
                if stop.is_cancelled() {
                    return Ok((styles, vec![]));
                }
            }
            Token::Open(t) if !t.empty && matches!(&*t.name, "tracked-changes" | "named-expressions" | "database-ranges" | "content-validations" | "data-pilot-tables") => {
                let first = Node::of(&t);
                markup.tree(first, false);
            }
            Token::Close(name) if &*name == "body" => ended = true,
            _ => {}
        }
    }
    if !told {
        return Err(Trouble::Damaged);
    }
    if !ended {
        grid.warn(t!("This file is damaged. Its end is missing."));
    }
    Ok((styles, over))
}

/// Reads one sheet up to its end.
fn one(markup: &mut Markup, sheet: &Sheet, grid: &Grid, styles: &Styles, names: &HashMap<String, u16>, stop: &Cancel, tell: &Tell) -> Vec<(Option<(u32, u32)>, Node)> {
    let mut shapes = vec![];
    let mut body = Body::default();
    let (mut height, mut width) = (0.0, 64.0);
    sheet.change(|b| (height, width) = (b.height, b.width));
    (body.height, body.width) = (height, width);
    // Heights and widths by the name of their style.
    let size = |family: &str, kind: &str, what: &str, name: Option<&str>| styles.chain(false, family, name).iter().rev().find_map(|s| odf::len(s.kid(kind)?, what));
    let mut known: HashMap<String, (Option<f32>, bool)> = HashMap::new();
    let mut columns: Vec<Columns> = vec![];
    let mut next_column = 0u32;
    let (mut row, mut last_filled) = (0u32, 0u32);
    // The row that is being read.
    let (mut height_now, mut hidden, mut again, mut fixed) = (0f32, false, 1u32, false);
    let mut usual = 0u16;
    let mut cells: Vec<(Cell, Option<String>)> = vec![];
    let mut column = 0u32;
    // The cell that is being read.
    let mut cell: Option<(u16, u32, Value, bool, Option<String>)> = None;
    let mut words = String::new();
    let mut paras = 0;
    let mut in_p = false;
    let mut deep = 0;
    let style_of = |name: Option<&str>| name.and_then(|n| names.get(n)).copied();
    while let Some(token) = markup.next() {
        match token {
            Token::Open(t) => match &*t.name {
                "table-column" => {
                    let n = t.attr("number-columns-repeated").and_then(|n| n.parse::<u32>().ok()).unwrap_or(1).clamp(1, MOST_COLUMNS);
                    let first = next_column;
                    next_column = (first + n).min(MOST_COLUMNS);
                    if first < next_column {
                        columns.push(Columns { first, last: next_column - 1, width: size("table-column", "table-column-properties", "column-width", t.attr("style-name").as_deref()), hidden: t.attr("visibility").is_some_and(|v| v != "visible"), style: style_of(t.attr("default-cell-style-name").as_deref()).unwrap_or(0) });
                    }
                }
                "table-row" => {
                    if !columns.is_empty() {
                        body.columns = columns.clone();
                        let columns = std::mem::take(&mut columns);
                        sheet.change(|b| b.columns = columns);
                    }
                    let name = t.attr("style-name").unwrap_or_default().into_owned();
                    let (h, auto) = *known.entry(name).or_insert_with_key(|name| {
                        let auto = styles.chain(false, "table-row", Some(name)).iter().rev().find_map(|s| s.kid("table-row-properties")?.attr("use-optimal-row-height").map(|v| v == "true")).unwrap_or(true);
                        (size("table-row", "table-row-properties", "row-height", Some(name)), auto)
                    });
                    (height_now, fixed) = (h.unwrap_or(0.0), h.is_some() || !auto);
                    hidden = t.attr("visibility").is_some_and(|v| v != "visible");
                    again = t.attr("number-rows-repeated").and_then(|n| n.parse::<u32>().ok()).unwrap_or(1).clamp(1, MOST_ROWS);
                    usual = style_of(t.attr("default-cell-style-name").as_deref()).unwrap_or(0);
                    cells.clear();
                    column = 0;
                }
                name @ ("table-cell" | "covered-table-cell") => {
                    let covered = name == "covered-table-cell";
                    let style = style_of(t.attr("style-name").as_deref()).unwrap_or_else(|| if usual != 0 { usual } else { body.column(column).map_or(0, |c| c.style) });
                    let number = |name: &str| t.attr(name).and_then(|v| v.trim().parse::<f64>().ok()).filter(|n| n.is_finite());
                    let n = t.attr("number-columns-repeated").and_then(|n| n.parse::<u32>().ok()).unwrap_or(1).clamp(1, MOST_COLUMNS);
                    let value = match t.attr("office:value-type").as_deref() {
                        Some("float" | "percentage" | "currency") => number("office:value").map_or(Value::Empty, Value::Number),
                        Some("date") => odf::moment(t.attr("date-value").as_deref(), None).map_or(Value::Empty, Value::Number),
                        Some("time") => odf::moment(None, t.attr("time-value").as_deref()).map_or(Value::Empty, Value::Number),
                        Some("boolean") => Value::Truth(t.attr("boolean-value").as_deref() == Some("true")),
                        _ => Value::Empty,
                    };
                    let (wide, tall) = (t.attr("number-columns-spanned").and_then(|n| n.parse::<u32>().ok()).unwrap_or(1).clamp(1, MOST_COLUMNS), t.attr("number-rows-spanned").and_then(|n| n.parse::<u32>().ok()).unwrap_or(1).clamp(1, MOST_ROWS));
                    if (wide > 1 || tall > 1) && !covered {
                        let r = Range { top: row, left: column, bottom: (row + tall - 1).min(MOST_ROWS - 1), right: (column + wide - 1).min(MOST_COLUMNS - 1) };
                        sheet.change(|b| if b.merged.len() < 500_000 { b.merged.push(r) });
                    }
                    let formula = t.attr("table:formula").map(|f| plain_formula(&f));
                    // Text in cells that are covered is not shown.
                    let text = t.attr("office:value-type").as_deref() == Some("string") && !covered;
                    let empty = t.empty;
                    words.clear();
                    paras = 0;
                    cell = Some((style, n, value, text, formula));
                    if empty {
                        put(&mut cell, &mut words, &mut cells, &mut column, grid);
                    }
                }
                "p" if cell.is_some() && deep == 0 => {
                    if paras > 0 {
                        words.push('\n');
                    }
                    paras += 1;
                    in_p = !t.empty;
                }
                "s" if in_p => (0..t.attr("text:c").and_then(|c| c.parse::<usize>().ok()).unwrap_or(1).min(2000)).for_each(|_| words.push(' ')),
                "tab" if in_p => words.push('\t'),
                "line-break" if in_p => words.push('\n'),
                // A note on a cell, and pictures that hang on one.
                "annotation" | "frame" | "custom-shape" | "g" | "rect" | "line" | "ellipse" | "path" | "polygon" | "polyline" | "connector" => {
                    let (node, empty) = (Node::of(&t), t.empty);
                    let node = markup.tree(node, empty);
                    if &*node.name != "annotation" && shapes.len() < 5000 {
                        shapes.push((cell.as_ref().map(|_| (row, column)), node));
                    }
                }
                "table" if !t.empty => deep += 1,
                _ => {}
            },
            Token::Text(t) => if in_p {
                words.push_str(&t);
            },
            Token::Close(name) => match &*name {
                "p" => in_p = false,
                "table-cell" | "covered-table-cell" => put(&mut cell, &mut words, &mut cells, &mut column, grid),
                "table-row" => {
                    let filled = cells.iter().any(|c| c.0.value() != Value::Empty);
                    if filled {
                        last_filled = row + again;
                    }
                    // The empty rest of a sheet is written as one row, a million times, and often its very last row alone.
                    let most = if filled { 1 << 20 } else if again > 1000 || row > last_filled + 1000 { 0 } else { again };
                    let told = !cells.is_empty() || hidden || fixed;
                    for i in 0..again.min(most) {
                        if !told || !body.row(row + i, if fixed { height_now } else { 0.0 }, hidden) {
                            break;
                        }
                        for (c, f) in &cells {
                            body.cell(*c);
                            if let Some(f) = f {
                                let at = grid.keep(f);
                                body.formula(row + i, c.column(), at);
                            }
                        }
                        if !fixed {
                            let need = needed(&body, body.rows.len() - 1, grid);
                            if need > height + 0.1 && let Some(r) = body.rows.last_mut() {
                                r.height = need;
                            }
                        }
                        if body.rows.len() >= BATCH {
                            sheet.change(|b| b.append(&mut body));
                            (tell.grown)();
                            if stop.is_cancelled() {
                                return vec![];
                            }
                        }
                    }
                    row = row.saturating_add(again).min(MOST_ROWS);
                }
                "table" if deep > 0 => deep -= 1,
                "table" => break,
                _ => {}
            },
        }
    }
    sheet.change(|b| {
        b.append(&mut body);
        b.merged.sort_unstable_by_key(|m| (m.top, m.left));
    });
    shapes
}

type Reading = Option<(u16, u32, Value, bool, Option<String>)>;

/// Puts the cell that was read into its row, as often as it is there.
fn put(cell: &mut Reading, words: &mut String, cells: &mut Vec<(Cell, Option<String>)>, column: &mut u32, grid: &Grid) {
    let Some((style, again, mut value, text, formula)) = cell.take() else { return };
    if value == Value::Empty && (text || !words.is_empty()) && !words.is_empty() {
        value = if words.starts_with('#') && formula.is_some() { Value::Wrong(grid.keep(words)) } else { Value::Text(grid.keep(words)) };
    }
    words.clear();
    let plain = value == Value::Empty && formula.is_none();
    if !(plain && (style == 0 || again > 1000)) {
        for i in 0..again.min(MOST_COLUMNS.saturating_sub(*column)) {
            cells.push((Cell::new(*column + i, style, value), formula.clone()));
        }
    }
    *column = column.saturating_add(again).min(MOST_COLUMNS);
}

/// "of:=SUM([.A1:.B2];[Other.C3])" as people write it.
fn plain_formula(text: &str) -> String {
    let text = text.split_once(":=").filter(|(p, _)| p.len() < 8 && p.bytes().all(|b| b.is_ascii_alphanumeric())).map_or(text, |(_, f)| f).trim_start_matches('=');
    let mut out = String::with_capacity(text.len());
    let (mut quoted, mut inside, mut last) = (false, false, ' ');
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                out.push(c);
            }
            '[' if !quoted => inside = true,
            ']' if !quoted => inside = false,
            // The point between sheet and cell; none before cells of the same sheet.
            '.' if inside => if !matches!(last, '[' | ':') { out.push('!') },
            c => out.push(c),
        }
        last = c;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_and_formats() {
        assert_eq!(plain_formula("of:=SUM([.A1:.B2];[Other.C3])*1.5&\"a.b[\""), "SUM(A1:B2;Other!C3)*1.5&\"a.b[\"");
        let read = |xml: &str| {
            let mut styles = Styles::default();
            styles.take(Markup::new(xml.as_bytes()).root(), false);
            styles
        };
        let s = read(r##"<office:styles><number:number-style style:name="N1P0"><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/><number:text> </number:text></number:number-style><number:number-style style:name="N1"><style:text-properties fo:color="#ff0000"/><number:text>-</number:text><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/><style:map style:condition="value()&gt;=0" style:apply-style-name="N1P0"/></number:number-style></office:styles>"##);
        let code = odf::format_code(s.other("number-style", "N1").unwrap(), &s, 0);
        assert_eq!(code, "[>=0]#,##0.00\" \";[Red]\"-\"#,##0.00");
        assert_eq!(super::super::number::Format::new(&code).write(-1234.5, false).text, "-1,234.50");
        assert_eq!(odf::moment(None, Some("PT36H30M00S")), Some(36.5 / 24.0));
    }
}
