//! Excel's sheets.

use crate::t;
use super::grid::{Across, Body, Cell, Columns, Drawn, Dressed, Formats, Grid, MOST_COLUMNS, Over, Sheet, Style, Tell, Value, needed, place, range, shift, sheet_colour};
use super::markup::{Markup, Node, Token};
use super::pack::{Links, Pack};
use super::shape::Shape;
use super::{Border, Doc, Look, Looks, Read, Rgb, Rise, Stand, Theme, Trouble, Under, dml, number, pptx};
use crate::Cancel;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// The most of one sheet that is read, unpacked.
const PART: u64 = 6 << 30;
/// Rows between two looks at what is new.
const BATCH: usize = 2000;

fn yes(node: &Node, name: &str) -> bool {
    matches!(node.attr(name), Some("1" | "true"))
}

/// Characters to points: seven pixels each, and five around them.
fn wide(characters: f32) -> f32 {
    ((characters * 7.0 + 5.0).trunc() * 0.75).clamp(0.0, 2000.0)
}

fn styles(tree: &Node, theme: &Theme) -> Vec<Style> {
    let own: Vec<Rgb> = tree.at(&["colors", "indexedColors"]).iter().flat_map(|c| c.each("rgbColor")).filter_map(|c| dml::hex(c.attr("rgb")?)).skip(8).collect();
    let codes: HashMap<i64, &str> = tree.kid("numFmts").iter().flat_map(|n| n.each("numFmt")).filter_map(|n| Some((n.int("numFmtId")?, n.attr("formatCode")?))).collect();
    let list = |name: &str, one: &str| -> Vec<&Node> { tree.kid(name).map(|l| l.kids.iter().filter(|k| *k.name == *one).collect()).unwrap_or_default() };
    let fonts: Vec<Arc<Look>> = list("fonts", "font").iter().map(|f| {
        let on = |name: &str| f.kid(name).is_some_and(|k| !matches!(k.attr("val"), Some("0" | "false")));
        let under = match f.kid("u").map(|u| u.attr("val").unwrap_or("single")) { None | Some("none") => Under::None, Some(u) if u.starts_with("double") => Under::Double, _ => Under::Single };
        Arc::new(Look {
            font: f.val("name").unwrap_or("Calibri").into(),
            size: f.kid("sz").and_then(|s| s.num("val")).unwrap_or(11.0).clamp(1.0, 409.0),
            bold: on("b"),
            italic: on("i"),
            under,
            strike: on("strike"),
            colour: f.kid("color").and_then(|c| sheet_colour(c, theme, &own)),
            rise: match f.val("vertAlign") { Some("superscript") => Rise::Super, Some("subscript") => Rise::Sub, _ => Rise::None },
            ..Look::default()
        })
    }).collect();
    let fills: Vec<Option<Rgb>> = list("fills", "fill").iter().map(|f| {
        if let Some(g) = f.kid("gradientFill") {
            return g.each("stop").next().and_then(|s| sheet_colour(s.kid("color")?, theme, &own));
        }
        let p = f.kid("patternFill")?;
        let colour = |name: &str| p.kid(name).and_then(|c| sheet_colour(c, theme, &own));
        match p.attr("patternType") {
            None | Some("none") => None,
            Some("solid") => colour("fgColor"),
            // Dots and stripes: their mixture.
            Some(kind) => {
                let part = match kind { "darkGray" | "darkGrid" | "darkTrellis" => 0.7, "mediumGray" => 0.5, "lightGray" | "darkUp" | "darkDown" | "darkHorizontal" | "darkVertical" => 0.3, _ => 0.12 };
                let (a, b) = (colour("fgColor").unwrap_or([0; 3]), colour("bgColor").unwrap_or([255; 3]));
                Some(std::array::from_fn(|i| (a[i] as f32 * part + b[i] as f32 * (1.0 - part)) as u8))
            }
        }
    }).collect();
    let borders: Vec<[Option<Border>; 4]> = list("borders", "border").iter().map(|b| {
        [["top", "top"], ["right", "end"], ["bottom", "bottom"], ["left", "start"]].map(|names| {
            let side = names.iter().find_map(|n| b.kid(n))?;
            let (width, kind) = match side.attr("style")? { "none" => return None, "hair" => (0.4, Under::Dotted), "thin" => (0.75, Under::Single), "medium" => (1.5, Under::Single), "thick" => (2.25, Under::Single), "double" => (2.25, Under::Double), s if s.starts_with("medium") => (1.5, Under::Dotted), _ => (0.75, Under::Dotted) };
            Some(Border { width, kind, colour: side.kid("color").and_then(|c| sheet_colour(c, theme, &own)) })
        })
    }).collect();
    let mut formats = Formats::default();
    list("cellXfs", "xf").iter().take(65_000).map(|xf| {
        let get = |name: &str| xf.int(name).unwrap_or(0).max(0) as usize;
        let id = xf.int("numFmtId").unwrap_or(0);
        let code = codes.get(&id).copied().unwrap_or_else(|| number::built_in(id.clamp(0, 1000) as u32));
        let align = xf.kid("alignment");
        let turn = align.and_then(|a| a.int("textRotation")).unwrap_or(0) as i16;
        Style {
            look: fonts.get(get("fontId")).cloned().unwrap_or_else(|| Style::default().look),
            fill: fills.get(get("fillId")).copied().flatten(),
            borders: borders.get(get("borderId")).copied().unwrap_or_default(),
            across: match align.and_then(|a| a.attr("horizontal")) { Some("left" | "fill") => Across::Left, Some("center") => Across::Centre, Some("right") => Across::Right, Some("justify" | "distributed") => Across::Justify, Some("centerContinuous") => Across::CentreOver, _ => Across::General },
            stand: match align.and_then(|a| a.attr("vertical")) { Some("top") => Stand::Top, Some("center" | "justify" | "distributed") => Stand::Middle, _ => Stand::Bottom },
            wrap: align.is_some_and(|a| yes(a, "wrapText") || matches!(a.attr("horizontal"), Some("justify"))),
            indent: align.and_then(|a| a.int("indent")).unwrap_or(0).clamp(0, 60) as u8,
            turn: if (91..=180).contains(&turn) { 90 - turn } else if turn == 255 { 255 } else { turn.clamp(-90, 90) },
            format: formats.get(code),
        }
    }).collect()
}

