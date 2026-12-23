//! Sheets of cells, kept small: twelve bytes a cell, texts once. Readers fill them while they are already shown.

use super::markup::Node;
use super::number::{Format, Written};
use super::{Border, Doc, Look, Read, Rgb, Shape, Stand, Theme, Trouble, dml};
use crate::Cancel;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};

/// Cells of one file. More would take more memory than a file is worth.
const MOST_CELLS: usize = 12_000_000;
const MOST_TEXT: usize = 1 << 30;
pub const MOST_ROWS: u32 = 1 << 20;
pub const MOST_COLUMNS: u32 = 1 << 14;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Across {
    /// Numbers right, words left, truths in the middle.
    #[default]
    General,
    Left,
    Centre,
    Right,
    Justify,
    /// In the middle of this cell and the empty ones after it.
    CentreOver,
}

#[derive(Clone, Debug)]
pub struct Style {
    pub look: Arc<Look>,
    pub fill: Option<Rgb>,
    /// Top, right, bottom and left.
    pub borders: [Option<Border>; 4],
    pub across: Across,
    pub stand: Stand,
    pub wrap: bool,
    pub indent: u8,
    /// Degrees against the clock; 255 is letters one below the other.
    pub turn: i16,
    pub format: Arc<Format>,
}

impl Default for Style {
    fn default() -> Self {
        Style { look: Arc::new(Look { font: "Calibri".into(), size: 11.0, ..Look::default() }), fill: None, borders: [None; 4], across: Across::General, stand: Stand::Bottom, wrap: false, indent: 0, turn: 0, format: Arc::new(Format::new("General")) }
    }
}

/// Twelve bytes: a number or the place of a text, the column with the kind, and the style.
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    value: [u32; 2],
    place: u16,
    pub style: u16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Text(u32),
    Truth(bool),
    /// "#DIV/0!" and the like, as a text.
    Wrong(u32),
    Empty,
}

impl Cell {
    pub fn new(column: u32, style: u16, value: Value) -> Cell {
        let (kind, value) = match value {
            Value::Number(n) => (0, [n.to_bits() as u32, (n.to_bits() >> 32) as u32]),
            Value::Text(t) => (1, [t, 0]),
            Value::Truth(t) => (2, [t as u32, 0]),
            Value::Wrong(t) => (2, [t, 1]),
            Value::Empty => (3, [0; 2]),
        };
        Cell { value, place: (column.min(MOST_COLUMNS - 1) as u16) | kind << 14, style }
    }

    pub fn column(&self) -> u32 {
        (self.place & 0x3FFF) as u32
    }

