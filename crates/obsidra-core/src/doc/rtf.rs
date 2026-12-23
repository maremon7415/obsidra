//! Rich Text Format: braces, words behind backslashes, and text in the code page of the font.

use crate::t;
use super::rows::{Levels, Line, MOST_CELLS, Plan};
use super::shape::{self, At, Beside, From, Place};
use super::{Align, Block, Border, Caps, Doc, Fill, Frame, LINE, Look, Looks, Marker, Numbers, Para, ParaLook, Read, Rgb, Rise, Section, Shape, Source, Spacing, Stand, Stroke, Tab, Thing, Trouble, Under, html, symbols};
use encoding_rs::Encoding;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const MOST: u64 = 512 << 20;
/// Groups in groups; what is deeper still counts its braces.
const DEEP: usize = 400;

#[derive(Clone, Copy, PartialEq)]
enum To {
    Text,
    Nowhere,
    Fonts,
    Colours,
    Styles,
    Picture,
    Order,
    Bullet,
    Title,
    Name,
    ShapeName,
    ShapeValue,
}

/// Where the words of a field lead to, or what they count.
pub fn leads(order: &str, edge: bool) -> (Option<Arc<str>>, Option<Thing>) {
    let mut words = vec![];
    for (i, part) in order.split('"').enumerate() {
        if i % 2 == 1 { words.push(part) } else { words.extend(part.split_whitespace()) }
    }
    let link = match words.first().map(|w| w.to_uppercase()).as_deref() {
        Some("HYPERLINK") => {
            let inside = words.iter().position(|w| w.eq_ignore_ascii_case("\\l")).and_then(|i| words.get(i + 1));
            let out = words.get(1).filter(|w| !w.starts_with('\\'));
            match (out, inside) {
                (Some(out), Some(at)) => Some(format!("{out}#{at}").into()),
                (Some(out), None) => Some((*out).into()),
                (None, at) => at.map(|at| format!("#{at}").into()),
            }
        }
        Some("REF" | "PAGEREF") if words.contains(&"\\h") => words.get(1).map(|w| format!("#{w}").into()),
        Some("PAGE") if edge => return (None, Some(Thing::PageNumber)),
        Some("NUMPAGES" | "SECTIONPAGES") if edge => return (None, Some(Thing::PageCount)),
        _ => None,
    };
    (link, None)
}

/// What has to be done when a group ends.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Nothing,
    Note,
    Head(bool, usize),
    Box,
    Bullet,
    Picture,
    Shape,
    Name,
    Order,
    Row,
}

#[derive(Clone)]
struct State {
    to: To,
    then: Then,
    look: Look,
    para: ParaLook,
    font: usize,
    depth: usize,
    skip: usize,
    hidden: bool,
    level: u8,
    /// Which side the next words about lines mean: 0 to 3 of a paragraph, 4 to 7 of a cell, 8 to 13 of a row.
    side: usize,
    tab: Tab,
    link: Option<Arc<str>>,
    /// The words that come out of a field are already there in another form.
    counted: bool,
}

#[derive(Default)]
struct Flow {
    levels: Levels,
    para: Para,
}

#[derive(Default)]
struct Picture {
    kind: u8,
    size: (f32, f32),
    goal: (f32, f32),
    scale: (f32, f32),
    crop: [f32; 4],
    bytes: Vec<u8>,
    half: Option<u8>,
}

#[derive(Default)]
struct Drawn {
    area: [f32; 4],
    from: (From, From),
    wrap: i32,
    behind: bool,
    says: HashMap<String, String>,
    name: String,
    value: String,
    picture: Option<u32>,
    text: Option<Vec<Block>>,
}

struct Reader {
    doc: Doc,
    looks: Looks,
    page: &'static Encoding,
    fonts: HashMap<usize, (Arc<str>, &'static Encoding)>,
    colours: Vec<Option<Rgb>>,
    mix: (Rgb, bool),
    styles: HashMap<i32, u8>,
    style: (i32, String, u8),
    font_name: String,
    first_font: usize,
    raw: Vec<u8>,
    state: State,
    groups: Vec<State>,
    /// Groups below the deepest one that is followed.
    lost: usize,
    /// Characters that stand in for one that was said before.
    spare: usize,
    high: Option<u16>,
    flows: Vec<Flow>,
    line: Line,
    plan: Plan,
    row_borders: [Option<Border>; 6],
    outer: Vec<(Line, [Option<Border>; 6])>,
    picture: Picture,
    drawn: Vec<Drawn>,
    bullet: String,
    order: String,
    /// What the field that is being read leads to.
    leads: (Option<Arc<str>>, Option<Thing>),
    name: String,
    names: Vec<String>,
    title: String,
    section: Section,
    base: Section,
}

pub fn read(path: &Path) -> Read<Doc> {
    let about = path.metadata().map_err(|_| Trouble::Missing)?;
    if about.len() > MOST {
        return Err(Trouble::TooLarge);
    }
    let bytes = std::fs::read(path).map_err(|_| Trouble::Missing)?;
    let mut reader = Reader::new();
    reader.all(&bytes);
    Ok(reader.end().finish(path))
}

fn charset(n: i32) -> Option<&'static Encoding> {
    use encoding_rs::*;
    Some(match n {
        77 => MACINTOSH,
        128 => SHIFT_JIS,
        129 => EUC_KR,
        134 => GBK,
        136 => BIG5,
        161 => WINDOWS_1253,
        162 => WINDOWS_1254,
        163 => WINDOWS_1258,
        177 => WINDOWS_1255,
        178 => WINDOWS_1256,
        186 => WINDOWS_1257,
        204 => WINDOWS_1251,
        222 => WINDOWS_874,
        238 => WINDOWS_1250,
        _ => return None,
    })
}