/// Reads the texts that cells share, in batches.
fn shared(pack: &mut Pack, part: &str, grid: &Grid, stop: &Cancel) {
    let Some(stream) = pack.stream(part, PART) else { return };
    let mut markup = Markup::new(stream);
    let (mut text, mut in_text, mut hidden) = (String::new(), false, 0);
    let mut batch = vec![];
    while let Some(token) = markup.next() {
        match token {
            Token::Open(t) => match &*t.name {
                "si" if t.empty => batch.push(String::new()),
                "si" => text.clear(),
                "t" => in_text = !t.empty,
                // How a word is spoken is written beside it in Japanese.
                "rPh" if !t.empty => hidden += 1,
                _ => {}
            },
            Token::Close(name) => match &*name {
                "si" => batch.push(std::mem::take(&mut text)),
                "t" => in_text = false,
                "rPh" => hidden -= 1,
                _ => {}
            },
            Token::Text(t) => if in_text && hidden <= 0 {
                text.push_str(&t);
            },
        }
        if batch.len() >= 4096 {
            grid.keep_all(&mut batch);
            if stop.is_cancelled() {
                return;
            }
        }
    }
    grid.keep_all(&mut batch);
}

pub fn read(path: &Path, stop: &Cancel, tell: &Tell) -> Read<()> {
    let mut pack = Pack::open(path)?;
    let start = pack.start("xl/workbook.xml").ok_or(Trouble::Damaged)?;
    if start.ends_with(".bin") {
        return Err(Trouble::Unknown);
    }
    let book = pack.tree(&start).ok_or(Trouble::Damaged)?;
    let links = pack.links(&start);
    let theme = links.kind("theme").map(str::to_owned).map(|t| Theme::read(&mut pack, &t)).unwrap_or_default();
    let look = links.kind("styles").map(str::to_owned).and_then(|s| pack.tree(&s)).map(|t| styles(&t, &theme)).unwrap_or_default();
    let grid = Arc::new(Grid {
        file: path.into(),
        styles: look,
        from_1904: book.kid("workbookPr").is_some_and(|p| yes(p, "date1904")),
        first: book.at(&["bookViews", "workbookView"]).and_then(|v| v.int("activeTab")).unwrap_or(0).max(0) as usize,
        ..Grid::default()
    });
    let mut parts = vec![];
    for s in book.kid("sheets").iter().flat_map(|s| s.each("sheet")).take(4000) {
        let sheet = Sheet::new(s.attr("name").unwrap_or("Sheet").to_owned(), s.attr("state").is_some_and(|s| s != "visible"));
        grid.add(sheet.clone());
        parts.push((sheet, s.attr("r:id").and_then(|id| links.part(id)).map(str::to_owned)));
    }
    if parts.is_empty() {
        return Err(Trouble::Damaged);
    }
    if let Some(part) = links.kind("sharedStrings").map(str::to_owned) {
        shared(&mut pack, &part, &grid, stop);
    }
    (tell.ready)(grid.clone());
    // The one that is looked at first.
    let first = grid.first.min(parts.len() - 1);
    parts.swap(0, first);
    for (sheet, part) in parts {
        if stop.is_cancelled() {
            return Ok(());
        }
        let cut = match &part { Some(p) => one(&mut pack, p, &sheet, &grid, stop, tell), None => false };
        if cut {
            grid.warn(t!("This file is damaged. Its end is missing."));
        }
        if let Some(p) = &part {
            extras(&mut pack, p, &sheet, &theme);
        }
        sheet.change(|b| b.done = true);
        (tell.grown)();
    }
    Ok(())
}