    pub fn value(&self) -> Value {
        match (self.place >> 14, self.value) {
            (0, [a, b]) => Value::Number(f64::from_bits(a as u64 | (b as u64) << 32)),
            (1, [t, _]) => Value::Text(t),
            (2, [t, 0]) => Value::Truth(t != 0),
            (2, [t, _]) => Value::Wrong(t),
            _ => Value::Empty,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub number: u32,
    first: u32,
    /// In points; 0 when the file does not say.
    pub height: f32,
    pub hidden: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Columns {
    pub first: u32,
    pub last: u32,
    /// In points; None is the usual width.
    pub width: Option<f32>,
    pub hidden: bool,
    pub style: u16,
}

/// Rows and columns from the first to the last one in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Range {
    pub top: u32,
    pub left: u32,
    pub bottom: u32,
    pub right: u32,
}

impl Range {
    pub fn has(&self, row: u32, column: u32) -> bool {
        (self.top..=self.bottom).contains(&row) && (self.left..=self.right).contains(&column)
    }
}

/// A range that the program dresses as a table by itself.
#[derive(Clone, Copy, Debug)]
pub struct Dressed {
    pub range: Range,
    pub head: Option<Rgb>,
    pub band: Option<Rgb>,
}

/// A picture, chart or shape over the cells.
#[derive(Clone, Debug)]
pub struct Drawn {
    /// Column and row, and how far into them, in points.
    pub from: (u32, u32, f32, f32),
    pub to: Option<(u32, u32, f32, f32)>,
    pub shape: Arc<Shape>,
}

/// What lies over the cells of a sheet, with its texts.
#[derive(Debug, Default)]
pub struct Over {
    pub doc: Arc<Doc>,
    pub all: Vec<Drawn>,
}

#[derive(Debug)]
pub struct Body {
    pub rows: Vec<Row>,
    pub(super) cells: Vec<Cell>,
    pub(super) formulas: Vec<(u32, u16, u32)>,
    pub columns: Vec<Columns>,
    pub width: f32,
    pub height: f32,
    /// Rows and columns that stay when the rest scrolls.
    pub frozen: (u32, u32),
    pub merged: Vec<Range>,
    pub dressed: Vec<Dressed>,
    /// Whether the lines between cells are shown.
    pub lines: bool,
    pub over: Option<Arc<Over>>,
    /// Columns in use.
    pub wide: u32,
    /// All of it has been read.
    pub done: bool,
}

impl Default for Body {
    fn default() -> Self {
        Body { rows: vec![], cells: vec![], formulas: vec![], columns: vec![], width: 48.0, height: 15.0, frozen: (0, 0), merged: vec![], dressed: vec![], lines: true, over: None, wide: 0, done: false }
    }
}

impl Body {
    /// Starts a row. Rows come from the top down; one that does not is left out.
    pub fn row(&mut self, number: u32, height: f32, hidden: bool) -> bool {
        if number >= MOST_ROWS || self.rows.last().is_some_and(|r| r.number >= number) {
            return false;
        }
        self.rows.push(Row { number, first: self.cells.len() as u32, height: if height.is_finite() { height.clamp(0.0, 2000.0) } else { 0.0 }, hidden });
        true
    }

    /// Adds a cell to the last row, right of the others.
    pub fn cell(&mut self, cell: Cell) -> bool {
        let Some(row) = self.rows.last() else { return false };
        if self.cells.len() > row.first as usize && self.cells.last().is_some_and(|c| c.column() >= cell.column()) {
            return false;
        }
        if self.cells.len() >= MOST_CELLS {
            return false;
        }
        if cell.value() != Value::Empty {
            self.wide = self.wide.max(cell.column() + 1);
        }
        self.cells.push(cell);
        true
    }

    pub fn formula(&mut self, row: u32, column: u32, text: u32) {
        if self.formulas.len() < 2_000_000 {
            self.formulas.push((row, column as u16, text));
        }
    }

    /// Moves what was read in the background into what is shown.
    pub fn append(&mut self, more: &mut Body) {
        let shift = self.cells.len() as u32;
        self.rows.extend(more.rows.drain(..).map(|r| Row { first: r.first + shift, ..r }));
        self.cells.append(&mut more.cells);
        self.formulas.append(&mut more.formulas);
        self.wide = self.wide.max(more.wide);
    }

    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    /// The cells of the row at this place in `rows`.
    pub fn cells(&self, at: usize) -> &[Cell] {
        let Some(row) = self.rows.get(at) else { return &[] };
        let end = self.rows.get(at + 1).map_or(self.cells.len(), |r| r.first as usize);
        &self.cells[row.first as usize..end]
    }

    pub fn find_row(&self, number: u32) -> Option<usize> {
        // Most sheets have every row.
        if self.rows.get(number as usize).is_some_and(|r| r.number == number) {
            return Some(number as usize);
        }
        self.rows.binary_search_by_key(&number, |r| r.number).ok()
    }

    pub fn get(&self, row: u32, column: u32) -> Option<Cell> {
        let cells = self.cells(self.find_row(row)?);
        Some(cells[cells.binary_search_by_key(&column, Cell::column).ok()?])
    }

    pub fn formula_at(&self, row: u32, column: u32) -> Option<u32> {
        let at = self.formulas.binary_search_by_key(&(row, column as u16), |f| (f.0, f.1)).ok()?;
        Some(self.formulas[at].2)
    }

    /// Rows in use, so many from the top.
    pub fn tall(&self) -> u32 {
        self.rows.last().map_or(0, |r| r.number + 1)
    }

    pub fn column(&self, column: u32) -> Option<&Columns> {
        let at = self.columns.partition_point(|c| c.last < column);
        self.columns.get(at).filter(|c| c.first <= column)
    }
}

pub struct Sheet {
    pub name: String,
    pub hidden: bool,
    body: RwLock<Body>,
}

impl Sheet {
    pub fn new(name: String, hidden: bool) -> Arc<Self> {
        Arc::new(Sheet { name, hidden, body: RwLock::default() })
    }

    pub fn body(&self) -> RwLockReadGuard<'_, Body> {
        self.body.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn change(&self, how: impl FnOnce(&mut Body)) {
        how(&mut self.body.write().unwrap_or_else(|e| e.into_inner()));
    }
}

/// All texts of a file in one string.
#[derive(Default)]
pub(super) struct Texts {
    all: String,
    ends: Vec<u32>,
}

#[derive(Default)]
pub struct Grid {
    pub file: PathBuf,
    pub(super) sheets: RwLock<Vec<Arc<Sheet>>>,
    pub styles: Vec<Style>,
    pub(super) texts: RwLock<Texts>,
    pub from_1904: bool,
    /// The sheet the file was saved with.
    pub first: usize,
    pub(super) trouble: RwLock<Option<&'static str>>,
}

impl Grid {
    pub fn sheets(&self) -> Vec<Arc<Sheet>> {
        self.sheets.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn add(&self, sheet: Arc<Sheet>) {
        self.sheets.write().unwrap_or_else(|e| e.into_inner()).push(sheet);
    }

    pub fn trouble(&self) -> Option<&'static str> {
        *self.trouble.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn warn(&self, what: &'static str) {
        self.trouble.write().unwrap_or_else(|e| e.into_inner()).get_or_insert(what);
    }

    pub fn style(&self, i: u16) -> &Style {
        static PLAIN: std::sync::OnceLock<Style> = std::sync::OnceLock::new();
        self.styles.get(i as usize).unwrap_or_else(|| PLAIN.get_or_init(Style::default))
    }

    /// Keeps a text and says its number.
    pub fn keep(&self, text: &str) -> u32 {
        let mut texts = self.texts.write().unwrap_or_else(|e| e.into_inner());
        if texts.all.len() + text.len() < MOST_TEXT {
            texts.all.push_str(text);
        }
        let end = texts.all.len() as u32;
        texts.ends.push(end);
        texts.ends.len() as u32 - 1
    }

    /// Many at once, so that the lock is taken once.
    pub fn keep_all(&self, more: &mut Vec<String>) -> u32 {
        let mut texts = self.texts.write().unwrap_or_else(|e| e.into_inner());
        let first = texts.ends.len() as u32;
        for text in more.drain(..) {
            if texts.all.len() + text.len() < MOST_TEXT {
                texts.all.push_str(&text);
            }
            let end = texts.all.len() as u32;
            texts.ends.push(end);
        }
        first
    }

    pub fn text(&self, i: u32) -> String {
        let texts = self.texts.read().unwrap_or_else(|e| e.into_inner());
        let i = i as usize;
        let from = if i == 0 { 0 } else { texts.ends.get(i - 1).copied().unwrap_or(0) as usize };
        texts.ends.get(i).map(|end| texts.all[from..*end as usize].to_owned()).unwrap_or_default()
    }

    /// A cell as the sheet shows it.
    pub fn write(&self, cell: &Cell) -> Written {
        let format = &self.style(cell.style).format;
        match cell.value() {
            Value::Number(n) => format.write(n, self.from_1904),
            Value::Text(t) => format.write_text(&self.text(t)),
            Value::Truth(t) => Written { text: if t { "TRUE" } else { "FALSE" }.into(), colour: None },
            Value::Wrong(t) => Written { text: self.text(t), colour: None },
            Value::Empty => Written::default(),
        }
    }

    /// A cell as one would type it: all digits, dates as dates.
    pub fn plain(&self, cell: &Cell) -> String {
        match cell.value() {
            Value::Number(n) if self.style(cell.style).format.is_date() => Format::new(if n.fract() == 0.0 { "yyyy-mm-dd" } else if n < 1.0 { "hh:mm:ss" } else { "yyyy-mm-dd hh:mm:ss" }).write(n, self.from_1904).text,
            Value::Number(n) => super::number::general(n),
            Value::Text(t) => self.text(t),
            _ => self.write(cell).text,
        }
    }
}

/// "A" for 0, "AA" for 26.
pub fn letters(mut column: u32) -> String {
    let mut out = vec![];
    loop {
        out.push(b'A' + (column % 26) as u8);
        if column < 26 {
            break;
        }
        column = column / 26 - 1;
    }
    out.reverse();
    String::from_utf8(out).expect("only letters")
}

/// Row and column of "B7" or "$B$7", counted from 0.
pub fn place(name: &str) -> Option<(u32, u32)> {
    let (mut column, mut row, mut digits) = (0u32, 0u32, false);
    for b in name.bytes().filter(|b| *b != b'$') {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' if !digits => column = column.checked_mul(26)?.checked_add((b.to_ascii_uppercase() - b'A') as u32 + 1)?,
            b'0'..=b'9' => {
                digits = true;
                row = row.checked_mul(10)?.checked_add((b - b'0') as u32)?;
            }
            _ => return None,
        }
    }
    (column > 0 && row > 0 && column <= MOST_COLUMNS && row <= MOST_ROWS).then(|| (row - 1, column - 1))
}

pub fn range(name: &str) -> Option<Range> {
    let (a, b) = name.split_once(':').unwrap_or((name, name));
    let (a, b) = (place(a)?, place(b)?);
    Some(Range { top: a.0.min(b.0), left: a.1.min(b.1), bottom: a.0.max(b.0), right: a.1.max(b.1) })
}

/// The colours that old sheets call by number, from 8 on.
pub const PALETTE: [u32; 56] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000, 0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080,
    0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00,
    0xFF9900, 0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399, 0x333333,
];

pub fn indexed(i: usize, own: &[Rgb]) -> Option<Rgb> {
    let i = if i < 8 { i } else { i - 8 };
    own.get(i).copied().or_else(|| PALETTE.get(i).map(|c| dml::rgb(*c)))
}

/// A `color` of Excel: written out, from the theme or by number, lighter or darker.
pub fn sheet_colour(node: &Node, theme: &Theme, own: &[Rgb]) -> Option<Rgb> {
    let base = if let Some(c) = node.attr("rgb") { dml::hex(c)? } else if let Some(t) = node.int("theme") { theme.numbered(t as usize)? } else { indexed(node.int("indexed")?.clamp(0, 1000) as usize, own)? };
    Some(match node.num("tint") { Some(t) if t != 0.0 => dml::tinted(base, t.clamp(-1.0, 1.0)), _ => base })
}

/// Tells what is read: the file as soon as its sheets are known, then every time there are more rows.
pub struct Tell<'a> {
    pub ready: &'a dyn Fn(Arc<Grid>),
    pub grown: &'a dyn Fn(),
}

