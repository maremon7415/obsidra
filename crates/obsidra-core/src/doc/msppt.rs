//! PowerPoint's old slides (97 to 2003).

use crate::t;
use super::escher::{self, Art, first, plain_colour, records};
use super::ole::{Ole, cut, i16_at, i32_at, u16_at, u32_at};
use super::pptx::words;
use super::{Align, Block, Deck, Fill, Frame, LINE, Look, Looks, Marker, Para, ParaLook, Read, Rgb, Rise, Slide, Source, Spacing, Stand, Trouble, Under, symbols};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const MOST_SLIDES: usize = 5000;
/// Shapes on one slide.
const MOST: usize = 5000;

/// Lengths in the old files, 576 to an inch.
fn points(n: i32) -> f32 {
    n as f32 / 8.0
}

/// How the text of one level looks. What is not said stays as it was below.
#[derive(Clone, Default)]
struct Level {
    look: Look,
    /// By its place in the colours of the slide.
    ink: Option<u32>,
    align: Align,
    bullet: Option<bool>,
    sign: Option<char>,
    bullet_font: Option<usize>,
    bullet_ink: Option<u32>,
    bullet_size: Option<i32>,
    own_font: bool,
    own_ink: bool,
    own_size: bool,
    left: Option<f32>,
    first: Option<f32>,
    line: i32,
    before: i32,
    after: i32,
}

/// Reads words of two or four bytes one after another.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn two(&mut self) -> usize {
        let v = u16_at(self.0, 0);
        self.0 = cut(self.0, 2, usize::MAX);
        v
    }

    fn four(&mut self) -> u32 {
        let v = u32_at(self.0, 0);
        self.0 = cut(self.0, 4, usize::MAX);
        v
    }
}

fn para_orders(b: &mut Bytes, to: &mut Level) {
    let mask = b.four();
    let has = |bit: u32| mask >> bit & 1 == 1;
    if mask & 15 != 0 {
        let flags = b.two();
        if has(0) {
            to.bullet = Some(flags & 1 != 0);
        }
        for (bit, slot) in [(1, &mut to.own_font), (2, &mut to.own_ink), (3, &mut to.own_size)] {
            if has(bit) {
                *slot = flags >> bit & 1 == 1;
            }
        }
    }
    if has(7) {
        to.sign = char::from_u32(b.two() as u32);
    }
    if has(4) {
        to.bullet_font = Some(b.two());
    }
    if has(6) {
        to.bullet_size = Some(b.two() as i16 as i32);
    }
    if has(5) {
        to.bullet_ink = Some(b.four());
    }
    if has(11) {
        to.align = match b.two() { 1 => Align::Centre, 2 => Align::Right, 3..=6 => Align::Justify, _ => Align::Left };
    }
    for (bit, slot) in [(12, &mut to.line), (13, &mut to.before), (14, &mut to.after)] {
        if has(bit) {
            *slot = b.two() as i16 as i32;
        }
    }
    if has(8) {
        to.left = Some(points(b.two() as i16 as i32));
    }
    if has(10) {
        to.first = Some(points(b.two() as i16 as i32));
    }
    if has(15) {
        b.two();
    }
    if has(20) {
        for _ in 0..b.two().min(200) {
            b.four();
        }
    }
    if has(16) {
        b.two();
    }
    if mask >> 17 & 7 != 0 {
        b.two();
    }
    if has(21) {
        b.two();
    }
}

fn letter_orders(b: &mut Bytes, to: &mut Level, fonts: &[Arc<str>]) {
    let mask = b.four();
    let has = |bit: u32| mask >> bit & 1 == 1;
    if mask & 0xFFFF != 0 {
        let flags = b.two();
        if has(0) {
            to.look.bold = flags & 1 != 0;
        }
        if has(1) {
            to.look.italic = flags & 2 != 0;
        }
        if has(2) {
            to.look.under = if flags & 4 != 0 { Under::Single } else { Under::None };
        }
    }
    if has(16) {
        let n = b.two();
        to.look.font = fonts.get(n).cloned().unwrap_or_else(|| to.look.font.clone());
    }
    for bit in [21, 22, 23] {
        if has(bit) {
            b.two();
        }
    }
    if has(17) {
        to.look.size = (b.two() as f32).clamp(1.0, 400.0);
    }
    if has(18) {
        to.ink = Some(b.four());
    }
    if has(19) {
        to.look.rise = match b.two() as i16 { 0 => Rise::None, n if n > 0 => Rise::Super, _ => Rise::Sub };
    }
}

