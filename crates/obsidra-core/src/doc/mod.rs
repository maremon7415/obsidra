//! What is written in office files, books and web pages, in one form for all of them. Lengths are in points.
//! Files come from anywhere: sizes, depths and counts in them are claims to be checked, a damaged file gives
//! what could be read, and nothing is ever fetched, run or written.

pub mod chart;
mod css;
mod dml;
mod docx;
mod epub;
mod escher;
pub mod grid;
pub(crate) mod html;
pub(crate) mod markup;
mod msdoc;
mod msppt;
mod notebook;
pub mod number;
mod odf;
mod odp;
mod ods;
mod ole;
mod pack;
mod pptx;
mod rows;
mod rtf;
pub mod shape;
pub mod separated;
mod symbols;
mod xls;
mod xlsx;

use crate::t;
pub use dml::{Theme, from_hsl, to_hsl};
pub use shape::{Fill, Frame, Seg, Shape, Stroke};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub type Rgb = [u8; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Under {
    #[default]
    None,
    Single,
    Double,
    Dotted,
    Wavy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rise {
    #[default]
    None,
    Super,
    Sub,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Caps {
    #[default]
    None,
    All,
    Small,
}

/// How letters look.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub font: Arc<str>,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub under: Under,
    pub strike: bool,
    /// None is the colour of the paper's ink.
    pub colour: Option<Rgb>,
    pub back: Option<Rgb>,
    pub rise: Rise,
    pub caps: Caps,
    pub spacing: f32,
    /// "#name" is a place in the same document.
    pub link: Option<Arc<str>>,
}

impl Default for Look {
    fn default() -> Self {
        Look { font: "Times New Roman".into(), size: 10.0, bold: false, italic: false, under: Under::None, strike: false, colour: None, back: None, rise: Rise::None, caps: Caps::None, spacing: 0.0, link: None }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Left,
    Centre,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spacing {
    Times(f32),
    Exact(f32),
    AtLeast(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tab {
    pub at: f32,
    pub align: Align,
    pub leader: Option<char>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    pub width: f32,
    pub colour: Option<Rgb>,
    pub kind: Under,
}

/// How a paragraph stands on the page.
#[derive(Clone, Debug, PartialEq)]
pub struct ParaLook {
    pub align: Align,
    pub left: f32,
    pub right: f32,
    /// Of the first line, from `left`; negative hangs out.
    pub first: f32,
    pub before: f32,
    pub after: f32,
    pub line: Spacing,
    pub tabs: Vec<Tab>,
    pub keep_next: bool,
    pub keep_lines: bool,
    pub page_before: bool,
    /// No space between two paragraphs of the same style.
    pub close: bool,
    pub style: Arc<str>,
    pub fill: Option<Rgb>,
    /// Top, right, bottom, left.
    pub borders: [Option<Border>; 4],
    /// Where the box with the fill and the borders begins and ends, if text stands further in.
    pub within: Option<(f32, f32)>,
    pub rtl: bool,
}

impl Default for ParaLook {
    fn default() -> Self {
        ParaLook {
            align: Align::Left,
            left: 0.0,
            right: 0.0,
            first: 0.0,
            before: 0.0,
            after: 0.0,
            line: Spacing::Times(1.0),
            tabs: vec![],
            keep_next: false,
            keep_lines: false,
            page_before: false,
            close: false,
            style: "".into(),
            fill: None,
            borders: [None; 4],
            within: None,
            rtl: false,
        }
    }
}

/// The bullet or number in front of a paragraph.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub text: String,
    pub look: Arc<Look>,
    /// Where it ends rather than where it begins.
    pub right: bool,
}

/// Stands in the text as U+FFFC.
#[derive(Clone, Debug)]
pub enum Thing {
    Shape(Arc<Shape>),
    /// A mark that leads to `Doc::notes`.
    Note(u32),
    /// In headers and footers.
    PageNumber,
    PageCount,
}

pub const HOLE: char = '\u{fffc}';
/// A new line inside a paragraph.
pub const LINE: char = '\u{2028}';

#[derive(Clone, Debug, Default)]
pub struct Para {
    pub text: String,
    /// Where each stretch ends, and its look. Never empty in a finished document.
    pub spans: Vec<(u32, Arc<Look>)>,
    pub look: Arc<ParaLook>,
    pub marker: Option<Marker>,
    /// 1 to 9 for headings.
    pub level: u8,
    /// By the place of its hole in the text.
    pub things: Vec<(u32, Thing)>,
    /// Program text, and in which language.
    pub code: Option<Arc<str>>,
}

impl Para {
    pub fn push(&mut self, text: &str, look: &Arc<Look>) {
        if text.is_empty() && !self.spans.is_empty() {
            return;
        }
        // Bytes are counted in 32 bits, and no layout enjoys a line of a gigabyte.
        if self.text.len() + text.len() > 16 << 20 {
            return;
        }
        self.text.extend(text.chars().filter(|c| *c == '\t' || *c == HOLE || !c.is_control()));
        let end = self.text.len() as u32;
        match self.spans.last_mut() {
            Some((last, known)) if Arc::ptr_eq(known, look) || known == look => *last = end,
            Some((last, known)) if *last == 0 => (*last, *known) = (end, look.clone()),
            _ => self.spans.push((end, look.clone())),
        }
    }

    pub fn put(&mut self, thing: Thing, look: &Arc<Look>) {
        if self.things.len() < 20_000 {
            self.things.push((self.text.len() as u32, thing));
            self.push("\u{fffc}", look);
        }
    }

    /// The look at a byte of the text.
    pub fn look_at(&self, at: usize) -> &Arc<Look> {
        let i = self.spans.partition_point(|s| s.0 as usize <= at).min(self.spans.len() - 1);
        &self.spans[i].1
    }

    pub fn shapes(&self) -> impl Iterator<Item = &Arc<Shape>> {
        self.things.iter().filter_map(|t| if let Thing::Shape(s) = &t.1 { Some(s) } else { None })
    }

    /// The text for the clipboard: with its bullet, without holes.
    pub fn plain(&self, from: usize, to: usize) -> String {
        let text: String = self.text[from..to].chars().filter(|c| *c != HOLE).map(|c| if c == LINE { '\n' } else { c }).collect();
        match &self.marker {
            Some(m) if from == 0 && !m.text.is_empty() => format!("{} {text}", m.text),
            _ => text,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Block {
    /// Its place in `Doc::paras`.
    Para(u32),
    Table(Arc<Table>),
    PageBreak,
    ColumnBreak,
    /// A line across the page.
    Rule,
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    /// Widths of the columns; all 0 when the contents decide.
    pub columns: Vec<f32>,
    pub rows: Vec<Row>,
    pub align: Align,
    pub indent: f32,
    /// Fill this part of the room when `columns` do not say.
    pub full: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub height: f32,
    pub exact: bool,
    /// Said again on every page.
    pub head: bool,
    pub cells: Vec<TableCell>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stand {
    #[default]
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Debug, Default)]
pub struct TableCell {
    pub column: usize,
    pub wide: usize,
    pub tall: usize,
    pub blocks: Vec<Block>,
    pub fill: Option<Rgb>,
    /// Top, right, bottom, left.
    pub borders: [Option<Border>; 4],
    pub pad: [f32; 4],
    pub stand: Stand,
}

#[derive(Clone, Debug)]
pub struct Section {
    /// The first of `Doc::blocks` in it.
    pub from: usize,
    pub width: f32,
    pub height: f32,
    /// Top, right, bottom, left.
    pub margin: [f32; 4],
    /// From the edge of the paper.
    pub head_at: f32,
    pub foot_at: f32,
    pub columns: usize,
    pub gap: f32,
    /// Every page, the first, the even ones.
    pub heads: [Option<Vec<Block>>; 3],
    pub feet: [Option<Vec<Block>>; 3],
    pub first_differs: bool,
    pub number_from: Option<u32>,
    pub numbers: Numbers,
    /// Goes on where the one before ended.
    pub same_page: bool,
}

impl Default for Section {
    fn default() -> Self {
        // A4 with the margins most programs start with.
        Section { from: 0, width: 595.3, height: 841.9, margin: [72.0; 4], head_at: 35.4, foot_at: 35.4, columns: 1, gap: 36.0, heads: Default::default(), feet: Default::default(), first_differs: false, number_from: None, numbers: Numbers::Plain, same_page: false }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Numbers {
    #[default]
    Plain,
    Padded,
    Lower,
    Upper,
    SmallRoman,
    Roman,
    Ordinal,
    None,
}

impl Numbers {
    pub fn write(self, n: u32) -> String {
        let letters = |first: u8| match n {
            0 => String::new(),
            // aa, bb after z, as Word counts.
            n => ((first + ((n - 1) % 26) as u8) as char).to_string().repeat(((n - 1) / 26 + 1).min(20) as usize),
        };
        match self {
            Numbers::Plain => n.to_string(),
            Numbers::Padded => format!("{n:02}"),
            Numbers::Lower => letters(b'a'),
            Numbers::Upper => letters(b'A'),
            Numbers::SmallRoman => roman(n).to_lowercase(),
            Numbers::Roman => roman(n),
            Numbers::Ordinal => format!("{n}{}", match (n % 100, n % 10) { (11..=13, _) => "th", (_, 1) => "st", (_, 2) => "nd", (_, 3) => "rd", _ => "th" }),
            Numbers::None => String::new(),
        }
    }
}

fn roman(mut n: u32) -> String {
    if n == 0 || n > 4999 {
        return n.to_string();
    }
    let mut out = String::new();
    for (value, letters) in [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")] {
        while n >= value {
            out += letters;
            n -= value;
        }
    }
    out
}

/// Where the bytes of a picture are. They are read when it comes on the screen.
#[derive(Clone, Debug)]
pub enum Source {
    Zip(String),
    File(PathBuf),
    Bytes(Arc<[u8]>),
}

#[derive(Debug, Default)]
pub struct Doc {
    pub file: PathBuf,
    pub paras: Vec<Para>,
    pub blocks: Vec<Block>,
    /// Never empty in a finished document.
    pub sections: Vec<Section>,
    /// The text of footnotes; their numbers are their places from 1.
    pub notes: Vec<Vec<Block>>,
    pub pictures: Vec<Source>,
    pub title: Option<String>,
    /// Places that links lead to: paragraphs by name.
    pub names: HashMap<String, u32>,
    /// Even pages have their own headers.
    pub even_differs: bool,
    /// A table of contents that the file brings along: how deep, its words, and where it leads.
    pub contents: Vec<(u8, String, u32)>,
    /// Made to be read on a screen: no pages of its own.
    pub flowing: bool,
    pub paper: Option<Rgb>,
    /// What a reader should know: "The end of this file is damaged".
    pub trouble: Option<&'static str>,
    /// The block at the top in which each paragraph of the body is.
    pub homes: Vec<u32>,
}

/// Paragraphs, tables rows and cells in one document. More would only fill the memory.
const MOST_PARAS: usize = 2_000_000;

impl Doc {
    pub fn add(&mut self, mut para: Para) -> Block {
        if para.spans.is_empty() {
            para.push("", &Arc::default());
        }
        if self.paras.len() >= MOST_PARAS {
            self.trouble = Some(t!("This document is too long to be shown whole"));
            return Block::Para(self.paras.len() as u32 - 1);
        }
        para.text.shrink_to_fit();
        para.spans.shrink_to_fit();
        self.paras.push(para);
        Block::Para(self.paras.len() as u32 - 1)
    }

    pub fn picture(&mut self, source: Source) -> u32 {
        let known = self.pictures.iter().rposition(|p| match (p, &source) {
            (Source::Zip(a), Source::Zip(b)) => a == b,
            (Source::File(a), Source::File(b)) => a == b,
            _ => false,
        });
        known.unwrap_or_else(|| {
            self.pictures.push(source);
            self.pictures.len() - 1
        }) as u32
    }

    /// The file of a picture, not larger than a sensible one.
    pub fn picture_bytes(&self, id: u32) -> Option<Vec<u8>> {
        const MOST: u64 = 48 << 20;
        match self.pictures.get(id as usize)? {
            Source::Zip(name) => pack::Pack::open(&self.file).ok()?.read(name, MOST),
            Source::File(path) => {
                let about = path.metadata().ok().filter(|m| m.is_file() && m.len() <= MOST)?;
                let mut out = Vec::with_capacity(about.len() as usize);
                std::io::Read::read_to_end(&mut std::io::Read::take(std::fs::File::open(path).ok()?, MOST), &mut out).ok()?;
                Some(out)
            }
            Source::Bytes(bytes) => Some(bytes.to_vec()),
        }
    }

    /// Fills in what follows from the rest. Every reader ends with it.
    pub(crate) fn finish(mut self, file: &Path) -> Self {
        self.file = file.into();
        if self.sections.is_empty() {
            self.sections.push(Section::default());
        }
        for s in &mut self.sections {
            s.from = s.from.min(self.blocks.len());
            // A page needs room to stand something on, whatever the file says.
            s.width = sane(s.width, 72.0, 5000.0, 595.3);
            s.height = sane(s.height, 72.0, 5000.0, 841.9);
            s.margin.iter_mut().for_each(|m| *m = sane(m.abs(), 0.0, 2000.0, 72.0));
            if s.margin[1] + s.margin[3] > s.width - 36.0 {
                (s.margin[1], s.margin[3]) = (s.width * 0.1, s.width * 0.1);
            }
            if s.margin[0] + s.margin[2] > s.height - 36.0 {
                (s.margin[0], s.margin[2]) = (s.height * 0.1, s.height * 0.1);
            }
            s.columns = s.columns.clamp(1, 8);
            s.gap = sane(s.gap, 0.0, 200.0, 36.0);
            if s.width - s.margin[1] - s.margin[3] - s.gap * (s.columns - 1) as f32 <= 24.0 * s.columns as f32 {
                s.columns = 1;
            }
        }
        self.sections[0].from = 0;
        self.sections[0].same_page = false;
        self.homes = vec![u32::MAX; self.paras.len()];
        let mut homes = std::mem::take(&mut self.homes);
        for (at, block) in self.blocks.iter().enumerate() {
            each_para(std::slice::from_ref(block), &self.paras, &mut |p| if let Some(h) = homes.get_mut(p as usize) { *h = at as u32 }, 0);
        }
        self.homes = homes;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.paras.iter().all(|p| p.things.is_empty() && p.text.trim().is_empty())
    }

    /// What there is to jump to: how deep, its words, and its paragraph.
    pub fn outline(&self) -> Vec<(u8, String, u32)> {
        if !self.contents.is_empty() {
            return self.contents.clone();
        }
        let one = |(i, p): (usize, &Para)| {
            let text = p.plain(0, p.text.len()).split_whitespace().collect::<Vec<_>>().join(" ");
            (p.level > 0 && self.homes[i] != u32::MAX && !text.is_empty()).then_some((p.level, text, i as u32))
        };
        self.paras.iter().enumerate().filter_map(one).take(20_000).collect()
    }

    /// Words and characters in the body and its notes.
    pub fn count(&self) -> (usize, usize) {
        self.paras.iter().filter(|p| !p.text.is_empty()).fold((0, 0), |(w, c), p| {
            let words = p.text.split(|c: char| c.is_whitespace() || c == HOLE).filter(|w| w.chars().any(char::is_alphanumeric)).count();
            (w + words, c + p.text.chars().filter(|c| *c != HOLE && *c != LINE).count())
        })
    }

    /// The text between two places, for the clipboard.
    pub fn copy(&self, from: (u32, u32), to: (u32, u32)) -> String {
        let mut out = String::new();
        for i in from.0..=to.0 {
            let Some(para) = self.paras.get(i as usize) else { break };
            let start = if i == from.0 { from.1 as usize } else { 0 }.min(para.text.len());
            let end = if i == to.0 { to.1 as usize } else { para.text.len() }.min(para.text.len());
            if i > from.0 {
                out.push('\n');
            }
            if start <= end && para.text.is_char_boundary(start) && para.text.is_char_boundary(end) {
                out += &para.plain(start, end);
            }
        }
        out
    }

    /// Every place of some words, without regard to case: paragraph, start and end.
    pub fn find(&self, words: &str, most: usize, stop: &crate::Cancel) -> Vec<(u32, u32, u32)> {
        let mut out = vec![];
        let Ok(find) = regex::RegexBuilder::new(&regex::escape(words)).case_insensitive(true).build() else { return out };
        for (i, para) in self.paras.iter().enumerate() {
            if out.len() >= most || (i % 1000 == 0 && stop.is_cancelled()) {
                break;
            }
            out.extend(find.find_iter(&para.text).filter(|m| !m.is_empty()).map(|m| (i as u32, m.start() as u32, m.end() as u32)));
        }
        out
    }
}

/// Visits every paragraph below, those inside text boxes too.
pub fn each_para(blocks: &[Block], paras: &[Para], visit: &mut dyn FnMut(u32), depth: usize) {
    if depth > 24 {
        return;
    }
    for block in blocks {
        match block {
            Block::Para(p) => {
                visit(*p);
                for shape in paras.get(*p as usize).into_iter().flat_map(|p| p.shapes()) {
                    shape.each_frame(&mut |frame| each_para(&frame.blocks, paras, visit, depth + 1));
                }
            }
            Block::Table(t) => t.rows.iter().flat_map(|r| &r.cells).for_each(|c| each_para(&c.blocks, paras, visit, depth + 1)),
            _ => {}
        }
    }
}

fn sane(value: f32, least: f32, most: f32, instead: f32) -> f32 {
    if value.is_finite() && value >= least && value <= most { value } else { instead }
}

/// Keeps one copy of equal looks.
#[derive(Default)]
struct Looks {
    letters: std::collections::VecDeque<Arc<Look>>,
    paras: std::collections::VecDeque<Arc<ParaLook>>,
}

impl Looks {
    fn letters(&mut self, look: Look) -> Arc<Look> {
        keep(&mut self.letters, look)
    }

    fn para(&mut self, look: ParaLook) -> Arc<ParaLook> {
        keep(&mut self.paras, look)
    }
}

fn keep<T: PartialEq>(known: &mut std::collections::VecDeque<Arc<T>>, new: T) -> Arc<T> {
    if let Some(at) = known.iter().position(|k| **k == new) {
        let one = known[at].clone();
        if at > 4 {
            known.swap(at, 0);
        }
        return one;
    }
    let one = Arc::new(new);
    known.push_front(one.clone());
    known.truncate(64);
    one
}

#[derive(Debug)]
pub struct Slide {
    pub shapes: Vec<Arc<Shape>>,
    pub back: Fill,
    pub notes: Vec<Block>,
    pub hidden: bool,
    pub title: String,
}

/// Slides, with their text in the same store that documents use.
#[derive(Debug, Default)]
pub struct Deck {
    pub doc: Doc,
    pub width: f32,
    pub height: f32,
    pub slides: Vec<Slide>,
    /// The slide each paragraph is on.
    pub homes: Vec<u32>,
}

impl Deck {
    fn finish(mut self, file: &Path) -> Self {
        self.doc = self.doc.finish(file);
        self.width = sane(self.width, 36.0, 5000.0, 720.0);
        self.height = sane(self.height, 36.0, 5000.0, 540.0);
        self.homes = vec![u32::MAX; self.doc.paras.len()];
        for (at, slide) in self.slides.iter_mut().enumerate() {
            let mut first = None;
            for shape in &slide.shapes {
                shape.each_frame(&mut |frame| {
                    each_para(&frame.blocks, &self.doc.paras, &mut |p| {
                        if let Some(home) = self.homes.get_mut(p as usize) {
                            *home = at as u32;
                        }
                        first = first.take().or_else(|| Some(self.doc.paras.get(p as usize)?.plain(0, self.doc.paras[p as usize].text.len())).filter(|t| !t.trim().is_empty()));
                    }, 0);
                });
            }
            if slide.title.trim().is_empty() {
                slide.title = first.unwrap_or_default().chars().take(120).collect();
            }
            slide.title = slide.title.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        self
    }
}

/// Why a file has nothing to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    Missing,
    Damaged,
    Locked,
    Empty,
    Unknown,
    TooLarge,
    /// Databases are read with the system's library.
    NoLibrary,
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Trouble::Missing => t!("The file can’t be read. It may be gone, or you may not have permission."),
            Trouble::Damaged => t!("The file is damaged, or it is not what its name says."),
            Trouble::Locked => t!("The file is protected with a password, which Obsidra can’t open yet."),
            Trouble::Empty => t!("There is nothing in this file."),
            Trouble::Unknown => t!("Obsidra can’t read this kind of file."),
            Trouble::TooLarge => t!("The file is too large to be opened here."),
            Trouble::NoLibrary => t!("Databases need the library libsqlite3.so.0. Install the package “sqlite”, on Debian and Ubuntu “libsqlite3-0”."),
        })
    }
}

impl std::error::Error for Trouble {}

pub type Read<T> = Result<T, Trouble>;

/// Endings that `read` takes. ".dot" is not one of them: more often it is a graph, and the content type says which.
pub const DOCUMENTS: &[&str] = &["docx", "docm", "dotx", "dotm", "odt", "ott", "fodt", "rtf", "doc", "epub", "html", "htm", "xhtml", "md", "markdown", "mkd", "ipynb"];
pub const DECKS: &[&str] = &["pptx", "pptm", "ppsx", "ppsm", "potx", "odp", "otp", "fodp", "ppt", "pps"];
pub const SHEETS: &[&str] = &["xlsx", "xlsm", "xltx", "xltm", "xls", "xlt", "ods", "ots", "fods", "csv", "tsv", "tab"];

fn ending(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// The first bytes, to see what a file really is.
fn head(path: &Path) -> Read<[u8; 8]> {
    use std::io::Read as _;
    let mut head = [0; 8];
    let mut file = std::fs::File::open(path).map_err(|_| Trouble::Missing)?;
    if file.metadata().is_ok_and(|m| m.is_file() && m.len() == 0) {
        return Err(Trouble::Empty);
    }
    let _ = file.read_exact(&mut head);
    Ok(head)
}

/// Reads a flowing document of any kind.
pub fn read(path: &Path) -> Read<Doc> {
    let head = head(path)?;
    let doc = match ending(path).as_str() {
        "md" | "markdown" | "mkd" => html::markdown(path)?,
        "html" | "htm" | "xhtml" => html::page(path)?,
        "ipynb" => notebook::read(path)?,
        _ if head.starts_with(b"{\\rt") => rtf::read(path)?,
        _ if head == ole::MAGIC => msdoc::read(path)?,
        "epub" => epub::read(path)?,
        "odt" | "ott" | "fodt" => odf::text(path)?,
        "docx" | "docm" | "dotx" | "dotm" => docx::read(path)?,
        // Web pages and new documents are often saved with the old ending.
        "doc" | "dot" if head.starts_with(b"PK") => docx::read(path)?,
        "doc" | "dot" if head.starts_with(b"<") => html::page(path)?,
        // Plain text goes by this name too.
        "doc" | "rtf" => msdoc::bare(path)?,
        _ => return Err(Trouble::Unknown),
    };
    if doc.is_empty() {
        return Err(doc.trouble.map_or(Trouble::Empty, |_| Trouble::Damaged));
    }
    Ok(doc)
}

pub fn read_deck(path: &Path) -> Read<Deck> {
    let head = head(path)?;
    let deck: Deck = match ending(path).as_str() {
        _ if head == ole::MAGIC => msppt::read(path)?,
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" => pptx::read(path)?,
        "ppt" | "pps" if head.starts_with(b"PK") => pptx::read(path)?,
        "odp" | "otp" | "fodp" => odp::read(path)?,
        "ppt" | "pps" => return Err(Trouble::Damaged),
        _ => return Err(Trouble::Unknown),
    };
    if deck.slides.is_empty() { Err(Trouble::Empty) } else { Ok(deck) }
}

#[cfg(test)]
mod tests;
