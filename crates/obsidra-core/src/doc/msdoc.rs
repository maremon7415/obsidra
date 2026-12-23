//! Word's old documents (97 to 2003). Older ones give their bare text.

use crate::t;
use super::escher::{self, plain_colour};
use super::ole::{Ole, cut, i16_at, i32_at, u16_at, u32_at};
use super::rows::{Levels, Line, MOST_CELLS, Plan};
use super::shape::{At, Beside, From, Place};
use super::{Align, Block, Border, Caps, Doc, Frame, LINE, Look, Looks, Marker, Numbers, Para, ParaLook, Read, Rgb, Rise, Section, Shape, Spacing, Stand, Tab, Thing, Trouble, Under, rtf, symbols};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

const INKS: [Option<Rgb>; 17] = [None, Some([0; 3]), Some([0, 0, 255]), Some([0, 255, 255]), Some([0, 255, 0]), Some([255, 0, 255]), Some([255, 0, 0]), Some([255, 255, 0]), Some([255; 3]), Some([0, 0, 128]), Some([0, 128, 128]), Some([0, 128, 0]), Some([128, 0, 128]), Some([128, 0, 0]), Some([128, 128, 0]), Some([128; 3]), Some([192; 3])];

fn ink(n: usize) -> Option<Rgb> {
    INKS.get(n).copied().flatten()
}

/// The highest byte says that the colour is up to the program.
fn colour(b: &[u8], at: usize) -> Option<Rgb> {
    let v = u32_at(b, at);
    (v >> 24 != 0xFF).then(|| plain_colour(v))
}

fn twips(n: i32) -> f32 {
    n as f32 / 20.0
}

/// The orders in which looks are written: a number, and as many bytes as the number says.
fn sprms(mut b: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    std::iter::from_fn(move || {
        if b.len() < 3 {
            return None;
        }
        let code = u16_at(b, 0);
        let (skip, len) = match code >> 13 {
            0 | 1 => (2, 1),
            2 | 4 | 5 => (2, 2),
            3 => (2, 4),
            7 => (2, 3),
            _ if code == 0xD608 => (4, u16_at(b, 2).saturating_sub(1)),
            _ if code == 0xC615 && b[2] == 255 => {
                let gone = b.get(3).copied().unwrap_or(0) as usize;
                (3, 2 + gone * 4 + b.get(4 + gone * 4).copied().unwrap_or(0) as usize * 3)
            }
            _ => (3, b[2] as usize),
        };
        let body = cut(b, skip, len);
        b = cut(b, skip + len, usize::MAX);
        Some((code, body))
    })
}

fn border(b: &[u8]) -> Option<Border> {
    let (width, kind, colour) = if b.len() >= 8 { (b[4], b[5], colour(b, 0)) } else { (*b.first()?, *b.get(1)?, ink(*b.get(2)? as usize)) };
    if matches!(kind, 0 | 255) {
        return None;
    }
    Some(Border { width: (width as f32 / 8.0).clamp(0.25, 12.0), colour, kind: match kind { 3 | 10..=19 => Under::Double, 6..=9 | 22 | 23 => Under::Dotted, _ => Under::Single } })
}

fn shade(b: &[u8]) -> Option<Rgb> {
    if b.len() >= 10 {
        return if u16_at(b, 8) == 1 { colour(b, 0) } else { colour(b, 4) };
    }
    let v = u16_at(b, 0);
    if v == 0xFFFF { None } else if v >> 10 == 1 { ink(v & 31) } else { ink(v >> 5 & 31) }
}

/// Everything about a paragraph that its orders can change.
#[derive(Clone, Default)]
struct Kind {
    look: ParaLook,
    level: u8,
    list: usize,
    at: usize,
    table: bool,
    depth: usize,
    row_end: bool,
    inner_cell: bool,
}

#[derive(Clone, Default)]
struct Letters {
    look: Look,
    hidden: bool,
    special: bool,
    place: Option<usize>,
    symbol: Option<(usize, char)>,
}

#[derive(Default)]
struct Style {
    base: usize,
    level: u8,
    letters: Vec<u8>,
    para: Vec<u8>,
    only_letters: bool,
}

struct Step {
    start: u32,
    kind: u8,
    letters: Vec<u8>,
    para: Vec<u8>,
    text: Vec<u16>,
}

struct Piece {
    from: usize,
    to: usize,
    at: usize,
    wide: bool,
    orders: usize,
}

/// Stretches of the file with orders of their own, by where they begin.
type Runs = Vec<(usize, usize, usize)>;

struct Reader {
    main: Vec<u8>,
    table: Vec<u8>,
    data: Vec<u8>,
    doc: Doc,
    looks: Looks,
    pieces: Vec<Piece>,
    orders: Vec<Vec<u8>>,
    fonts: Vec<Arc<str>>,
    usual_font: usize,
    styles: Vec<Style>,
    known: HashMap<usize, (Kind, Look)>,
    lists: Vec<(i32, Vec<Rc<Step>>)>,
    uses: Vec<(i32, HashMap<usize, u32>)>,
    counts: HashMap<i32, [Option<u32>; 9]>,
    started: HashSet<(usize, usize)>,
    para_runs: Runs,
    letter_runs: Runs,
    /// Where the notes are, by the place of their mark.
    notes: HashMap<usize, (usize, usize)>,
    /// Drawings by the place of their mark: number, area, and how text goes around.
    anchors: HashMap<usize, (u32, [f32; 4], usize)>,
    drawings: Vec<u8>,
    pictures: Vec<Option<super::Source>>,
    shown: HashMap<u32, u32>,
    boxes: Vec<(usize, usize)>,
    names: Vec<(usize, String)>,
}

pub fn read(path: &Path) -> Read<Doc> {
    let ole = Ole::open(path)?;
    if ole.locked() {
        return Err(Trouble::Locked);
    }
    let main = ole.read("WordDocument").ok_or(Trouble::Damaged)?;
    let flags = u16_at(&main, 10);
    if flags & 0x100 != 0 {
        return Err(Trouble::Locked);
    }
    if u16_at(&main, 2) < 0xC1 {
        return old(&main, path);
    }
    let first = if flags & 0x200 != 0 { ["1Table", "0Table"] } else { ["0Table", "1Table"] };
    let table = first.iter().find_map(|n| ole.read(n)).ok_or(Trouble::Damaged)?;
    let data = ole.read("Data").unwrap_or_default();
    drop(ole);
    let mut reader = Reader {
        main,
        table,
        data,
        doc: Doc::default(),
        looks: Looks::default(),
        pieces: vec![],
        orders: vec![],
        fonts: vec![],
        usual_font: 0,
        styles: vec![],
        known: HashMap::new(),
        lists: vec![],
        uses: vec![],
        counts: HashMap::new(),
        started: HashSet::new(),
        para_runs: vec![],
        letter_runs: vec![],
        notes: HashMap::new(),
        anchors: HashMap::new(),
        drawings: vec![],
        pictures: vec![],
        shown: HashMap::new(),
        boxes: vec![],
        names: vec![],
    };
    reader.all();
    Ok(reader.doc.finish(path))
}