/// The five levels for each kind of text.
type Patterns = HashMap<usize, Vec<Level>>;

fn patterns(body: &[u8], fonts: &[Arc<str>], below: &Patterns) -> Patterns {
    let mut out = below.clone();
    let mut all: Vec<_> = records(body).filter(|r| r.kind == 0x0FA3 && r.instance < 9).collect();
    // The narrower kinds of text begin as the body and the title do.
    all.sort_by_key(|r| r.instance);
    for r in all {
        let base = match r.instance { 5 | 7 | 8 => 1, 6 => 0, n => n };
        let mut levels = out.get(&base).cloned().unwrap_or_else(|| vec![Level::default(); 5]);
        levels.resize(5, Level::default());
        let mut b = Bytes(cut(r.body, 2, usize::MAX));
        for i in 0..u16_at(r.body, 0).min(5) {
            let at = if r.instance >= 5 { b.two().min(4) } else { i };
            if i > 0 && r.instance < 5 {
                // Each level says only what differs from the one above it.
                levels[at] = levels[at - 1].clone();
            }
            para_orders(&mut b, &mut levels[at]);
            letter_orders(&mut b, &mut levels[at], fonts);
        }
        out.insert(r.instance, levels);
    }
    out
}

/// Text with its looks, as records that follow each other.
#[derive(Clone, Default)]
struct Words {
    kind: usize,
    units: Vec<u16>,
    styles: Vec<u8>,
    /// Places where the number of the slide belongs.
    numbers: Vec<usize>,
    links: Vec<(usize, usize, u32)>,
}

fn all_words<'a>(from: impl Iterator<Item = escher::Record<'a>>) -> Vec<Words> {
    let mut out: Vec<Words> = vec![];
    let mut link = 0;
    for r in from {
        if r.kind == 0x0F9F {
            out.push(Words { kind: u32_at(r.body, 0) as usize, ..Words::default() });
            continue;
        }
        let Some(now) = out.last_mut() else { continue };
        match r.kind {
            0x0FA0 => now.units = r.body.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect(),
            0x0FA8 => now.units = r.body.iter().map(|b| *b as u16).collect(),
            0x0FA1 => now.styles = r.body.to_vec(),
            0x0FD8 => now.numbers.push(u32_at(r.body, 0) as usize),
            0x0FF2 => link = first(r.body, 0x0FF3).map_or(0, |a| u32_at(a, 4)),
            0x0FDF => now.links.push((u32_at(r.body, 0) as usize, u32_at(r.body, 4) as usize, link)),
            _ => {}
        }
    }
    out
}

struct Reader<'a> {
    deck: Deck,
    looks: Looks,
    fonts: Vec<Arc<str>>,
    pictures: Vec<Option<Source>>,
    shown: HashMap<u32, u32>,
    links: HashMap<u32, Arc<str>>,
    /// Where each object of the file begins.
    places: HashMap<u32, usize>,
    main: &'a [u8],
}

struct Page<'a> {
    inks: [Rgb; 8],
    patterns: &'a Patterns,
    said: Vec<Words>,
    number: u32,
    own: bool,
}

impl Page<'_> {
    /// Colours of shapes.
    fn ink(&self, v: u32) -> Rgb {
        if v & 0x0800_0000 != 0 { self.inks[(v & 7) as usize] } else { plain_colour(v) }
    }

    /// Colours of text, which say it differently.
    fn text_ink(&self, v: u32) -> Option<Rgb> {
        match v >> 24 { n @ 0..=7 => Some(self.inks[n as usize]), 0xFE => Some(plain_colour(v)), _ => None }
    }
}