/// Reads all sheets of a file.
pub fn read(path: &Path, stop: &Cancel, tell: &Tell) -> Read<()> {
    let head = super::head(path)?;
    match super::ending(path).as_str() {
        "fods" => super::ods::read(path, stop, tell),
        _ if head == super::ole::MAGIC => super::xls::read(path, stop, tell),
        "ods" | "ots" => super::ods::read(path, stop, tell),
        _ if head.starts_with(b"PK") => super::xlsx::read(path, stop, tell),
        _ => Err(Trouble::Damaged),
    }
}

/// Reads all at once and waits for it.
pub fn read_whole(path: &Path) -> Read<Arc<Grid>> {
    let made = std::cell::RefCell::new(None);
    read(path, &Cancel::default(), &Tell { ready: &|g| _ = made.replace(Some(g)), grown: &|| {} })?;
    made.into_inner().ok_or(Trouble::Empty)
}

/// Shifts the relative places of a formula, for cells that only refer to the first of their kind.
pub fn shift(formula: &str, rows: i64, columns: i64) -> String {
    static PLACE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#""[^"]*"|'[^']*'|(\$?)([A-Za-z]{1,3})(\$?)([0-9]{1,7})\b(\()?"#).expect("is well written"));
    PLACE.replace_all(formula, |c: &regex::Captures| {
        let whole = c[0].to_owned();
        let start = c.get(0).map_or(0, |m| m.start());
        let glued = formula[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
        let Some((row, column)) = c.get(2).filter(|_| c.get(5).is_none() && !glued).and_then(|_| place(&format!("{}{}", &c[2], &c[4]))) else { return whole };
        let column = if c[1].is_empty() { column as i64 + columns } else { column as i64 };
        let row = if c[3].is_empty() { row as i64 + rows } else { row as i64 };
        if row < 0 || column < 0 { "#REF!".into() } else { format!("{}{}{}{}", &c[1], letters(column as u32), &c[3], row + 1) }
    }).into_owned()
}

/// Styles that are the same are kept once, and there is only room for so many numbers.
#[derive(Default)]
pub struct Formats(HashMap<String, Arc<Format>>);

impl Formats {
    pub fn get(&mut self, code: &str) -> Arc<Format> {
        self.0.entry(code.to_owned()).or_insert_with(|| Arc::new(Format::new(code))).clone()
    }
}

/// How tall a row must be for its letters, when the file leaves that to the program.
pub fn needed(body: &Body, at: usize, grid: &Grid) -> f32 {
    let mut most = body.height;
    for cell in body.cells(at) {
        let style = grid.style(cell.style);
        let size = style.look.size;
        let mut need = size * 1.36;
        if style.wrap && let Value::Text(t) = cell.value() {
            let wide = body.column(cell.column()).and_then(|c| c.width).unwrap_or(body.width).max(8.0);
            // A letter is about half as wide as it is tall.
            let lines: f32 = grid.text(t).split('\n').map(|l| (l.chars().count() as f32 * size * 0.5 / wide).ceil().max(1.0)).sum();
            need = lines * size * 1.25 + 1.0;
        }
        most = most.max(need);
    }
    most.min(409.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_places() {
        for (n, name) in [(0, "A"), (25, "Z"), (26, "AA"), (701, "ZZ"), (702, "AAA"), (16383, "XFD")] {
            assert_eq!(letters(n), name);
            assert_eq!(place(&format!("{name}9")), Some((8, n)));
        }
        assert_eq!(range("$C$4:A2"), Some(Range { top: 1, left: 0, bottom: 3, right: 2 }));
        assert_eq!((place("A0"), place("7"), place("ZZZZ1"), place("A99999999999")), (None, None, None, None));
    }

    #[test]
    fn formulas_that_are_shared() {
        assert_eq!(shift("SUM(A1:$B$2)+LOG10(C$3)&\"A1\"", 2, 1), "SUM(B3:$B$2)+LOG10(D$3)&\"A1\"");
        assert_eq!(shift("A1", -1, 0), "#REF!");
    }

    #[test]
    fn cells_are_small() {
        assert_eq!(size_of::<Cell>(), 12);
        for v in [Value::Number(-1.5), Value::Text(7), Value::Truth(true), Value::Wrong(3), Value::Empty] {
            let c = Cell::new(16383, 9, v);
            assert_eq!((c.column(), c.style, c.value()), (16383, 9, v));
        }
        let mut body = Body::default();
        assert!(body.row(4, 0.0, false) && body.cell(Cell::new(1, 0, Value::Truth(true))) && !body.cell(Cell::new(1, 0, Value::Empty)) && !body.row(4, 0.0, false));
        assert!(body.get(4, 1).is_some() && body.get(4, 0).is_none() && body.get(3, 1).is_none());
    }
}