/// Reads the cells of one sheet; true when it broke off.
fn one(pack: &mut Pack, part: &str, sheet: &Sheet, grid: &Grid, stop: &Cancel, tell: &Tell) -> bool {
    let Some(stream) = pack.stream(part, PART) else { return true };
    let mut markup = Markup::new(stream);
    let mut body = Body::default();
    let mut texts: Vec<String> = vec![];
    let mut sharing: HashMap<u32, (u32, u32, String)> = HashMap::new();
    let (mut row, mut column) = (0u32, 0u32);
    let (mut style, mut kind) = (0u16, ' ');
    let (mut value, mut formula) = (String::new(), String::new());
    let (mut group, mut own) = (None, false);
    // Which text is being read: 'v' a value, 'f' a formula, 't' words in the cell.
    let mut into = ' ';
    let mut full = false;
    let mut tall = false;
    let mut ended = false;
    let flush = |body: &mut Body| {
        sheet.change(|b| b.append(body));
        (tell.grown)();
    };
    while let Some(token) = markup.next() {
        match token {
            Token::Open(t) => match &*t.name {
                "c" => {
                    let mut at = None;
                    (style, kind) = (0, ' ');
                    for (name, v) in t.attributes() {
                        match name {
                            "r" => at = place(v),
                            "s" => style = v.parse().unwrap_or(0),
                            "t" => kind = match v { "s" => 's', "str" => 'x', "inlineStr" => 'i', "b" => 'b', "e" => 'e', "d" => 'd', _ => ' ' },
                            _ => {}
                        }
                    }
                    column = at.map_or(column, |a| a.1);
                    value.clear();
                    formula.clear();
                    (group, own) = (None, false);
                    if t.empty {
                        if style != 0 {
                            body.cell(Cell::new(column, style, Value::Empty));
                        }
                        column = column.saturating_add(1);
                    }
                }
                "v" if !t.empty => into = 'v',
                "t" if !t.empty => into = 't',
                "f" => {
                    if t.attr("t").as_deref() == Some("shared") {
                        group = t.attr("si").and_then(|s| s.parse().ok());
                    }
                    own = true;
                    into = if t.empty { ' ' } else { 'f' };
                }
                "row" => {
                    let number = t.attr("r").and_then(|r| r.parse::<u32>().ok()).map_or(row, |r| r.saturating_sub(1));
                    let height = t.attr("ht").and_then(|h| h.parse::<f32>().ok());
                    tall = height.is_some();
                    let hidden = matches!(t.attr("hidden").as_deref(), Some("1" | "true"));
                    if body.rows.len() >= BATCH {
                        // Only whole rows go over, with their heights.
                        flush(&mut body);
                        if stop.is_cancelled() {
                            return false;
                        }
                    }
                    if (hidden || tall || !t.empty) && !body.row(number, height.unwrap_or(0.0), hidden) {
                        // A row that comes twice: what is in it has no place.
                        full = true;
                    }
                    (row, column) = (number.saturating_add(1), 0);
                }
                "sheetFormatPr" => {
                    let number = |name: &str| t.attr(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite());
                    let (w, h) = (number("defaultColWidth").map(wide), number("defaultRowHeight").map(|h| h.clamp(1.0, 400.0)));
                    sheet.change(|b| (b.width, b.height) = (w.unwrap_or(b.width), h.unwrap_or(b.height)));
                    (body.width, body.height) = (w.unwrap_or(body.width), h.unwrap_or(body.height));
                }
                "sheetView" => {
                    let lines = !matches!(t.attr("showGridLines").as_deref(), Some("0" | "false"));
                    sheet.change(|b| b.lines = lines);
                }
                "pane" => if t.attr("state").is_some_and(|s| s.starts_with("frozen")) {
                    let number = |name: &str| t.attr(name).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0).clamp(0.0, 1000.0) as u32;
                    let frozen = (number("ySplit"), number("xSplit"));
                    sheet.change(|b| b.frozen = frozen);
                },
                "col" => {
                    let number = |name: &str| t.attr(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite());
                    let (first, last) = (number("min").unwrap_or(1.0).max(1.0) as u32 - 1, number("max").unwrap_or(1.0).max(1.0) as u32 - 1);
                    let one = Columns { first: first.min(MOST_COLUMNS), last: last.min(MOST_COLUMNS).max(first), width: number("width").map(wide), hidden: matches!(t.attr("hidden").as_deref(), Some("1" | "true")), style: number("style").unwrap_or(0.0) as u16 };
                    sheet.change(|b| if b.columns.len() < MOST_COLUMNS as usize && b.columns.last().is_none_or(|c| c.last < one.first) {
                        b.columns.push(one);
                        body.columns.push(one);
                    });
                }
                "mergeCell" => if let Some(r) = t.attr("ref").and_then(|r| range(&r)) {
                    sheet.change(|b| if b.merged.len() < 500_000 { b.merged.push(r) });
                },
                _ => {}
            },
            Token::Text(t) => match into { 'v' | 't' => value.push_str(&t), 'f' => formula.push_str(&t), _ => {} },
            Token::Close(name) => match &*name {
                "v" | "t" | "f" => into = ' ',
                "c" => {
                    let text = |value: &mut String, texts: &mut Vec<String>| {
                        texts.push(std::mem::take(value));
                        grid.keep_all(texts)
                    };
                    let made = match kind {
                        's' => value.trim().parse().map_or(Value::Empty, Value::Text),
                        'b' => Value::Truth(value.trim() == "1"),
                        'e' => Value::Wrong(text(&mut value, &mut texts)),
                        'x' | 'i' => Value::Text(text(&mut value, &mut texts)),
                        'd' => iso(value.trim()).map_or(Value::Empty, Value::Number),
                        _ => value.trim().parse::<f64>().ok().filter(|n| n.is_finite()).map_or(Value::Empty, Value::Number),
                    };
                    if !body.cell(Cell::new(column, style, made)) && body.cell_count() > 0 && !full {
                        full = sheet.body().cell_count() + body.cell_count() >= 12_000_000;
                    }
                    if own {
                        // The first of a group writes the formula, the others only its number.
                        let here = row.saturating_sub(1);
                        if let Some(g) = group {
                            if !formula.is_empty() && sharing.len() < 200_000 {
                                sharing.insert(g, (here, column, formula.clone()));
                            } else if let Some((r, c, f)) = sharing.get(&g) {
                                formula = shift(f, here as i64 - *r as i64, column as i64 - *c as i64);
                            }
                        }
                        if !formula.is_empty() {
                            texts.push(std::mem::take(&mut formula));
                            let at = grid.keep_all(&mut texts);
                            body.formula(here, column, at);
                        }
                    }
                    column = column.saturating_add(1);
                }
                "row" => if !tall && !body.rows.is_empty() {
                    let need = needed(&body, body.rows.len() - 1, grid);
                    if let Some(r) = body.rows.last_mut().filter(|_| need > 15.1) {
                        r.height = need;
                    }
                },
                "worksheet" => ended = true,
                _ => {}
            },
        }
    }
    flush(&mut body);
    sheet.change(|b| {
        b.merged.sort_unstable_by_key(|m| (m.top, m.left));
        b.merged.dedup();
    });
    if full && sheet.body().cell_count() >= 12_000_000 {
        grid.warn(t!("This sheet is too large to be shown whole"));
    }
    !ended
}