pub fn read(path: &Path) -> Read<Deck> {
    let ole = Ole::open(path)?;
    if ole.locked() || ole.has("EncryptedSummary") {
        return Err(Trouble::Locked);
    }
    let main = ole.read("PowerPoint Document").ok_or(Trouble::Damaged)?;
    let user = ole.read("Current User").unwrap_or_default();
    if u32_at(&user, 12) == 0xF3D1_C4DF {
        return Err(Trouble::Locked);
    }
    let pictures = ole.read("Pictures").unwrap_or_default();
    drop(ole);
    // Every time it was saved, a list of the objects that changed was added; the newest counts.
    let mut places = HashMap::new();
    let mut edit = u32_at(&user, 16) as usize;
    let mut document = None;
    for _ in 0..1000 {
        if u16_at(&main, edit + 2) != 0x0FF5 {
            break;
        }
        document = document.or(Some(u32_at(&main, edit + 24)));
        let list = u32_at(&main, edit + 20) as usize;
        let b = cut(&main, list + 8, u32_at(&main, list + 4) as usize);
        let mut at = 0;
        while at + 4 <= b.len() {
            let head = u32_at(b, at);
            for i in 0..head >> 20 {
                at += 4;
                if at + 4 <= b.len() {
                    places.entry((head & 0xF_FFFF) + i).or_insert(u32_at(b, at) as usize);
                }
            }
            at += 4;
        }
        match u32_at(&main, edit + 16) as usize { 0 => break, before if before < edit => edit = before, _ => break }
    }
    let known = document.and_then(|d| places.get(&d)).and_then(|at| records(cut(&main, *at, usize::MAX)).next()).filter(|r| r.kind == 0x03E8);
    // A file whose list is lost still has its document in it.
    let document = known.or_else(|| records(&main).find(|r| r.kind == 0x03E8)).ok_or(Trouble::Damaged)?.body;

    let mut deck = Deck::default();
    if let Some(about) = first(document, 0x03E9) {
        (deck.width, deck.height) = (points(i32_at(about, 0)), points(i32_at(about, 4)));
    }
    let around = first(document, 0x03F2).unwrap_or_default();
    let fonts: Vec<Arc<str>> = first(around, 0x07D5).into_iter().flat_map(records).filter(|r| r.kind == 0x0FB7).map(|r| encoding_rs::UTF_16LE.decode_without_bom_handling(cut(r.body, 0, 64)).0.split('\0').next().unwrap_or_default().into()).collect();
    let mut links = HashMap::new();
    for r in first(document, 0x0409).into_iter().flat_map(records).filter(|r| r.kind == 0x0FD7) {
        let id = first(r.body, 0x0FD3).map_or(0, |b| u32_at(b, 0));
        let text = |instance: usize| records(r.body).find(|t| t.kind == 0x0FBA && t.instance == instance).map(|t| encoding_rs::UTF_16LE.decode_without_bom_handling(t.body).0.into_owned());
        if let Some(to) = text(1).filter(|t| !t.is_empty()) {
            links.insert(id, to.into());
        }
    }
    let group = first(document, 0x040B).and_then(|d| first(d, 0xF000)).unwrap_or_default();
    let mut reader = Reader { deck, looks: Looks::default(), pictures: escher::pictures(group, &pictures), shown: HashMap::new(), links, places, main: &main, fonts };
    drop(pictures);
    reader.all(document, around);
    Ok(reader.deck.finish(path))
}