pub fn code_page(n: i32) -> &'static Encoding {
    use encoding_rs::*;
    match n {
        874 => WINDOWS_874,
        932 => SHIFT_JIS,
        936 => GBK,
        949 => EUC_KR,
        950 => BIG5,
        1250 => WINDOWS_1250,
        1251 => WINDOWS_1251,
        1253 => WINDOWS_1253,
        1254 => WINDOWS_1254,
        1255 => WINDOWS_1255,
        1256 => WINDOWS_1256,
        1257 => WINDOWS_1257,
        1258 => WINDOWS_1258,
        10000 => MACINTOSH,
        65001 => UTF_8,
        _ => WINDOWS_1252,
    }
}

fn twips(n: i32) -> f32 {
    n as f32 / 20.0
}

impl Reader {
    fn new() -> Self {
        let state = State {
            to: To::Text,
            then: Then::Nothing,
            look: Look { size: 12.0, ..Look::default() },
            para: ParaLook::default(),
            font: usize::MAX,
            depth: 0,
            skip: 1,
            hidden: false,
            level: 0,
            side: usize::MAX,
            tab: Tab { at: 0.0, align: Align::Left, leader: None },
            link: None,
            counted: false,
        };
        // What the format says of a file that says nothing.
        let base = Section { width: 612.0, height: 792.0, margin: [72.0, 90.0, 72.0, 90.0], ..Section::default() };
        Reader {
            doc: Doc::default(),
            looks: Looks::default(),
            page: encoding_rs::WINDOWS_1252,
            fonts: HashMap::new(),
            colours: vec![],
            mix: ([0; 3], false),
            styles: HashMap::new(),
            style: (0, String::new(), 0),
            font_name: String::new(),
            first_font: 0,
            raw: vec![],
            state,
            groups: vec![],
            lost: 0,
            spare: 0,
            high: None,
            flows: vec![Flow::default()],
            line: Line::default(),
            plan: Plan::default(),
            row_borders: [None; 6],
            outer: vec![],
            picture: Picture::default(),
            drawn: vec![],
            bullet: String::new(),
            order: String::new(),
            leads: (None, None),
            name: String::new(),
            names: vec![],
            title: String::new(),
            section: base.clone(),
            base,
        }
    }