/// Word 6 and 95: the text is in one piece, a byte for each letter.
fn old(main: &[u8], path: &Path) -> Read<Doc> {
    let (from, count) = (u32_at(main, 0x18) as usize, u32_at(main, 0x34) as usize);
    if from < 0x200 || count == 0 {
        return Err(Trouble::Damaged);
    }
    let text = encoding_rs::WINDOWS_1252.decode_without_bom_handling(cut(main, from, count)).0.into_owned();
    let mut doc = Doc { trouble: Some(t!("This document is from a very old program: only its text can be shown")), ..Doc::default() };
    let look = Arc::new(Look { size: 11.0, ..Look::default() });
    for line in text.split(['\r', '\u{7}', '\u{c}']) {
        let mut para = Para::default();
        // Words for fields are between two marks.
        let mut order = 0;
        let shown: String = line.chars().filter(|c| { match c { '\u{13}' => order += 1, '\u{14}' | '\u{15}' if order > 0 => order -= 1, _ => {} } order == 0 }).map(|c| if c == '\u{b}' { LINE } else { c }).collect();
        para.push(&shown, &look);
        let block = doc.add(para);
        doc.blocks.push(block);
    }
    Ok(doc.finish(path))
}

/// Text without any looks, under a name that promises more.
pub fn bare(path: &Path) -> Read<Doc> {
    use std::io::Read as _;
    let mut bytes = vec![];
    std::fs::File::open(path).and_then(|f| f.take(64 << 20).read_to_end(&mut bytes)).map_err(|_| Trouble::Missing)?;
    if bytes.iter().take(4096).any(|b| *b < 9) {
        return Err(Trouble::Damaged);
    }
    let text = match String::from_utf8(bytes) { Ok(t) => t, Err(e) => encoding_rs::WINDOWS_1252.decode_without_bom_handling(e.as_bytes()).0.into_owned() };
    let look = Arc::new(Look { font: "monospace".into(), ..Look::default() });
    let mut doc = Doc::default();
    for line in text.lines() {
        let mut para = Para::default();
        para.push(line, &look);
        let block = doc.add(para);
        doc.blocks.push(block);
    }
    Ok(doc)
}

impl Reader {
    /// One of the many tables that the head of the file points to.
    fn part(&self, n: usize) -> &[u8] {
        let at = 0x9A + n * 8;
        cut(&self.table, u32_at(&self.main, at) as usize, u32_at(&self.main, at + 4) as usize)
    }

    /// A list of places with something for each stretch between them.
    fn plc(&self, n: usize, size: usize) -> (Vec<usize>, Vec<Vec<u8>>) {
        let b = self.part(n);
        let count = b.len().saturating_sub(4) / (size + 4);
        ((0..=count).map(|i| u32_at(b, i * 4) as usize).collect(), (0..count).map(|i| cut(b, (count + 1) * 4 + i * size, size).to_vec()).collect())
    }

    fn all(&mut self) {
        let len = |i: usize| u32_at(&self.main, 0x4C + i * 4) as usize;
        // The body, footnotes, heads, macros, remarks, endnotes, text boxes, text boxes of heads.
        let mut starts = [0; 9];
        for i in 0..8 {
            starts[i + 1] = starts[i] + len(i).min(1 << 28);
        }
        self.read_pieces();
        self.read_fonts();
        self.read_styles();
        self.read_lists();
        self.para_runs = self.runs(13, true);
        self.letter_runs = self.runs(12, false);
        for (marks, texts, base) in [(2, 3, starts[1]), (46, 47, starts[5])] {
            let (marks, texts) = (self.plc(marks, 2).0, self.plc(texts, 0).0);
            for (i, at) in marks.iter().take(marks.len().saturating_sub(1)).enumerate() {
                if let (Some(a), Some(b)) = (texts.get(i), texts.get(i + 1)) {
                    self.notes.insert(*at, (base + a, base + b));
                }
            }
        }
        let boxes = self.plc(56, 22).0;
        self.boxes = boxes.windows(2).map(|w| (starts[6] + w[0], starts[6] + w[1])).collect();
        self.read_drawings();
        let marks = self.plc(22, 4).0;
        let names = self.part(21);
        let mut at = 6;
        let mut words = vec![];
        for _ in 0..marks.len().min(20_000) {
            let len = u16_at(names, at);
            words.push(encoding_rs::UTF_16LE.decode_without_bom_handling(cut(names, at + 2, len * 2)).0.into_owned());
            at += 2 + len * 2;
        }
        self.names = marks.into_iter().zip(words).filter(|n| !n.1.is_empty()).collect();
        self.names.sort_by_key(|n| std::cmp::Reverse(n.0));
        self.doc.even_differs = self.part(31).first().is_some_and(|b| b & 1 == 1);

        let (ends, seds) = self.plc(6, 12);
        let mut last = Section::default();
        let heads = self.plc(11, 0).0;
        let body = starts[1];
        let sections = seds.len().clamp(1, 5000);
        for i in 0..sections {
            let from = ends.get(i).copied().unwrap_or(0).min(body);
            // What comes after the last section belongs to it.
            let to = if i + 1 >= sections { body } else { ends[i + 1].min(body) };
            let mut section = Section { width: 612.0, height: 792.0, margin: [72.0, 90.0, 72.0, 90.0], heads: last.heads.clone(), feet: last.feet.clone(), ..Section::default() };
            if let Some(sed) = seds.get(i) {
                let at = u32_at(sed, 2) as usize;
                if at != u32::MAX as usize {
                    let orders = cut(&self.main, at.saturating_add(2), u16_at(&self.main, at)).to_vec();
                    shape_section(&mut section, &orders);
                }
            }
            for (slot, which) in [(0, 2), (1, 0), (2, 2), (3, 0), (4, 1), (5, 1)] {
                let at = 6 + i * 6 + slot;
                if let (Some(a), Some(b)) = (heads.get(at), heads.get(at + 1)) && b > a {
                    let blocks = self.flow(starts[2] + a, starts[2] + b - 1, true, 1);
                    if matches!(slot, 0 | 1 | 4) { section.heads[which] = Some(blocks) } else { section.feet[which] = Some(blocks) }
                }
            }
            section.from = self.doc.blocks.len();
            last = section.clone();
            self.doc.sections.push(section);
            let blocks = self.flow(from, to, false, 0);
            self.doc.blocks.extend(blocks);
        }
        self.doc.names.shrink_to_fit();
    }