/// "2024-05-01T10:00:00" as the number of days.
pub fn iso(text: &str) -> Option<f64> {
    let (day, time) = text.split_once('T').unwrap_or((text, ""));
    let mut parts = day.trim_start_matches('-').splitn(3, '-');
    let mut next = || parts.next()?.parse::<i64>().ok();
    let days = number::serial(next()?.clamp(0, 9999), next()?.clamp(1, 12), next()?.clamp(1, 31));
    let mut clock = time.trim_end_matches('Z').split(':').map(|p| p.parse::<f64>().unwrap_or(0.0));
    let mut next = || clock.next().filter(|n| n.is_finite()).unwrap_or(0.0);
    Some(days + (next() + next() / 60.0 + next() / 3600.0) / 24.0)
}

/// Tables, and the pictures and charts over a sheet.
fn extras(pack: &mut Pack, part: &str, sheet: &Sheet, theme: &Theme) {
    let links = pack.links(part);
    for table in links.every("table").into_iter().take(1000) {
        let Some(tree) = pack.tree(&table) else { continue };
        let Some(range) = tree.attr("ref").and_then(range) else { continue };
        let Some(style) = tree.kid("tableStyleInfo") else { continue };
        let name = style.attr("name").unwrap_or_default();
        let n: usize = name.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0);
        if n == 0 {
            continue;
        }
        let base = if (n - 1).is_multiple_of(7) { [89, 89, 89] } else { theme.accent((n - 1) % 7 - 1) };
        let headed = tree.attr("headerRowCount") != Some("0");
        let strong = !name.contains("Light");
        let dressed = Dressed { range, head: (headed && strong).then_some(base), band: yes(style, "showRowStripes").then(|| dml::tinted(base, 0.8)) };
        sheet.change(|b| b.dressed.push(dressed));
    }
    let Some(drawing) = links.kind("drawing").map(str::to_owned) else { return };
    let Some(tree) = pack.tree(&drawing) else { return };
    let links: Links = pack.links(&drawing);
    let mut doc = Doc::default();
    let mut looks = Looks::default();
    let mut all = vec![];
    for anchor in tree.kids.iter().take(5000) {
        let corner = |name: &str| {
            let c = anchor.kid(name)?;
            let get = |n: &str| c.kid(n).and_then(|n| n.all_text().trim().parse::<f32>().ok()).unwrap_or(0.0);
            Some((get("col").clamp(0.0, 16383.0) as u32, get("row").clamp(0.0, 1e6) as u32, get("colOff") / dml::EMU, get("rowOff") / dml::EMU))
        };
        let from = corner("from").unwrap_or((0, 0, anchor.kid("pos").and_then(|p| p.num("x")).unwrap_or(0.0) / dml::EMU, anchor.kid("pos").and_then(|p| p.num("y")).unwrap_or(0.0) / dml::EMU));
        let mut shapes = pptx::Tree::plain(&mut doc, &mut looks, pack, theme, &links).shapes(&anchor.kids, 0);
        if let Some(mut shape) = shapes.pop() {
            if let Some(e) = anchor.kid("ext") {
                resize(&mut shape, e.num("cx").unwrap_or(0.0) / dml::EMU, e.num("cy").unwrap_or(0.0) / dml::EMU);
            }
            all.push(Drawn { from, to: corner("to"), shape: Arc::new(shape) });
        }
    }
    if !all.is_empty() {
        let doc = Arc::new(doc.finish(&pack.file));
        sheet.change(|b| b.over = Some(Arc::new(Over { doc, all })));
    }
}

/// Gives a shape another size, with all its parts.
fn resize(shape: &mut Shape, w: f32, h: f32) {
    if shape.w > 0.1 && shape.h > 0.1 && w > 0.0 && h > 0.0 {
        super::shape::stretch(shape, w / shape.w, h / shape.h);
    } else {
        (shape.w, shape.h) = (w.max(0.0), h.max(0.0));
    }
}