impl<'a> Reader<'a> {
    fn object(&self, id: u32) -> Option<escher::Record<'a>> {
        records(cut(self.main, *self.places.get(&id)?, usize::MAX)).next()
    }

    fn all(&mut self, document: &'a [u8], around: &[u8]) {
        let list = |instance: usize| records(document).find(|r| r.kind == 0x0FF0 && r.instance == instance).map_or(&[][..], |r| r.body);
        let basic = patterns(around, &self.fonts, &Patterns::new());
        // Masters by the number that slides know them by.
        let masters: HashMap<u32, escher::Record> = records(list(1)).filter(|r| r.kind == 0x03F3).filter_map(|r| Some((u32_at(r.body, 12), self.object(u32_at(r.body, 0))?))).collect();
        let known: HashMap<u32, Patterns> = masters.iter().map(|(id, m)| (*id, patterns(m.body, &self.fonts, &basic))).collect();
        let notes: HashMap<u32, u32> = records(list(2)).filter(|r| r.kind == 0x03F3).map(|r| (u32_at(r.body, 12), u32_at(r.body, 0))).collect();

        let mut slides: Vec<(u32, Vec<escher::Record>)> = vec![];
        for r in records(list(0)) {
            if r.kind == 0x03F3 {
                slides.push((u32_at(r.body, 0), vec![]));
            } else if let Some(last) = slides.last_mut() {
                last.1.push(r);
            }
        }
        slides.truncate(MOST_SLIDES);
        let mut lost = false;
        for (at, (id, said)) in slides.into_iter().enumerate() {
            let Some(slide) = self.object(id).filter(|r| r.kind == 0x03EE) else {
                lost = true;
                continue;
            };
            let about = first(slide.body, 0x03EF).unwrap_or_default();
            let (master, flags) = (u32_at(about, 12), u16_at(about, 20));
            // A master for titles has a master of its own, which has the patterns.
            let direct = masters.get(&master);
            let above = direct.filter(|m| m.kind == 0x03EE).map(|m| u32_at(first(m.body, 0x03EF).unwrap_or_default(), 12));
            let mut chain: Vec<&[u8]> = vec![slide.body];
            chain.extend(direct.map(|m| m.body));
            chain.extend(above.and_then(|a| masters.get(&a)).map(|m| m.body));
            let patterns = known.get(&above.unwrap_or(master)).unwrap_or(&basic);
            let scheme = |body: &[u8]| records(body).find(|r| r.kind == 0x07F0 && r.instance == 1).map(|r| std::array::from_fn(|i| plain_colour(u32_at(r.body, i * 4))));
            let usual = [[255; 3], [0; 3], [128; 3], [0; 3], [0, 204, 153], [51, 51, 204], [204, 204, 255], [178; 3]];
            let inks = if flags & 2 == 0 { scheme(slide.body) } else { None }.or_else(|| chain.iter().skip(1).find_map(|b| scheme(b))).or_else(|| scheme(slide.body)).unwrap_or(usual);
            let mut page = Page { inks, patterns, said: all_words(said.into_iter()), number: at as u32 + 1, own: false };
            let mut out = Slide { shapes: vec![], back: Fill::Solid(inks[0], 1.0), notes: vec![], hidden: first(slide.body, 0x03F9).is_some_and(|b| u16_at(b, 10) & 4 != 0), title: String::new() };

            // The background is a shape beside the others.
            let from = if flags & 4 != 0 { 1 } else { 0 };
            for body in chain.iter().skip(from) {
                let Some(back) = drawing(body).and_then(|d| first(d, 0xF004)) else { continue };
                let art = escher::art(back);
                self.learn(&art);
                let shown = &self.shown;
                match art.fill(&|v| page.ink(v), true, &|n| shown.get(&n).copied()) {
                    Fill::None => {}
                    found => {
                        out.back = found;
                        break;
                    }
                }
            }
            if flags & 1 != 0 {
                for body in chain.iter().skip(1).rev() {
                    self.shapes(body, &page, &mut out);
                }
            }
            page.own = true;
            self.shapes(slide.body, &page, &mut out);
            let note = u32_at(about, 16);
            if note != 0 && let Some(n) = notes.get(&note).and_then(|id| self.object(*id)) {
                let mut found = vec![];
                collect(n.body, &mut found, 0);
                let look = self.looks.letters(Look { size: 12.0, ..Look::default() });
                for w in found.into_iter().filter(|w| w.kind == 2) {
                    for line in String::from_utf16_lossy(&w.units).split('\r').take(2000) {
                        let mut para = Para::default();
                        para.push(&line.replace('\u{b}', "\u{2028}"), &look);
                        out.notes.push(self.deck.doc.add(para));
                    }
                }
            }
            self.deck.slides.push(out);
        }
        if lost {
            self.deck.doc.trouble = Some(t!("This file is damaged. Some slides are missing."));
        }
    }

    /// Takes the picture of a shape into the document when it is used first.
    fn learn(&mut self, art: &Art) {
        for key in [0x104, 0x186] {
            if let Some(n) = art.get(key) && !self.shown.contains_key(&n) && let Some(Some(source)) = (n as usize).checked_sub(1).and_then(|n| self.pictures.get(n)) {
                let id = self.deck.doc.picture(source.clone());
                self.shown.insert(n, id);
            }
        }
    }

    fn shapes(&mut self, body: &[u8], page: &Page, out: &mut Slide) {
        let whole = [0.0, 0.0, self.deck.width, self.deck.height];
        for group in drawing(body).into_iter().flat_map(records).filter(|r| r.kind == 0xF003) {
            // The first one only says that this is the whole slide.
            for r in records(group.body).skip(1) {
                self.shape(&r, page, out, whole, whole, 0);
            }
        }
    }

    fn shape(&mut self, r: &escher::Record, page: &Page, out: &mut Slide, space: [f32; 4], area: [f32; 4], depth: usize) {
        if depth > 12 || out.shapes.len() > MOST {
            return;
        }
        let group = r.kind == 0xF003;
        let Some(body) = (if group { first(r.body, 0xF004) } else { (r.kind == 0xF004).then_some(r.body) }) else { return };
        let art = escher::art(body);
        let place = match (art.child, art.anchor) {
            (Some(child), _) => escher::within(child, space, area),
            // Top, left, right, bottom.
            (None, Some(b)) => {
                let side = |i: usize| points(if b.len() >= 16 { i32_at(b, i * 4) } else { i16_at(b, i * 2) });
                [side(1), side(0), side(2) - side(1), side(3) - side(0)]
            }
            _ => return,
        };
        if group {
            let inner = art.space.unwrap_or(space);
            for r in records(r.body).skip(1) {
                self.shape(&r, page, out, inner, place, depth + 1);
            }
            return;
        }
        let kind = art.data.and_then(|d| first(d, 0x0BC3)).map(|p| p.get(4).copied().unwrap_or(0));
        // On masters, places for text are only patterns.
        if !page.own && kind.is_some() {
            return;
        }
        self.learn(&art);
        let shown = &self.shown;
        let mut shape = art.shape(place, &|v| page.ink(v), &|n| shown.get(&n).copied());
        if matches!(art.kind, 202) || kind.is_some() {
            // Text boxes have neither ground nor line unless they say so.
            if art.get(0x1BF).is_none() { shape.fill = Fill::None }
            if art.get(0x1FF).is_none() { shape.line = None }
        }
        let words_here = art.text.and_then(|t| {
            let at = first(t, 0x0F9E).map(|b| u32_at(b, 0) as usize);
            at.and_then(|i| page.said.get(i).cloned()).or_else(|| all_words(records(t)).into_iter().next())
        });
        if let Some(link) = art.data.and_then(|d| first(d, 0x0FF2)).and_then(|i| first(i, 0x0FF3)).and_then(|a| self.links.get(&u32_at(a, 4))) {
            shape.link = Some(link.clone());
        }
        if let Some(found) = words_here.filter(|w| !w.units.is_empty()) {
            let blocks = self.text(&found, page);
            if matches!(found.kind, 0 | 6) && out.title.is_empty() && page.own {
                out.title = words(&self.deck.doc, &blocks);
            }
            let stand = match art.get(0x87) { Some(1 | 4) => Stand::Middle, Some(2 | 5 | 7 | 9) => Stand::Bottom, None if matches!(found.kind, 0 | 6) => Stand::Middle, _ => Stand::Top };
            shape.text = Some(Frame { blocks, pad: art.pad(), stand, wrap: art.wraps(), ..Frame::default() });
        }
        if shape.text.is_none() && kind.is_some() && shape.picture.is_none() && shape.fill == Fill::None {
            return;
        }
        out.shapes.push(Arc::new(shape));
    }

    fn text(&mut self, said: &Words, page: &Page) -> Vec<Block> {
        let usual = vec![Level::default(); 5];
        let levels = page.patterns.get(&said.kind).or_else(|| page.patterns.get(&match said.kind { 5 | 7 | 8 => 1, 6 => 0, _ => 4 })).unwrap_or(&usual).clone();
        let count = said.units.len();
        // Two lists: how paragraphs look, and how letters look, each with how far it goes.
        let mut b = Bytes(&said.styles);
        let mut paras: Vec<(usize, usize, Vec<u8>)> = vec![];
        let mut letters: Vec<(usize, Vec<u8>)> = vec![];
        let mut at = 0;
        while at <= count && b.0.len() >= 10 {
            at = at.saturating_add(b.four().max(1) as usize);
            let level = b.two().min(4);
            let before = b.0;
            para_orders(&mut b, &mut Level::default());
            paras.push((at, level, cut(before, 0, before.len() - b.0.len()).to_vec()));
        }
        at = 0;
        while at <= count && b.0.len() >= 8 {
            at = at.saturating_add(b.four().max(1) as usize);
            let before = b.0;
            letter_orders(&mut b, &mut Level::default(), &[]);
            letters.push((at, cut(before, 0, before.len() - b.0.len()).to_vec()));
        }
        let mut out = vec![];
        let mut start = 0;
        for line in said.units.split(|u| *u == 13).take(20_000) {
            let (_, level, orders) = paras.get(paras.partition_point(|p| p.0 <= start)).cloned().unwrap_or((0, 0, vec![]));
            let mut now = levels.get(level).cloned().unwrap_or_default();
            if !orders.is_empty() {
                para_orders(&mut Bytes(&orders), &mut now);
            }
            let mut para = Para::default();
            let mut at = start;
            let end = start + line.len();
            loop {
                let (stop, orders) = letters.get(letters.partition_point(|l| l.0 <= at)).cloned().unwrap_or((usize::MAX, vec![]));
                let link = said.links.iter().find(|l| l.0 <= at && at < l.1);
                let next = said.links.iter().flat_map(|l| [l.0, l.1]).filter(|p| *p > at).min().unwrap_or(usize::MAX);
                let stop = stop.min(next).min(end);
                let mut one = now.clone();
                if !orders.is_empty() {
                    letter_orders(&mut Bytes(&orders), &mut one, &self.fonts);
                }
                let mut look = one.look;
                look.colour = one.ink.and_then(|v| page.text_ink(v)).or(Some(page.inks[1]));
                if let Some(to) = link.and_then(|l| self.links.get(&l.2)) {
                    look.link = Some(to.clone());
                    (look.under, look.colour) = (Under::Single, Some(page.inks[6]));
                }
                let mut text = String::new();
                for (i, c) in char::decode_utf16(said.units[at..stop].iter().copied()).map(|c| c.unwrap_or('\u{fffd}')).enumerate() {
                    match c {
                        '\u{b}' => text.push(LINE),
                        '*' if said.numbers.contains(&(at + i)) => text += &page.number.to_string(),
                        c => text.push(c),
                    }
                }
                let mended = symbols::mend(&look.font, &text);
                if mended.is_some() {
                    look.font = "Arial".into();
                }
                para.push(&mended.unwrap_or(text), &self.looks.letters(look));
                at = stop;
                if at >= end {
                    break;
                }
            }
            let first = para.look_at(0).clone();
            let space = |n: i32| if n >= 0 { first.size * 1.2 * n as f32 / 100.0 } else { points(-n) };
            let (left, begin) = (now.left.unwrap_or(0.0), now.first.unwrap_or(0.0));
            if now.bullet == Some(true) && !para.text.is_empty() {
                let mut look = (*first).clone();
                (look.under, look.link) = (Under::None, None);
                if now.own_ink {
                    look.colour = now.bullet_ink.and_then(|v| page.text_ink(v)).or(look.colour);
                }
                if now.own_size {
                    look.size = match now.bullet_size { Some(n @ 25..=400) => look.size * n as f32 / 100.0, Some(n) if n < 0 => -n as f32, _ => look.size };
                }
                let sign = now.sign.unwrap_or('•').to_string();
                let font = now.bullet_font.filter(|_| now.own_font).and_then(|f| self.fonts.get(f)).cloned().unwrap_or_else(|| look.font.clone());
                let mended = symbols::mend(&font, &sign);
                look.font = if mended.is_some() { "Arial".into() } else { font };
                para.marker = Some(Marker { text: mended.unwrap_or(sign), look: self.looks.letters(look), right: false });
            }
            para.look = self.looks.para(ParaLook {
                align: now.align,
                left,
                first: begin - left,
                before: space(now.before),
                after: space(now.after),
                line: match now.line { 0 => Spacing::Times(1.0), n if n < 0 => Spacing::Exact(points(-n)), n => Spacing::Times((n as f32 / 100.0).clamp(0.2, 10.0)) },
                ..ParaLook::default()
            });
            out.push(self.deck.doc.add(para));
            start = end + 1;
        }
        out
    }
}

/// The drawing of a slide.
fn drawing(body: &[u8]) -> Option<&[u8]> {
    first(first(body, 0x040C)?, 0xF002)
}

fn collect(body: &[u8], out: &mut Vec<Words>, depth: usize) {
    if depth > 12 {
        return;
    }
    out.extend(all_words(records(body)));
    for r in records(body).filter(|r| r.holds || r.kind == 0xF00D) {
        collect(r.body, out, depth + 1);
    }
}