    fn read_pieces(&mut self) {
        let clx = self.part(33).to_vec();
        let mut at = 0;
        while at < clx.len() {
            if clx[at] == 1 {
                let len = u16_at(&clx, at + 1);
                self.orders.push(cut(&clx, at + 3, len).to_vec());
                at += 3 + len;
                continue;
            }
            if clx[at] != 2 {
                break;
            }
            let table = cut(&clx, at + 5, u32_at(&clx, at + 1) as usize);
            let count = table.len().saturating_sub(4) / 12;
            for i in 0..count {
                let (from, to) = (u32_at(table, i * 4) as usize, u32_at(table, i * 4 + 4) as usize);
                let about = cut(table, (count + 1) * 4 + i * 8, 8);
                let (fc, prm) = (u32_at(about, 2), u16_at(about, 6));
                let wide = fc & 0x4000_0000 == 0;
                let place = (fc & 0x3FFF_FFFF) as usize;
                let place = if wide { place } else { place / 2 };
                // A place that is not in the file has no letters.
                let to = to.min(from.saturating_add((self.main.len().saturating_sub(place)) >> wide as usize));
                if to > from && self.pieces.last().is_none_or(|p| p.to <= from) {
                    self.pieces.push(Piece { from, to, at: place, wide, orders: if prm & 1 == 1 { prm >> 1 } else { usize::MAX } });
                }
            }
            break;
        }
    }

    fn piece(&self, at: usize) -> Option<&Piece> {
        let i = self.pieces.partition_point(|p| p.to <= at);
        self.pieces.get(i).filter(|p| p.from <= at)
    }