    fn all(&mut self, bytes: &[u8]) {
        let mut at = 0;
        // Whether the group began with \*, which means that who does not know it may leave it out.
        let mut may_skip = false;
        while let Some(&b) = bytes.get(at) {
            at += 1;
            match b {
                b'{' => {
                    self.flush();
                    may_skip = false;
                    self.spare = 0;
                    if self.groups.len() >= DEEP {
                        self.lost += 1;
                        continue;
                    }
                    let mut inner = self.state.clone();
                    inner.then = Then::Nothing;
                    self.groups.push(std::mem::replace(&mut self.state, inner));
                }
                b'}' => {
                    self.flush();
                    self.spare = 0;
                    if self.lost > 0 {
                        self.lost -= 1;
                        continue;
                    }
                    self.leave();
                    if self.groups.is_empty() {
                        break;
                    }
                }
                b'\\' => {
                    let Some(&c) = bytes.get(at) else { break };
                    if !c.is_ascii_alphabetic() {
                        at += 1;
                        match c {
                            b'\'' => {
                                let hex = |i: usize| bytes.get(i).and_then(|b| (*b as char).to_digit(16));
                                if let (Some(a), Some(b)) = (hex(at), hex(at + 1)) {
                                    self.byte((a * 16 + b) as u8);
                                }
                                at += 2;
                            }
                            b'*' => may_skip = true,
                            b'~' => self.says("\u{a0}"),
                            b'_' => self.says("\u{2011}"),
                            b'-' => self.says("\u{ad}"),
                            b'\n' | b'\r' => self.word("par", None, false),
                            b'\\' | b'{' | b'}' => self.byte(c),
                            _ => {}
                        }
                        continue;
                    }
                    let start = at;
                    while at - start < 32 && bytes.get(at).is_some_and(u8::is_ascii_alphabetic) {
                        at += 1;
                    }
                    let word = std::str::from_utf8(&bytes[start..at]).unwrap_or_default();
                    let digits = at;
                    if bytes.get(at) == Some(&b'-') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
                        at += 1;
                    }
                    while at - digits < 12 && bytes.get(at).is_some_and(u8::is_ascii_digit) {
                        at += 1;
                    }
                    let number = std::str::from_utf8(&bytes[digits..at]).ok().and_then(|n| n.parse::<i64>().ok()).map(|n| n.clamp(i32::MIN as i64 + 1, i32::MAX as i64) as i32);
                    if bytes.get(at) == Some(&b' ') {
                        at += 1;
                    }
                    if word == "bin" {
                        let len = number.unwrap_or(0).max(0) as usize;
                        let body = &bytes[at.min(bytes.len())..at.saturating_add(len).min(bytes.len())];
                        if self.state.to == To::Picture {
                            self.picture.bytes.extend_from_slice(body);
                        }
                        at += body.len();
                        continue;
                    }
                    self.word(word, number, std::mem::take(&mut may_skip));
                }
                b'\r' | b'\n' | 0 => {}
                _ => self.byte(b),
            }
        }
        if at >= bytes.len() && !self.groups.is_empty() {
            self.doc.trouble = Some(t!("The end of this file is missing"));
        }
        self.flush();
        while !self.groups.is_empty() {
            self.leave();
        }
    }

    fn byte(&mut self, b: u8) {
        if self.spare > 0 {
            self.spare -= 1;
            return;
        }
        match self.state.to {
            To::Nowhere => {}
            To::Picture => if let Some(digit) = (b as char).to_digit(16) {
                match self.picture.half.take() {
                    // What can't be drawn need not be kept.
                    Some(_) if self.picture.kind == b'w' => {}
                    Some(high) => self.picture.bytes.push(high << 4 | digit as u8),
                    None => self.picture.half = Some(digit as u8),
                }
            },
            _ => self.raw.push(b),
        }
    }

    /// Turns the bytes read so far into letters.
    fn flush(&mut self) {
        if self.raw.is_empty() {
            return;
        }
        let raw = std::mem::take(&mut self.raw);
        let (font, page) = self.fonts.get(&self.state.font).map_or(("", self.page), |(n, p)| (&**n, *p));
        // Fonts of pictures have no letters to decode.
        let text: String = if symbols::mend(font, "a").is_some() { raw.iter().map(|b| *b as char).collect() } else { page.decode_without_bom_handling(&raw).0.into_owned() };
        self.says(&text);
    }

    fn says(&mut self, text: &str) {
        self.flush();
        if self.state.hidden {
            return;
        }
        // A bullet has a font of its own, which says what its sign means.
        let sign = if self.state.to == To::Bullet { symbols::mend(&self.state.look.font, text) } else { None };
        match self.state.to {
            To::Text if self.state.counted => {}
            To::Text => {
                let mut look = self.state.look.clone();
                look.link = self.state.link.clone();
                let mended = symbols::mend(&look.font, text);
                if mended.is_some() {
                    look.font = "Arial".into();
                }
                let look = self.looks.letters(look);
                self.flow().para.push(mended.as_deref().unwrap_or(text), &look);
            }
            To::Bullet => add(&mut self.bullet, sign.as_deref().unwrap_or(text)),
            To::Order => add(&mut self.order, text),
            To::Title => add(&mut self.title, text),
            To::Name => add(&mut self.name, text),
            To::ShapeName => if let Some(d) = self.drawn.last_mut() { add(&mut d.name, text) },
            To::ShapeValue => if let Some(d) = self.drawn.last_mut() { add(&mut d.value, text) },
            To::Fonts => for c in text.chars() {
                if c != ';' {
                    if self.font_name.len() < 200 {
                        self.font_name.push(c);
                    }
                    continue;
                }
                let name = std::mem::take(&mut self.font_name);
                let page = self.fonts.get(&self.state.font).map_or(self.page, |f| f.1);
                self.fonts.insert(self.state.font, (name.trim().trim_start_matches('@').into(), page));
            },
            To::Colours => for _ in text.chars().filter(|c| *c == ';') {
                let (mix, said) = std::mem::take(&mut self.mix);
                if self.colours.len() < 10_000 {
                    self.colours.push(said.then_some(mix));
                }
            },
            To::Styles => for c in text.chars() {
                if c != ';' {
                    if self.style.1.len() < 200 {
                        self.style.1.push(c);
                    }
                    continue;
                }
                let (id, name, level) = std::mem::take(&mut self.style);
                let named = name.trim().to_lowercase();
                let named = if named == "title" { None } else { named.strip_prefix("heading ").and_then(|n| n.parse::<u8>().ok()) };
                self.styles.insert(id, named.unwrap_or(level).min(9));
            },
            To::Picture | To::Nowhere => {}
        }
    }

    fn flow(&mut self) -> &mut Flow {
        self.flows.last_mut().expect("the body stays")
    }

    /// Ends the paragraph as the state says it looks now.
    fn end_para(&mut self) {
        let look = self.looks.para(self.state.para.clone());
        let letters = self.looks.letters(self.state.look.clone());
        let (level, bullet) = (self.state.level, std::mem::take(&mut self.bullet));
        let depth = self.state.depth;
        let flow = self.flow();
        let mut para = std::mem::take(&mut flow.para);
        para.push("", &letters);
        para.look = look;
        para.level = level;
        let bullet = bullet.trim_matches(['\t', ' ', '\u{a0}']);
        if !bullet.is_empty() {
            let font = &letters.font;
            // Those that were left are from files that kept the place and lost the font.
            let mended = symbols::mend(font, bullet);
            let look = para.look_at(0).clone();
            let look = if mended.is_some() { self.looks.letters(Look { font: "Arial".into(), ..(*look).clone() }) } else { look };
            para.marker = Some(Marker { text: mended.unwrap_or_else(|| bullet.into()), look, right: false });
        }
        let id = self.doc.paras.len() as u32;
        for name in self.names.drain(..) {
            self.doc.names.insert(name, id);
        }
        let block = self.doc.add(para);
        self.flow().levels.push(depth, block);
    }

    fn has_text(&mut self) -> bool {
        let para = &self.flow().para;
        !para.text.is_empty() || !para.things.is_empty()
    }

    fn open_flow(&mut self, then: Then) {
        if self.flows.len() > 20 {
            self.state.to = To::Nowhere;
            return;
        }
        self.flows.push(Flow::default());
        self.state.to = To::Text;
        self.state.then = then;
        self.state.depth = 0;
        self.state.para = ParaLook::default();
        self.state.link = None;
        self.state.counted = false;
    }

    fn close_flow(&mut self) -> Vec<Block> {
        if self.flows.len() < 2 {
            return vec![];
        }
        if self.has_text() {
            self.end_para();
        }
        self.flows.pop().map(|mut f| f.levels.take()).unwrap_or_default()
    }

    /// The end of a group.
    fn leave(&mut self) {
        match self.state.then {
            Then::Nothing => {}
            Then::Note => {
                let blocks = self.close_flow();
                if !blocks.is_empty() {
                    self.doc.notes.push(blocks);
                    let n = self.doc.notes.len() as u32;
                    let look = self.looks.letters(Look { rise: Rise::Super, ..self.state.look.clone() });
                    self.flow().para.put(Thing::Note(n - 1), &look);
                }
            }
            Then::Head(foot, which) => {
                let blocks = self.close_flow();
                let slot = if foot { &mut self.section.feet[which] } else { &mut self.section.heads[which] };
                *slot = (!blocks.is_empty()).then_some(blocks);
            }
            Then::Box => {
                let blocks = self.close_flow();
                if let Some(d) = self.drawn.last_mut() {
                    d.text = Some(blocks);
                }
            }
            Then::Picture => self.end_picture(),
            Then::Shape => self.end_shape(),
            Then::Bullet => {}
            Then::Name => self.names.push(std::mem::take(&mut self.name).trim().into()),
            Then::Order => self.obey(),
            Then::Row => if let Some((line, borders)) = self.outer.pop() {
                (self.line, self.row_borders) = (line, borders);
            },
        }
        if self.state.to == To::ShapeValue && self.groups.last().is_some_and(|g| g.to != To::ShapeValue) && let Some(d) = self.drawn.last_mut() && d.says.len() < 400 {
            let (name, value) = (std::mem::take(&mut d.name), std::mem::take(&mut d.value));
            d.says.insert(name.trim().into(), value.trim().into());
        }
        if let Some(before) = self.groups.pop() {
            self.state = before;
        }
    }

    /// What a field says it is.
    fn obey(&mut self) {
        let edge = self.groups.iter().any(|g| matches!(g.then, Then::Head(..)));
        self.leads = leads(&std::mem::take(&mut self.order), edge);
    }

    fn end_picture(&mut self) {
        let mut p = std::mem::take(&mut self.picture);
        if p.kind == b'd' && !p.bytes.starts_with(b"BM") {
            p.bytes = super::ole::bitmap(&p.bytes);
        }
        let real = html::picture_size(&p.bytes).map(|(w, h)| (w * 0.75, h * 0.75));
        let side = |goal: f32, size: f32, real: Option<f32>, scale: f32, crop: f32| {
            let whole = if goal > 0.0 { goal } else { real.unwrap_or(size) };
            (((whole - crop) * if scale > 0.0 { scale / 100.0 } else { 1.0 }).clamp(0.0, 5000.0), whole)
        };
        let (w, wide) = side(p.goal.0, p.size.0, real.map(|r| r.0), p.scale.0, p.crop[1] + p.crop[3]);
        let (h, tall) = side(p.goal.1, p.size.1, real.map(|r| r.1), p.scale.1, p.crop[0] + p.crop[2]);
        if w < 0.5 || h < 0.5 {
            return;
        }
        let id = self.doc.picture(Source::Bytes(p.bytes.into()));
        if self.state.to == To::ShapeValue || self.groups.last().is_some_and(|g| g.to == To::ShapeValue) {
            if let Some(d) = self.drawn.last_mut() {
                d.picture = Some(id);
            }
            return;
        }
        if self.state.hidden || self.groups.last().is_some_and(|g| g.to != To::Text) {
            return;
        }
        let part = |v: f32, of: f32| if of > 0.0 { (v / of).clamp(-1.0, 0.95) } else { 0.0 };
        let crop = [part(p.crop[0], tall), part(p.crop[1], wide), part(p.crop[2], tall), part(p.crop[3], wide)];
        let shape = Shape { w, h, picture: Some(id), crop, link: self.state.link.clone(), ..Shape::default() };
        let look = self.looks.letters(self.state.look.clone());
        self.flow().para.put(Thing::Shape(shape.into()), &look);
    }

    fn end_shape(&mut self) {
        let Some(d) = self.drawn.pop() else { return };
        let number = |name: &str| d.says.get(name).and_then(|v| v.parse::<i64>().ok());
        let colour = |name: &str| number(name).map(|c| [c as u8, (c >> 8) as u8, (c >> 16) as u8]);
        let [top, right, bottom, left] = d.area;
        let (w, h) = ((right - left).clamp(0.0, 5000.0), (bottom - top).clamp(0.0, 5000.0));
        if w.max(h) < 0.5 || self.state.hidden {
            return;
        }
        let kind = number("shapeType").unwrap_or(1);
        let form = match kind { 2 => "roundRect", 3 => "ellipse", 4 => "diamond", 5 => "triangle", 13 => "rightArrow", 20 | 32 => "line", 66 => "leftArrow", _ => "rect" };
        let plain = matches!(kind, 75 | 20 | 32);
        let on = |name: &str, usual: bool| number(name).map_or(usual, |v| v != 0);
        let shape = Shape {
            w,
            h,
            turn: number("rotation").unwrap_or(0) as f32 / 65536.0,
            flip: (on("fFlipH", false), on("fFlipV", false)),
            form: shape::preset(form, w, h, &[]),
            fill: if on("fFilled", !plain) { Fill::Solid(colour("fillColor").unwrap_or([255; 3]), 1.0) } else { Fill::None },
            line: on("fLine", kind != 75).then(|| Stroke { width: number("lineWidth").unwrap_or(9525) as f32 / 12700.0, colour: colour("lineColor").unwrap_or([0; 3]), solid: 1.0, dash: None, arrows: (number("lineStartArrowhead").unwrap_or(0) > 0, number("lineEndArrowhead").unwrap_or(0) > 0) }),
            picture: d.picture,
            text: d.text.filter(|t| !t.is_empty()).map(|blocks| Frame { blocks, ..Frame::default() }),
            place: Place {
                beside: match d.wrap { 1 => Beside::Below, 2 | 4 | 5 => Beside::Around, _ if d.behind => Beside::Behind, _ => Beside::Front },
                across: (d.from.0, At::Off(left)),
                down: (d.from.1, At::Off(top)),
                gap: [0.0, 9.0, 0.0, 9.0],
            },
            ..Shape::default()
        };
        let look = self.looks.letters(self.state.look.clone());
        self.flow().para.put(Thing::Shape(shape.into()), &look);
    }

    fn colour(&self, n: i32) -> Option<Rgb> {
        self.colours.get(usize::try_from(n).ok()?).copied().flatten()
    }

    fn word(&mut self, word: &str, number: Option<i32>, may_skip: bool) {
        // The letters before it have the looks from before it.
        self.flush();
        if word == "u" {
            let unit = number.unwrap_or(0) as u16;
            let whole = match (self.high.take(), unit) {
                (_, 0xD800..=0xDBFF) => {
                    self.high = Some(unit);
                    None
                }
                (Some(high), 0xDC00..=0xDFFF) => char::from_u32(0x10000 + ((high as u32 - 0xD800) << 10) + (unit as u32 - 0xDC00)),
                _ => char::from_u32(unit as u32),
            };
            self.spare = 0;
            if let Some(c) = whole {
                self.says(c.encode_utf8(&mut [0; 4]));
            }
            self.spare = self.state.skip;
            return;
        }
        if self.spare > 0 && !matches!(word, "uc") {
            self.spare -= 1;
            return;
        }
        if self.state.to == To::Nowhere {
            return;
        }
        let n = number.unwrap_or(0);
        // Words without a number switch something on, those with 0 off.
        let on = number != Some(0);
        let s = &mut self.state;
        match word {
            // ---- where the text goes
            "fonttbl" => s.to = To::Fonts,
            "colortbl" => s.to = To::Colours,
            "stylesheet" => s.to = To::Styles,
            "info" => s.to = To::Title,
            "title" => self.title.clear(),
            "author" | "operator" | "company" | "manager" | "subject" | "keywords" | "doccomm" | "comment" | "category" | "hlinkbase" | "creatim" | "revtim" | "printim" | "buptim" | "listtable" | "listoverridetable" | "revtbl" | "rsidtbl" | "generator" | "themedata"
            | "colorschememapping" | "datastore" | "latentstyles" | "xmlnstbl" | "wgrffmtfilter" | "objdata" | "objclass" | "nonshppict" | "fontemb" | "pntxta" | "pntxtb" | "pnseclvl" | "shprslt" | "do" | "atnid" | "annotation" | "atnauthor" | "atnref" | "atrfstart" | "atrfend" | "xe" | "tc"
            | "tcn" | "template" | "ftnsep" | "ftnsepc" | "ftncn" | "aftnsep" | "aftnsepc" | "aftncn" | "mmathPr" | "bkmkend" | "panose" | "falt" | "fname" | "background" | "docvar" | "userprops" | "filetbl" | "keycode" | "blipuid" | "blipupi" | "oldcprops" | "oldpprops" | "oldsprops"
            | "oldtprops" | "mmath" | "nonesttables" | "passwordhash" | "protusertbl" => s.to = To::Nowhere,
            "sn" => s.to = To::ShapeName,
            "sv" => s.to = To::ShapeValue,
            "footnote" => {
                self.open_flow(Then::Note);
            }
            "header" | "headerl" | "headerr" | "headerf" | "footer" | "footerl" | "footerr" | "footerf" => {
                let which = match word.as_bytes().last() { Some(b'f') => 1, Some(b'l') => 2, _ => 0 };
                self.open_flow(Then::Head(word.starts_with("foot"), which));
            }
            "listtext" | "pntext" => {
                (s.to, s.then) = (To::Bullet, Then::Bullet);
                self.bullet.clear();
            }
            "pict" => {
                s.then = Then::Picture;
                s.to = To::Picture;
                self.picture = Picture::default();
            }
            "fldinst" => {
                (s.to, s.then) = (To::Order, Then::Order);
                self.order.clear();
            }
            "fldrslt" => {
                let (link, thing) = std::mem::take(&mut self.leads);
                s.link = link.or(s.link.take());
                if let Some(thing) = thing {
                    s.counted = true;
                    let look = self.looks.letters(self.state.look.clone());
                    self.flow().para.put(thing, &look);
                }
            }
            "bkmkstart" => {
                (s.to, s.then) = (To::Name, Then::Name);
                self.name.clear();
            }
            "shpinst" => {
                if self.drawn.len() < 8 {
                    s.then = Then::Shape;
                    self.drawn.push(Drawn::default());
                } else {
                    s.to = To::Nowhere;
                }
            }
            "shptxt" => self.open_flow(Then::Box),
            "nesttableprops" => {
                s.then = Then::Row;
                self.outer.push((std::mem::take(&mut self.line), std::mem::take(&mut self.row_borders)));
            }
            "shp" | "shppict" | "field" | "result" | "object" | "pn" | "sp" | "rtf" | "shpgrp" => {}

            // ---- the file
            "ansicpg" => self.page = code_page(n),
            "mac" => self.page = encoding_rs::MACINTOSH,
            "deff" => self.first_font = n.max(0) as usize,
            "uc" => s.skip = n.clamp(0, 16) as usize,
            "paperw" => (self.base.width, self.section.width) = (twips(n), twips(n)),
            "paperh" => (self.base.height, self.section.height) = (twips(n), twips(n)),
            "margt" => (self.base.margin[0], self.section.margin[0]) = (twips(n), twips(n)),
            "margr" => (self.base.margin[1], self.section.margin[1]) = (twips(n), twips(n)),
            "margb" => (self.base.margin[2], self.section.margin[2]) = (twips(n), twips(n)),
            "margl" => (self.base.margin[3], self.section.margin[3]) = (twips(n), twips(n)),
            "facingp" => self.doc.even_differs = on,

            // ---- tables of the file
            "f" if s.to == To::Fonts => {
                s.font = n.max(0) as usize;
                self.font_name.clear();
                self.fonts.insert(n.max(0) as usize, ("".into(), self.page));
            }
            "fcharset" => if let (Some(page), Some(font)) = (charset(n), self.fonts.get_mut(&s.font)) {
                font.1 = page;
            },
            "red" => (self.mix.0[0], self.mix.1) = (n.clamp(0, 255) as u8, true),
            "green" => (self.mix.0[1], self.mix.1) = (n.clamp(0, 255) as u8, true),
            "blue" => (self.mix.0[2], self.mix.1) = (n.clamp(0, 255) as u8, true),
            "s" if s.to == To::Styles => self.style = (n, String::new(), 0),
            "outlinelevel" if s.to == To::Styles => self.style.2 = (n.clamp(0, 9) + 1) as u8 % 10,

            // ---- pictures and shapes
            "pngblip" | "jpegblip" => self.picture.kind = b'p',
            "wmetafile" | "emfblip" | "macpict" | "pmmetafile" => self.picture.kind = b'w',
            "dibitmap" | "wbitmap" => self.picture.kind = b'd',
            "picw" => self.picture.size.0 = n as f32 * 0.75,
            "pich" => self.picture.size.1 = n as f32 * 0.75,
            "picwgoal" => self.picture.goal.0 = twips(n),
            "pichgoal" => self.picture.goal.1 = twips(n),
            "picscalex" => self.picture.scale.0 = n as f32,
            "picscaley" => self.picture.scale.1 = n as f32,
            "piccropt" => self.picture.crop[0] = twips(n),
            "piccropr" => self.picture.crop[1] = twips(n),
            "piccropb" => self.picture.crop[2] = twips(n),
            "piccropl" => self.picture.crop[3] = twips(n),
            _ if word.starts_with("shp") => {
                let Some(d) = self.drawn.last_mut() else { return };
                match &word[3..] {
                    "top" => d.area[0] = twips(n),
                    "right" => d.area[1] = twips(n),
                    "bottom" => d.area[2] = twips(n),
                    "left" => d.area[3] = twips(n),
                    "wr" => d.wrap = n,
                    "fblwtxt" => d.behind = n == 1,
                    "bxpage" => d.from.0 = From::Page,
                    "bxmargin" => d.from.0 = From::Margin,
                    "bxcolumn" => d.from.0 = From::Text,
                    "bypage" => d.from.1 = From::Page,
                    "bymargin" => d.from.1 = From::Margin,
                    "bypara" => d.from.1 = From::Text,
                    _ => {}
                }
            }

            // ---- text
            _ if s.to != To::Text && s.to != To::Bullet => if may_skip { s.to = To::Nowhere },
            "par" => self.end_para(),
            "tab" => self.says("\t"),
            "line" | "softline" => self.says(LINE.encode_utf8(&mut [0; 4])),
            "lquote" => self.says("‘"),
            "rquote" => self.says("’"),
            "ldblquote" => self.says("“"),
            "rdblquote" => self.says("”"),
            "bullet" => self.says("•"),
            "endash" => self.says("–"),
            "emdash" => self.says("—"),
            "enspace" => self.says("\u{2002}"),
            "emspace" => self.says("\u{2003}"),
            "chpgn" => {
                let look = self.looks.letters(self.state.look.clone());
                self.flow().para.put(Thing::PageNumber, &look);
            }
            "page" | "column" => {
                if self.has_text() {
                    self.end_para();
                }
                if self.flows.len() == 1 && self.state.depth == 0 {
                    self.flow().levels.push(0, if word == "page" { Block::PageBreak } else { Block::ColumnBreak });
                }
            }

            // ---- letters
            "plain" => {
                let font = self.first_font;
                s.look = Look { size: 12.0, ..Look::default() };
                s.hidden = false;
                self.set_font(font);
            }
            "f" => self.set_font(n.max(0) as usize),
            "fs" => s.look.size = (n as f32 / 2.0).clamp(1.0, 400.0),
            "b" => s.look.bold = on,
            "i" => s.look.italic = on,
            "ul" | "ulw" | "ulth" | "ulhwave" => s.look.under = if on { Under::Single } else { Under::None },
            "uld" | "uldash" | "uldashd" | "uldashdd" => s.look.under = if on { Under::Dotted } else { Under::None },
            "uldb" => s.look.under = if on { Under::Double } else { Under::None },
            "ulwave" => s.look.under = if on { Under::Wavy } else { Under::None },
            "ulnone" => s.look.under = Under::None,
            "strike" | "striked" => s.look.strike = on,
            "super" => s.look.rise = if on { Rise::Super } else { Rise::None },
            "sub" => s.look.rise = if on { Rise::Sub } else { Rise::None },
            "nosupersub" => s.look.rise = Rise::None,
            "caps" => s.look.caps = if on { Caps::All } else { Caps::None },
            "scaps" => s.look.caps = if on { Caps::Small } else { Caps::None },
            "expndtw" => s.look.spacing = twips(n).clamp(-5.0, 40.0),
            "v" | "deleted" => s.hidden = on,
            "cf" => self.state.look.colour = self.colour(n),
            "cb" | "chcbpat" | "highlight" => self.state.look.back = self.colour(n),

            // ---- paragraphs
            "pard" => {
                s.para = ParaLook::default();
                (s.depth, s.level) = (0, 0);
                s.tab = Tab { at: 0.0, align: Align::Left, leader: None };
            }
            "s" => {
                s.level = self.styles.get(&n).copied().unwrap_or(0);
                s.para.style = n.to_string().into();
            }
            "outlinelevel" => s.level = (n.clamp(0, 9) + 1) as u8 % 10,
            "ql" => s.para.align = Align::Left,
            "qc" => s.para.align = Align::Centre,
            "qr" => s.para.align = Align::Right,
            "qj" | "qd" => s.para.align = Align::Justify,
            "li" | "lin" => s.para.left = twips(n),
            "ri" | "rin" => s.para.right = twips(n),
            "fi" => s.para.first = twips(n),
            "sb" => s.para.before = twips(n).clamp(0.0, 1600.0),
            "sa" => s.para.after = twips(n).clamp(0.0, 1600.0),
            "sl" => s.para.line = match n { 0 => Spacing::Times(1.0), n if n < 0 => Spacing::Exact(twips(-n)), n => Spacing::AtLeast(twips(n)) },
            "slmult" => if n == 1 && let Spacing::AtLeast(v) = s.para.line {
                s.para.line = Spacing::Times((v / 12.0).clamp(0.1, 20.0));
            },
            "keep" => s.para.keep_lines = on,
            "keepn" => s.para.keep_next = on,
            "pagebb" => s.para.page_before = on,
            "contextualspace" => s.para.close = on,
            "rtlpar" => s.para.rtl = true,
            "ltrpar" => s.para.rtl = false,
            "cbpat" => self.state.para.fill = self.colour(n),
            "tqr" => s.tab.align = Align::Right,
            "tqc" => s.tab.align = Align::Centre,
            "tldot" | "tlmdot" => s.tab.leader = Some('.'),
            "tlhyph" => s.tab.leader = Some('-'),
            "tlul" => s.tab.leader = Some('_'),
            "tx" => {
                if s.para.tabs.len() < 100 {
                    s.para.tabs.push(Tab { at: twips(n), ..s.tab });
                }
                s.tab = Tab { at: 0.0, align: Align::Left, leader: None };
            }

            // ---- lines around them
            "brdrt" | "box" => s.side = 0,
            "brdrr" => s.side = 1,
            "brdrb" => s.side = 2,
            "brdrl" => s.side = 3,
            "clbrdrt" => s.side = 4,
            "clbrdrr" => s.side = 5,
            "clbrdrb" => s.side = 6,
            "clbrdrl" => s.side = 7,
            "trbrdrt" => s.side = 8,
            "trbrdrr" => s.side = 9,
            "trbrdrb" => s.side = 10,
            "trbrdrl" => s.side = 11,
            "trbrdrh" => s.side = 12,
            "trbrdrv" => s.side = 13,
            _ if word.starts_with("brdr") => {
                let colour = if word == "brdrcf" { self.colour(n) } else { None };
                let side = self.state.side;
                let slot = match side { 0..=3 => self.state.para.borders.get_mut(side), 4..=7 => self.plan.borders.get_mut(side - 4), 8..=13 => self.row_borders.get_mut(side - 8), _ => None };
                let Some(slot) = slot else { return };
                match &word[4..] {
                    "none" | "nil" | "tbl" => *slot = None,
                    "w" => if let Some(b) = slot { b.width = twips(n).clamp(0.25, 12.0) },
                    "cf" => if let Some(b) = slot { b.colour = colour },
                    kind => *slot = Some(Border { width: 0.75, colour: None, kind: match kind { "db" | "triple" => Under::Double, "dot" | "dash" | "dashsm" | "dashd" | "dashdd" => Under::Dotted, _ => Under::Single } }),
                }
            }

            // ---- tables
            "intbl" => s.depth = s.depth.max(1),
            "itap" => s.depth = n.clamp(0, 12) as usize,
            "trowd" => {
                self.line = Line { pad: [0.0, 5.4, 0.0, 5.4], ..Line::default() };
                self.plan = Plan::default();
                self.row_borders = [None; 6];
            }
            "trleft" => self.line.left = twips(n),
            "trrh" => (self.line.height, self.line.exact) = (twips(n.abs()).min(5000.0), n < 0),
            "trhdr" => self.line.head = on,
            "trqc" => self.line.align = Align::Centre,
            "trqr" => self.line.align = Align::Right,
            "trpaddl" => self.line.pad[3] = twips(n).clamp(0.0, 100.0),
            "trpaddr" => self.line.pad[1] = twips(n).clamp(0.0, 100.0),
            "trpaddt" => self.line.pad[0] = twips(n).clamp(0.0, 100.0),
            "trpaddb" => self.line.pad[2] = twips(n).clamp(0.0, 100.0),
            "trgaph" => (self.line.pad[1], self.line.pad[3]) = (twips(n).clamp(0.0, 100.0), twips(n).clamp(0.0, 100.0)),
            "clmrg" => self.plan.before = true,
            "clvmrg" => self.plan.above = true,
            "clcbpat" => self.plan.fill = self.colour(n),
            "clvertalc" => self.plan.stand = Stand::Middle,
            "clvertalb" => self.plan.stand = Stand::Bottom,
            "cellx" => {
                let mut plan = std::mem::take(&mut self.plan);
                plan.right = twips(n);
                if self.line.cells.len() < MOST_CELLS {
                    self.line.cells.push(plan);
                }
            }
            "cell" | "nestcell" => {
                let depth = if word == "cell" { 1 } else { s.depth.max(2) };
                s.depth = depth;
                self.end_para();
                self.flow().levels.cell(depth);
            }
            "row" | "nestrow" => {
                let depth = if word == "row" { 1 } else { s.depth.max(2) };
                let mut line = self.line.clone();
                let last = line.cells.len().saturating_sub(1);
                for (i, c) in line.cells.iter_mut().enumerate() {
                    let row = &self.row_borders;
                    let usual = [row[0], if i == last { row[1] } else { row[5] }, row[2].or(row[4]), if i == 0 { row[3] } else { row[5] }];
                    for (slot, b) in c.borders.iter_mut().zip(usual) {
                        *slot = slot.or(b);
                    }
                }
                // Words between the last cell and the end of the row belong nowhere.
                self.flow().para = Para::default();
                self.flow().levels.row(depth, line);
            }

            // ---- sections
            "sectd" => {
                let (heads, feet) = (std::mem::take(&mut self.section.heads), std::mem::take(&mut self.section.feet));
                self.section = Section { heads, feet, from: self.section.from, ..self.base.clone() };
            }
            "sect" => self.end_section(),
            "sbknone" => self.section.same_page = true,
            "pgwsxn" => self.section.width = twips(n),
            "pghsxn" => self.section.height = twips(n),
            "margtsxn" => self.section.margin[0] = twips(n),
            "margrsxn" => self.section.margin[1] = twips(n),
            "margbsxn" => self.section.margin[2] = twips(n),
            "marglsxn" => self.section.margin[3] = twips(n),
            "headery" => self.section.head_at = twips(n),
            "footery" => self.section.foot_at = twips(n),
            "cols" => self.section.columns = n.clamp(1, 8) as usize,
            "colsx" => self.section.gap = twips(n),
            "titlepg" => self.section.first_differs = true,
            "pgnstarts" => self.section.number_from = Some(n.max(0) as u32),
            "pgnlcrm" => self.section.numbers = Numbers::SmallRoman,
            "pgnucrm" => self.section.numbers = Numbers::Roman,
            "pgnlcltr" => self.section.numbers = Numbers::Lower,
            "pgnucltr" => self.section.numbers = Numbers::Upper,
            _ => if may_skip { s.to = To::Nowhere },
        }
    }

    fn set_font(&mut self, n: usize) {
        self.state.font = n;
        self.state.look.font = self.fonts.get(&n).map(|f| f.0.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Times New Roman".into());
    }

    fn end_section(&mut self) {
        if self.flows.len() > 1 {
            return;
        }
        if self.has_text() {
            self.end_para();
        }
        self.flow().levels.finish_tables();
        let end = self.flow().levels.count();
        if self.doc.sections.len() < 10_000 {
            self.doc.sections.push(self.section.clone());
        }
        // The next one has the same heads until it says others.
        self.section.from = end;
        self.section.same_page = false;
        self.section.number_from = None;
    }

    fn end(mut self) -> Doc {
        self.flows.truncate(1);
        self.end_section();
        self.doc.blocks = self.flows[0].levels.take();
        self.doc.title = Some(self.title.trim().to_owned()).filter(|t| !t.is_empty());
        let count = self.doc.blocks.len();
        // The last mark of a section often has nothing behind it.
        while self.doc.sections.len() > 1 && self.doc.sections.last().is_some_and(|s| s.from >= count) {
            self.doc.sections.pop();
        }
        self.doc
    }
}

fn add(to: &mut String, text: &str) {
    if to.len() < 4000 {
        to.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Doc {
        let mut r = Reader::new();
        r.all(text.as_bytes());
        r.end().finish(Path::new("a.rtf"))
    }

    #[test]
    fn words_looks_and_letters() {
        let doc = read(r#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0 Arial;}{\f1\fcharset204 Times;}}{\colortbl;\red255\green0\blue0;}{\stylesheet{\s1 heading 1;}}{\info{\author Me}{\title A \'e9t\'e9}}
\pard\s1\qc Head\par\pard plain {\b bold}\cf1  red\cf0  {\f1\'cf\'f0} \u8364?\u-10179?\u-8704? \{x\}{\*\unknown gone}\par
{\field{\*\fldinst HYPERLINK \\l "here"}{\fldrslt go}}{\*\bkmkstart here}{\*\bkmkend here} on\par{\listtext\'95\tab}item\par}"#);
        let text: Vec<&str> = doc.paras.iter().map(|p| &*p.text).collect();
        assert_eq!(text, ["Head", "plain bold red Пр €\u{1f600} {x}", "go on", "item"]);
        assert_eq!((doc.paras[0].level, doc.paras[0].look.align), (1, Align::Centre));
        assert!(doc.paras[1].look_at(7).bold);
        assert_eq!(doc.paras[1].look_at(11).colour, Some([255, 0, 0]));
        assert_eq!(doc.paras[2].look_at(0).link.as_deref(), Some("#here"));
        assert_eq!(doc.names["here"], 2);
        assert_eq!(doc.paras[3].marker.as_ref().unwrap().text, "•");
        assert_eq!(doc.title.as_deref(), Some("A été"));
        let signs = read(r"{\rtf1{\fonttbl{\f0 Arial;}{\f2\fcharset2 Symbol;}}\f0{\listtext\f2\'b7\tab}item\par}");
        assert_eq!(signs.paras[0].marker.as_ref().unwrap().text, "•");
    }

    #[test]
    fn tables_notes_and_pages() {
        let doc = read(r"{\rtf1\paperw10000\paperh12000{\header Top {\field{\*\fldinst PAGE}{\fldrslt 1}}}\trowd\clbrdrt\brdrs\brdrw20\cellx2000\cellx4000\pard\intbl one\cell two\cell\row\pard after{\super 1}{\footnote\pard deep}\par\sect\sectd\pgwsxn5000 last\par}");
        assert!(matches!(&doc.blocks[0], Block::Table(t) if t.rows[0].cells.len() == 2 && t.rows[0].cells[0].borders[0].is_some()));
        assert_eq!((doc.notes.len(), doc.sections.len(), doc.sections[1].from), (1, 2, 2));
        assert_eq!((doc.sections[0].width, doc.sections[1].width), (500.0, 250.0));
        assert!(doc.sections[1].heads[0].is_some());
        assert!(doc.trouble.is_none());
        read(&r"{\rtf1".repeat(5000));
        read(r"}}}\par{\shp{\*\shpinst{\sp{\sn a}{\sv {\pict\pngblip 8");
    }
}