    fn runs(&self, n: usize, paras: bool) -> Runs {
        let b = self.part(n);
        let count = b.len().saturating_sub(4) / 8;
        let mut out = vec![];
        for i in 0..count {
            let page_at = (u32_at(b, (count + 1) * 4 + i * 4) as usize & 0x3F_FFFF) * 512;
            let page = cut(&self.main, page_at, 512);
            if page.len() < 512 {
                continue;
            }
            let many = page[511] as usize;
            for k in 0..many {
                let (from, to) = (u32_at(page, k * 4) as usize, u32_at(page, k * 4 + 4) as usize);
                let place = (many + 1) * 4 + if paras { k * 13 } else { k };
                let at = page.get(place).copied().unwrap_or(0) as usize * 2;
                if to > from {
                    out.push((from, to, if at == 0 { usize::MAX } else { page_at + at }));
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// The orders for a place in the file, and where they stop.
    fn run<'a>(&'a self, runs: &Runs, at: usize, paras: bool) -> (usize, &'a [u8]) {
        let i = runs.partition_point(|r| r.1 <= at);
        let Some(&(from, to, place)) = runs.get(i) else { return (usize::MAX, &[]) };
        if from > at {
            return (from, &[]);
        }
        if place == usize::MAX {
            return (to, &[]);
        }
        let len = self.main.get(place).copied().unwrap_or(0) as usize;
        let body = match (paras, len) {
            (false, n) => cut(&self.main, place + 1, n),
            (true, 0) => cut(&self.main, place + 2, self.main.get(place + 1).copied().unwrap_or(0) as usize * 2),
            (true, n) => cut(&self.main, place + 1, n * 2 - 1),
        };
        (to, body)
    }

    fn read_fonts(&mut self) {
        let b = self.part(15);
        let mut at = 4;
        let mut fonts: Vec<Arc<str>> = vec![];
        for _ in 0..u16_at(b, 0).min(5000) {
            let len = b.get(at).copied().unwrap_or(0) as usize + 1;
            let name = encoding_rs::UTF_16LE.decode_without_bom_handling(cut(b, at + 40, len.saturating_sub(40))).0;
            fonts.push(name.split('\0').next().unwrap_or_default().into());
            at += len;
        }
        self.fonts = fonts;
    }

    fn font(&self, n: usize) -> Arc<str> {
        self.fonts.get(n).filter(|f| !f.is_empty()).cloned().unwrap_or_else(|| "Times New Roman".into())
    }

    fn read_styles(&mut self) {
        let b = self.part(1).to_vec();
        let head = u16_at(&b, 0);
        let (count, base) = (u16_at(&b, 2).min(5000), u16_at(&b, 4));
        self.usual_font = u16_at(&b, 14);
        let mut at = 2 + head;
        for _ in 0..count {
            let len = u16_at(&b, at);
            let std = cut(&b, at + 2, len);
            at += 2 + len;
            let mut style = Style { base: 0xFFF, ..Style::default() };
            if std.len() > 10 {
                let (id, about) = (u16_at(std, 0) & 0xFFF, u16_at(std, 2));
                (style.base, style.level) = (about >> 4, if (1..=9).contains(&id) { id as u8 } else { 0 });
                let mut place = base + 2 + u16_at(std, base) * 2 + 2;
                let mut next = || {
                    let body = cut(std, place + 2, u16_at(std, place)).to_vec();
                    place += 2 + body.len() + (body.len() & 1);
                    body
                };
                match about & 15 {
                    1 => {
                        style.para = cut(&next(), 2, usize::MAX).to_vec();
                        style.letters = next();
                    }
                    2 => (style.letters, style.only_letters) = (next(), true),
                    _ => {}
                }
            }
            self.styles.push(style);
        }
    }

    fn read_lists(&mut self) {
        let at = u32_at(&self.main, 0x9A + 73 * 8) as usize;
        let count = u16_at(&self.table, at).min(5000);
        let mut place = at + 2 + count * 28;
        let mut lists = vec![];
        if u32_at(&self.main, 0x9A + 73 * 8 + 4) > 0 {
            for i in 0..count {
                let about = cut(&self.table, at + 2 + i * 28, 28);
                let levels = if about.get(26).is_some_and(|f| f & 1 == 1) { 1 } else { 9 };
                let steps = (0..levels).map(|_| Rc::new(step(&self.table, &mut place))).collect();
                lists.push((i32_at(about, 0), steps));
            }
        }
        let uses = self.part(74);
        let count = (u32_at(uses, 0) as usize).min(uses.len() / 16);
        let mut place = 4 + count * 16;
        let mut out = vec![];
        for i in 0..count {
            let one = cut(uses, 4 + i * 16, 16);
            let mut starts = HashMap::new();
            let many = one.get(12).copied().unwrap_or(0).min(9);
            if many > 0 {
                place += 4;
            }
            for _ in 0..many {
                let (from, how) = (u32_at(uses, place), uses.get(place + 4).copied().unwrap_or(0));
                place += 8;
                let from = if how & 0x20 != 0 { step(uses, &mut place).start } else { from };
                if how & 0x10 != 0 {
                    starts.insert((how & 15) as usize, from);
                }
            }
            out.push((i32_at(one, 0), starts));
        }
        (self.lists, self.uses) = (lists, out);
    }

    fn step(&self, list: usize, at: usize) -> Option<Rc<Step>> {
        let id = self.uses.get(list.checked_sub(1)?)?.0;
        let steps = &self.lists.iter().find(|l| l.0 == id)?.1;
        steps.get(at.min(steps.len().saturating_sub(1))).cloned()
    }

    fn read_drawings(&mut self) {
        let all = self.part(50).to_vec();
        let Some(group) = escher::records(&all).next() else { return };
        self.pictures = escher::pictures(group.body, &self.main);
        self.drawings = cut(&all, group.whole.len(), usize::MAX).to_vec();
        for (n, base) in [(40, 0), (41, usize::MAX)] {
            // Drawings in heads are counted from the start of the heads.
            let base = if base == 0 { 0 } else { (0..2).map(|i| u32_at(&self.main, 0x4C + i * 4) as usize).sum() };
            let (places, spas) = self.plc(n, 26);
            for (at, spa) in places.into_iter().zip(spas) {
                let edge = |i: usize| twips(i32_at(&spa, i));
                let area = [edge(4), edge(8), edge(12) - edge(4), edge(16) - edge(8)];
                self.anchors.insert(base + at, (u32_at(&spa, 0), area, u16_at(&spa, 20)));
            }
        }
    }

    // ---- looks

    fn letters(&self, now: &mut Letters, orders: &[u8], style: &Look) {
        for (code, b) in sprms(orders) {
            let v = b.first().copied().unwrap_or(0);
            // 0x80 is as the style has it, 0x81 the other way round.
            let turn = |of: bool| match v { 0 => false, 1 => true, 0x80 => of, 0x81 => !of, _ => true };
            let look = &mut now.look;
            match code {
                0x4A30 => if let Some(s) = self.styles.get(u16_at(b, 0)).filter(|s| s.only_letters) {
                    self.styled(now, s, style, 0);
                },
                0x0835 => look.bold = turn(style.bold),
                0x0836 => look.italic = turn(style.italic),
                0x0837 | 0x2A53 => look.strike = turn(style.strike),
                0x083A => look.caps = if turn(style.caps == Caps::Small) { Caps::Small } else { Caps::None },
                0x083B => look.caps = if turn(style.caps == Caps::All) { Caps::All } else { Caps::None },
                0x083C => now.hidden = turn(false),
                0x0800 => now.hidden |= v == 1,
                0x2A3E => look.under = match v { 0 => Under::None, 3 => Under::Double, 4 | 7 | 9 | 10 | 20 | 23 | 25 | 26 => Under::Dotted, 11 | 27 | 43 => Under::Wavy, _ => Under::Single },
                0x2A42 => look.colour = ink(v as usize),
                0x6870 => look.colour = colour(b, 0),
                0x4A43 => look.size = (u16_at(b, 0) as f32 / 2.0).clamp(1.0, 400.0),
                0x2A48 => look.rise = match v { 1 => Rise::Super, 2 => Rise::Sub, _ => Rise::None },
                0x4A4F => look.font = self.font(u16_at(b, 0)),
                0x2A0C => look.back = ink(v as usize),
                0xCA71 | 0x4866 => look.back = shade(b),
                0x8840 => look.spacing = twips(i16_at(b, 0)).clamp(-5.0, 40.0),
                0x0855 => now.special = v == 1,
                0x6A03 => (now.place, now.special) = (Some(u32_at(b, 0) as usize), true),
                0x6A09 => (now.symbol, now.special) = (char::from_u32(u16_at(b, 2) as u32).map(|c| (u16_at(b, 0), c)), true),
                _ => {}
            }
        }
    }

    fn styled(&self, now: &mut Letters, style: &Style, below: &Look, depth: usize) {
        if depth < 12 && let Some(base) = self.styles.get(style.base).filter(|s| s.only_letters) {
            self.styled(now, base, below, depth + 1);
        }
        self.letters(now, &style.letters, below);
    }

    fn para(&self, now: &mut Kind, orders: &[u8]) {
        // The indents of a list stand below those the paragraph says itself.
        let said = sprms(orders).filter(|s| matches!(s.0, 0x460B | 0x260A)).fold(None, |a: Option<(usize, usize)>, (code, b)| {
            let (list, at) = a.unwrap_or((now.list, now.at));
            Some(if code == 0x460B { (u16_at(b, 0), at) } else { (list, b.first().copied().unwrap_or(0).min(8) as usize) })
        });
        if let Some((list, at)) = said {
            (now.list, now.at) = (list, at);
            if let Some(step) = self.step(list, at) {
                self.para_orders(now, &step.para);
            }
        }
        self.para_orders(now, orders);
    }

    fn para_orders(&self, now: &mut Kind, orders: &[u8]) {
        for (code, b) in sprms(orders) {
            let v = b.first().copied().unwrap_or(0);
            let (on, n) = (v != 0, i16_at(b, 0));
            let look = &mut now.look;
            match code {
                0x2403 | 0x2461 => look.align = match v { 1 => Align::Centre, 2 => Align::Right, 3..=9 => Align::Justify, _ => Align::Left },
                0x840F | 0x845E => look.left = twips(n),
                0x840E | 0x845D => look.right = twips(n),
                0x8411 | 0x8460 => look.first = twips(n),
                0xA413 => look.before = twips(n).clamp(0.0, 1600.0),
                0xA414 => look.after = twips(n).clamp(0.0, 1600.0),
                0x245B if on => look.before = 14.0,
                0x245C if on => look.after = 14.0,
                0x6412 => look.line = match (n, u16_at(b, 2)) {
                    (n, 1) => Spacing::Times((n as f32 / 240.0).clamp(0.1, 20.0)),
                    (n, _) if n < 0 => Spacing::Exact(twips(-n)),
                    (0, _) => Spacing::Times(1.0),
                    (n, _) => Spacing::AtLeast(twips(n)),
                },
                0x2405 => look.keep_lines = on,
                0x2406 => look.keep_next = on,
                0x2407 => look.page_before = on,
                0x246D => look.close = on,
                0x2441 => look.rtl = on,
                0x2416 => now.table = on,
                0x2417 | 0x244C => now.row_end = on,
                0x244B => now.inner_cell = on,
                0x6649 => now.depth = (i32_at(b, 0).max(0) as usize).min(12),
                0x2640 => now.level = if v < 9 { v + 1 } else { 0 },
                0xC64D | 0x442D => look.fill = shade(b),
                0x6424 | 0xC64E => look.borders[0] = border(b),
                0x6425 | 0xC64F => look.borders[3] = border(b),
                0x6426 | 0xC650 => look.borders[2] = border(b),
                0x6427 | 0xC651 => look.borders[1] = border(b),
                0xC60D | 0xC615 => {
                    let gone = v as usize;
                    // The longer form says for each tab how near it has to be.
                    let added = 1 + gone * if code == 0xC615 { 4 } else { 2 };
                    for i in 0..gone {
                        let at = twips(i16_at(b, 1 + i * 2));
                        look.tabs.retain(|t| (t.at - at).abs() > 1.3);
                    }
                    let many = b.get(added).copied().unwrap_or(0) as usize;
                    for i in 0..many.min(64) {
                        let how = b.get(added + 1 + many * 2 + i).copied().unwrap_or(0);
                        let at = twips(i16_at(b, added + 1 + i * 2));
                        look.tabs.retain(|t| (t.at - at).abs() > 1.3);
                        look.tabs.push(Tab { at, align: match how & 7 { 1 => Align::Centre, 2 | 3 => Align::Right, _ => Align::Left }, leader: match how >> 3 & 7 { 1 | 5 => Some('.'), 2 => Some('-'), 3 | 4 => Some('_'), _ => None } });
                    }
                    look.tabs.sort_by(|a, b| a.at.total_cmp(&b.at));
                }
                _ => {}
            }
        }
    }

    fn style(&mut self, id: usize, depth: usize) -> (Kind, Look) {
        if let Some(known) = self.known.get(&id) {
            return known.clone();
        }
        let Some(style) = self.styles.get(id) else {
            return (Kind::default(), Look { font: self.font(self.usual_font), ..Look::default() });
        };
        let (base, level, letters, para) = (style.base, style.level, style.letters.clone(), style.para.clone());
        let (mut kind, look) = if base == 0xFFF || base == id || depth > 12 { (Kind::default(), Look { font: self.font(self.usual_font), ..Look::default() }) } else { self.style(base, depth + 1) };
        self.para(&mut kind, &para);
        if level > 0 {
            kind.level = level;
        }
        kind.look.style = id.to_string().into();
        let mut now = Letters { look: look.clone(), ..Letters::default() };
        self.letters(&mut now, &letters, &look);
        self.known.insert(id, (kind.clone(), now.look.clone()));
        (kind, now.look)
    }

    fn marker(&mut self, kind: &Kind, end: &Look) -> Option<Marker> {
        if kind.list == 0 || kind.list > self.uses.len() {
            return None;
        }
        let (list, at) = (kind.list, kind.at);
        let step = self.step(list, at)?;
        let (id, starts) = &self.uses[list - 1];
        let counts = self.counts.entry(*id).or_default();
        if let Some(from) = starts.get(&at) && self.started.insert((list, at)) {
            counts[at] = Some(from.saturating_sub(1));
        }
        counts[at] = Some(counts[at].map_or(step.start, |n| n.saturating_add(1)));
        counts[at + 1..].fill(None);
        let counts = *counts;
        let mut out = String::new();
        for c in char::decode_utf16(step.text.iter().copied()).map(|c| c.unwrap_or(' ')) {
            match c as usize {
                i @ 0..=8 => {
                    let of = self.step(list, i);
                    out += &numbers(of.as_ref().map_or(0, |s| s.kind)).write(counts[i].or(of.map(|s| s.start)).unwrap_or(1));
                }
                _ => out.push(c),
            }
        }
        let mut now = Letters { look: Look { under: Under::None, back: None, link: None, ..end.clone() }, ..Letters::default() };
        self.letters(&mut now, &step.letters, end);
        let mended = symbols::mend(&now.look.font, &out);
        if mended.is_some() {
            now.look.font = "Arial".into();
        }
        let text = mended.unwrap_or(out);
        (!text.is_empty()).then(|| Marker { text, look: self.looks.letters(now.look), right: false })
    }

    // ---- text

    /// The place in the file of a letter.
    fn place(&self, at: usize) -> Option<usize> {
        self.piece(at).map(|p| p.at + ((at - p.from) << p.wide as usize))
    }

    /// The blocks between two places in the text. `edge` is for heads and feet.
    fn flow(&mut self, from: usize, to: usize, edge: bool, depth: usize) -> Vec<Block> {
        let mut levels = Levels::default();
        let mut at = from;
        // Fields go on over several paragraphs: whether each shows its words, and where they lead.
        let mut fields: Vec<(String, bool, Option<Arc<str>>, bool)> = vec![];
        while at < to {
            let start = at;
            // Up to the end of the paragraph.
            let mut end = at;
            let mut mark = '\r';
            let mut letters: Vec<u16> = vec![];
            'para: while end < to {
                let Some(piece) = self.piece(end) else {
                    // A hole in the text: go on with what comes after it.
                    match self.pieces.iter().find(|p| p.from > end) { Some(p) if p.from < to && letters.is_empty() => { end = p.from; at = end; continue } _ => { end = to; break } }
                };
                let stop = piece.to.min(to);
                let bytes = cut(&self.main, piece.at + ((end - piece.from) << piece.wide as usize), (stop - end) << piece.wide as usize);
                let wide = piece.wide;
                for i in 0..stop - end {
                    let unit = if wide { u16_at(bytes, i * 2) as u16 } else { bytes.get(i).copied().unwrap_or(0) as u16 };
                    letters.push(unit);
                    if matches!(unit, 13 | 7 | 12) || letters.len() > 4 << 20 {
                        mark = char::from_u32(unit as u32).unwrap_or('\r');
                        end += i + 1;
                        break 'para;
                    }
                }
                end = stop;
            }
            if letters.is_empty() {
                break;
            }
            let ended = matches!(letters.last(), Some(13 | 7 | 12));
            let last = at + letters.len() - 1;
            at = end.max(start + 1);
            // How the paragraph looks is kept with its last letter.
            let orders = self.place(last).map(|fc| self.run(&self.para_runs, fc, true).1.to_vec()).unwrap_or_default();
            let (mut kind, base) = self.style(u16_at(&orders, 0), 0);
            let own = cut(&orders, 2, usize::MAX);
            self.para(&mut kind, own);
            if let Some(more) = self.piece(last).and_then(|p| self.orders.get(p.orders)).cloned() {
                self.para(&mut kind, &more);
            }
            let inside = if kind.table { kind.depth.max(1) } else { 0 };
            if kind.row_end {
                levels.row(inside, row(own));
                continue;
            }
            let mut para = Para { look: self.looks.para(kind.look.clone()), level: if edge { 0 } else { kind.level }, ..Para::default() };
            let id = self.doc.paras.len() as u32;
            while self.names.last().is_some_and(|n| n.0 <= last) && !edge && depth == 0 {
                let (_, name) = self.names.pop().expect("just seen");
                self.doc.names.insert(name, id);
            }
            let count = letters.len() - ended as usize;
            let mut i = 0;
            let mut look = Letters::default();
            let mut shared = Arc::<Look>::default();
            let mut until = 0;
            let mut words: Vec<u16> = vec![];
            while i < count {
                let cp = start + i;
                if i >= until {
                    self.write(&mut para, &mut words, &look, &shared);
                    let Some((fc, piece)) = self.piece(cp).map(|p| (p.at + ((cp - p.from) << p.wide as usize), p)) else { break };
                    let (stop, orders) = self.run(&self.letter_runs, fc, false);
                    let steps = (stop.saturating_sub(fc) >> piece.wide as usize).max(1);
                    until = i.saturating_add(steps).min(piece.to - start);
                    look = Letters { look: base.clone(), ..Letters::default() };
                    self.letters(&mut look, orders, &base);
                    if let Some(more) = self.orders.get(piece.orders) {
                        self.letters(&mut look, more, &base);
                    }
                    look.look.link = fields.iter().rev().find_map(|f| f.2.clone());
                    shared = self.looks.letters(look.look.clone());
                }
                let unit = letters[i];
                i += 1;
                if let Some(field) = fields.last_mut().filter(|f| f.1) && !matches!(unit, 0x13..=0x15) {
                    // Between the first two marks a field says what it is.
                    if field.0.len() < 4000 {
                        field.0.push(char::from_u32(unit as u32).unwrap_or(' '));
                    }
                    continue;
                }
                match unit {
                    0x13 => {
                        self.write(&mut para, &mut words, &look, &shared);
                        if fields.len() < 100 {
                            fields.push((String::new(), true, None, false));
                        }
                        continue;
                    }
                    0x14 => {
                        if let Some(f) = fields.last_mut() {
                            f.1 = false;
                            let (link, thing) = rtf::leads(&f.0, edge);
                            f.2 = link;
                            f.3 = thing.is_some();
                            if let Some(thing) = thing {
                                para.put(thing, &shared);
                            }
                        }
                        until = i;
                        continue;
                    }
                    0x15 => {
                        self.write(&mut para, &mut words, &look, &shared);
                        fields.pop();
                        until = i;
                        continue;
                    }
                    _ => {}
                }
                if look.hidden || fields.iter().any(|f| f.1 || f.3) {
                    continue;
                }
                if unit >= 0x20 && !(look.special && matches!(unit, 0x28)) {
                    words.push(unit);
                    continue;
                }
                if unit == 9 {
                    words.push(9);
                    continue;
                }
                self.write(&mut para, &mut words, &look, &shared);
                match unit {
                    0x0B => para.push(LINE.encode_utf8(&mut [0; 4]), &shared),
                    0x0E if inside == 0 && !edge => {
                        // The rest stands in the next column.
                        if !para.text.is_empty() {
                            let first = Para { look: para.look.clone(), ..std::mem::take(&mut para) };
                            para.look = first.look.clone();
                            let block = self.doc.add(first);
                            levels.push(0, block);
                        }
                        levels.push(0, Block::ColumnBreak);
                    }
                    0x1E => para.push("\u{2011}", &shared),
                    0x1F => para.push("\u{ad}", &shared),
                    0x28 => if let Some((font, c)) = look.symbol {
                        let text = c.to_string();
                        let real = symbols::mend(&self.font(font), &text).unwrap_or(text);
                        para.push(&real, &shared);
                    },
                    0x00 if edge => para.put(Thing::PageNumber, &shared),
                    0x01 if look.special => if let Some(shape) = look.place.and_then(|p| self.picture(p)) {
                        para.put(Thing::Shape(Shape { link: look.look.link.clone(), ..shape }.into()), &shared);
                    },
                    0x02 => if let Some((a, b)) = self.notes.remove(&cp).filter(|_| depth == 0) {
                        // Its place is taken before its text is read, so that notes keep their order.
                        let at = self.doc.notes.len();
                        self.doc.notes.push(vec![]);
                        self.doc.notes[at] = self.flow(a, b, false, depth + 1);
                        let up = self.looks.letters(Look { rise: Rise::Super, ..look.look.clone() });
                        para.put(Thing::Note(at as u32), &up);
                    },
                    0x08 => if let Some(shape) = self.anchors.get(&cp).copied().filter(|_| depth < 4).and_then(|a| self.drawing(a, edge, depth)) {
                        para.put(Thing::Shape(shape.into()), &shared);
                    },
                    _ => {}
                }
            }
            self.write(&mut para, &mut words, &look, &shared);
            if para.spans.is_empty() {
                // An empty line is as tall as its end says.
                let mut end = Letters { look: base.clone(), ..Letters::default() };
                if let Some(fc) = self.place(last) {
                    let orders = self.run(&self.letter_runs, fc, false).1.to_vec();
                    self.letters(&mut end, &orders, &base);
                }
                let look = self.looks.letters(end.look);
                para.push("", &look);
            }
            let first = para.look_at(0).clone();
            if !para.text.is_empty() || mark != '\r' && inside == 0 {
                para.marker = self.marker(&kind, &first).filter(|_| !para.text.is_empty());
            }
            let broken = mark == '\u{c}' && inside == 0;
            if !(broken && para.text.is_empty()) {
                let block = self.doc.add(para);
                levels.push(inside, block);
            }
            // The end of a section is the same mark; its section breaks the page itself.
            if broken && at < to {
                levels.push(0, Block::PageBreak);
            }
            if mark == '\u{7}' || kind.inner_cell {
                levels.cell(inside);
            }
        }
        levels.take()
    }

    fn write(&self, para: &mut Para, words: &mut Vec<u16>, look: &Letters, shared: &Arc<Look>) {
        if words.is_empty() {
            return;
        }
        // One byte a letter is the code page of Windows, except where Unicode has the same.
        let text: String = char::decode_utf16(words.drain(..)).map(|c| c.unwrap_or('\u{fffd}')).map(|c| if ('\u{80}'..'\u{a0}').contains(&c) { encoding_rs::WINDOWS_1252.decode_without_bom_handling(&[c as u8]).0.chars().next().unwrap_or(c) } else { c }).collect();
        match symbols::mend(&look.look.font, &text) {
            Some(real) => para.push(&real, &Arc::new(Look { font: "Arial".into(), ..(**shared).clone() })),
            None => para.push(&text, shared),
        }
    }

    // ---- pictures

    fn picture(&mut self, at: usize) -> Option<Shape> {
        let all = cut(&self.data, at, u32_at(&self.data, at) as usize);
        let head = u16_at(all, 4);
        let mut place = head;
        if u16_at(all, 6) == 0x66 {
            place += 1 + all.get(head).copied().unwrap_or(0) as usize;
        }
        let side = |goal: usize, scale: usize| twips(u16_at(all, goal) as i32) * match u16_at(all, scale) { 0 => 1.0, n => n as f32 / 1000.0 };
        let (w, h) = (side(0x1C, 0x20), side(0x1E, 0x22));
        let mut shape = Shape::default();
        let mut source = None;
        for r in escher::records(cut(all, place, usize::MAX)) {
            if r.kind == 0xF004 {
                shape = escher::art(r.body).shape([0.0, 0.0, w, h], &plain_colour, &|_| None);
            } else {
                source = source.or_else(|| escher::bytes_of(r.whole));
            }
        }
        if w < 0.5 || h < 0.5 {
            return None;
        }
        (shape.w, shape.h, shape.line) = (w, h, None);
        shape.fill = super::Fill::None;
        // A picture that can't be drawn still has its place.
        shape.picture = Some(self.doc.picture(source.unwrap_or_else(|| super::Source::Bytes(Arc::new([])))));
        Some(shape)
    }

    fn drawing(&mut self, (id, area, how): (u32, [f32; 4], usize), edge: bool, depth: usize) -> Option<Shape> {
        let drawings = std::mem::take(&mut self.drawings);
        // Each drawing has a byte before it that says whether it is for the text or for the heads.
        let mut at = 0;
        let mut found = None;
        while at < drawings.len() && found.is_none() {
            let one = escher::records(cut(&drawings, at + 1, usize::MAX)).next()?;
            at += 1 + one.whole.len().max(8);
            found = search(one.body, id, 0).map(|body| self.build(body, area, edge, depth, 0));
        }
        self.drawings = drawings;
        let mut shape = found?;
        (shape.x, shape.y) = (0.0, 0.0);
        let from = |n: usize| match n { 0 => From::Margin, 1 => From::Page, _ => From::Text };
        shape.place = Place {
            beside: match how >> 5 & 15 { 1 => Beside::Below, 3 if how & 0x4000 != 0 => Beside::Behind, 3 => Beside::Front, _ => Beside::Around },
            across: (from(how >> 1 & 3), At::Off(area[0])),
            down: (from(how >> 3 & 3), At::Off(area[1])),
            gap: [0.0, 9.0, 0.0, 9.0],
        };
        Some(shape)
    }

    fn build(&mut self, body: &[u8], area: [f32; 4], edge: bool, depth: usize, below: usize) -> Shape {
        let holds: Vec<_> = escher::records(body).filter(|r| matches!(r.kind, 0xF003 | 0xF004)).collect();
        if holds.is_empty() {
            let art = escher::art(body);
            if let Some(n) = art.get(0x104) && !self.shown.contains_key(&n) && let Some(Some(source)) = (n as usize).checked_sub(1).and_then(|n| self.pictures.get(n)) {
                let id = self.doc.picture(source.clone());
                self.shown.insert(n, id);
            }
            let mut shape = art.shape(area, &plain_colour, &|n| self.shown.get(&n).copied());
            if !art.is_line() && let Some((a, b)) = art.text.and_then(|t| (u32_at(t, 0) as usize >> 16).checked_sub(1)).and_then(|n| self.boxes.get(n)).copied() {
                let blocks = self.flow(a, b.saturating_sub(1), edge, depth + 1);
                shape.text = Some(Frame { blocks, pad: art.pad(), stand: match art.get(0x87) { Some(1 | 4) => Stand::Middle, Some(2 | 5) => Stand::Bottom, _ => Stand::Top }, wrap: art.wraps(), ..Frame::default() });
            }
            return shape;
        }
        // The first one in a group says how large the group is.
        let space = escher::art(holds[0].body).space.unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let kids = holds.iter().skip(1).take(if below > 8 { 0 } else { 2000 }).map(|r| {
            let own = if r.kind == 0xF004 { escher::art(r.body) } else { escher::first(r.body, 0xF004).map(escher::art).unwrap_or_default() };
            let place = escher::within(own.child.unwrap_or(space), space, [0.0, 0.0, area[2], area[3]]);
            let kid = self.build(r.body, place, edge, depth, below + 1);
            Arc::new(Shape { x: place[0], y: place[1], ..kid })
        }).collect();
        Shape { x: area[0], y: area[1], w: area[2].clamp(0.0, 5000.0), h: area[3].clamp(0.0, 5000.0), kids, ..Shape::default() }
    }
}

/// The container of a shape, or of the group whose own number it is.
fn search(body: &[u8], id: u32, depth: usize) -> Option<&[u8]> {
    if depth > 12 {
        return None;
    }
    escher::records(body).filter(|r| r.holds).find_map(|r| match r.kind {
        0xF004 => (escher::art(r.body).id == id).then_some(r.body),
        0xF003 if escher::first(r.body, 0xF004).is_some_and(|b| escher::art(b).id == id) => Some(r.body),
        _ => search(r.body, id, depth + 1),
    })
}

fn numbers(kind: u8) -> Numbers {
    match kind { 1 => Numbers::Roman, 2 => Numbers::SmallRoman, 3 => Numbers::Upper, 4 => Numbers::Lower, 5 => Numbers::Ordinal, 22 => Numbers::Padded, 23 | 255 => Numbers::None, _ => Numbers::Plain }
}

fn step(b: &[u8], at: &mut usize) -> Step {
    let head = cut(b, *at, 28);
    let (letters, para) = (head.get(24).copied().unwrap_or(0) as usize, head.get(25).copied().unwrap_or(0) as usize);
    let count = u16_at(b, *at + 28 + letters + para);
    let start = *at + 28;
    *at = (start + para + letters + 2 + count * 2).min(b.len());
    Step { start: u32_at(head, 0).min(1 << 30), kind: head.get(4).copied().unwrap_or(0), para: cut(b, start, para).to_vec(), letters: cut(b, start + para, letters).to_vec(), text: (0..count.min(64)).map(|i| u16_at(b, start + para + letters + 2 + i * 2) as u16).collect() }
}

fn shape_section(section: &mut Section, orders: &[u8]) {
    for (code, b) in sprms(orders) {
        let (v, n) = (b.first().copied().unwrap_or(0), twips(i16_at(b, 0)));
        match code {
            0x3009 => section.same_page = v == 0,
            0xB01F => section.width = twips(u16_at(b, 0) as i32),
            0xB020 => section.height = twips(u16_at(b, 0) as i32),
            0xB021 => section.margin[3] = n,
            0xB022 => section.margin[1] = n,
            0x9023 => section.margin[0] = n,
            0x9024 => section.margin[2] = n,
            0xB017 => section.head_at = n,
            0xB018 => section.foot_at = n,
            0x500B => section.columns = u16_at(b, 0) + 1,
            0x900C => section.gap = n,
            0x300A => section.first_differs = v != 0,
            0x3011 if v == 0 => section.number_from = None,
            0x501C | 0x7044 => section.number_from = Some(u16_at(b, 0) as u32),
            0x300E => section.numbers = numbers(v),
            _ => {}
        }
    }
}

/// What the end of a row says about it.
fn row(orders: &[u8]) -> Line {
    let mut line = Line { pad: [0.0, 5.4, 0.0, 5.4], ..Line::default() };
    let mut around: [Option<Border>; 6] = [None; 6];
    let shades = |line: &mut Line, b: &[u8], size: usize, from: usize| {
        for (i, s) in b.chunks_exact(size).enumerate() {
            if let Some(c) = line.cells.get_mut(from + i) {
                c.fill = shade(s).or(c.fill);
            }
        }
    };
    for (code, b) in sprms(orders) {
        let (v, n) = (b.first().copied().unwrap_or(0), i16_at(b, 0));
        match code {
            0x5400 | 0x548A => line.align = match v { 1 => Align::Centre, 2 => Align::Right, _ => Align::Left },
            0x9407 => (line.height, line.exact) = (twips(n.abs()).min(5000.0), n < 0),
            0x3404 => line.head = v != 0,
            0x9602 => (line.pad[1], line.pad[3]) = (twips(n).clamp(0.0, 100.0), twips(n).clamp(0.0, 100.0)),
            0xD608 => {
                let count = (v as usize).min(MOST_CELLS);
                line.left = twips(i16_at(b, 1));
                line.cells = (0..count).map(|i| {
                    let about = cut(b, 1 + (v as usize + 1) * 2 + i * 20, 20);
                    let how = u16_at(about, 0);
                    let side = |k: usize| border(cut(about, 4 + k * 4, 4));
                    Plan { right: twips(i16_at(b, 3 + i * 2)), before: how & 2 != 0 && how & 1 == 0, above: how & 0x60 == 0x20, fill: None, borders: [side(0), side(3), side(2), side(1)], stand: match how >> 7 & 3 { 1 => Stand::Middle, 2 => Stand::Bottom, _ => Stand::Top } }
                }).collect();
            }
            0xD605 | 0xD613 => {
                let size = if code == 0xD605 { 4 } else { 8 };
                for (slot, b) in around.iter_mut().zip(b.chunks_exact(size)) {
                    *slot = border(b);
                }
            }
            0xD609 => shades(&mut line, b, 2, 0),
            0xD612 => shades(&mut line, b, 10, 0),
            0xD616 => shades(&mut line, b, 10, 22),
            0xD60C => shades(&mut line, b, 10, 44),
            0xD620 | 0xD62F => {
                let edge = border(cut(b, 3, 8));
                let sides = b.get(2).copied().unwrap_or(0);
                for i in v as usize..b.get(1).copied().unwrap_or(0) as usize {
                    if let Some(c) = line.cells.get_mut(i) {
                        for (bit, slot) in [(1, 0), (2, 3), (4, 2), (8, 1)] {
                            if sides & bit != 0 {
                                c.borders[slot] = edge;
                            }
                        }
                    }
                }
            }
            0xD634 => for (bit, slot) in [(1, 0), (2, 3), (4, 2), (8, 1)] {
                if b.get(2).is_some_and(|s| s & bit != 0) {
                    line.pad[slot] = twips(i16_at(b, 4)).clamp(0.0, 100.0);
                }
            },
            0xD62C => for i in v as usize..b.get(1).copied().unwrap_or(0) as usize {
                if let Some(c) = line.cells.get_mut(i) {
                    c.stand = match b.get(2) { Some(1) => Stand::Middle, Some(2) => Stand::Bottom, _ => Stand::Top };
                }
            },
            _ => {}
        }
    }
    let last = line.cells.len().saturating_sub(1);
    // Top, left, bottom, right, then the lines between rows and between columns.
    for (i, c) in line.cells.iter_mut().enumerate() {
        let usual = [around[0].or(around[4]), if i == last { around[3] } else { around[5] }, around[2].or(around[4]), if i == 0 { around[1] } else { around[5] }];
        for (slot, b) in c.borders.iter_mut().zip(usual) {
            *slot = slot.or(b);
        }
    }
    line
}
