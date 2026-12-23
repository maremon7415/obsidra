//! What lies on the pages of a PDF: marks, and the fields of a form. Read in the worker process, like the pages.

use super::pdf::{DEPTH, MOST, Paper, decoded, rect};
use super::{Rect, write};
use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, Rect as Area, String as Said};
use hayro::kurbo::{self, Affine};
use serde::{Deserialize, Serialize};

/// A thing in the file, by its number.
pub type Key = (u32, i32);

/// Fields of one form, and choices of one field.
const FIELDS: usize = 4000;
const CHOICES: usize = 2000;
const WORDS: usize = 100_000;

/// A mark that is in the file. Places are in points from the top left of the page as the file has it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// Its place in the list of the page.
    pub at: usize,
    /// As the file calls it.
    pub kind: String,
    pub area: Rect,
    pub boxes: Vec<Rect>,
    pub strokes: Vec<Vec<[f32; 2]>>,
    pub width: f32,
    pub colour: [f32; 3],
    pub text: String,
    pub by: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldKind {
    #[default]
    Text,
    /// Also one of several of which only one can be on.
    Check,
    Choice,
}

/// One box of a form on a page. Several can belong to the same field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub id: Key,
    pub widget: Key,
    pub page: usize,
    pub area: Rect,
    pub name: String,
    pub kind: FieldKind,
    pub value: String,
    /// What the field says when this box is on.
    pub on: String,
    /// One has to stay on.
    pub radio: bool,
    /// What is written in the file, and what people read.
    pub choices: Vec<(String, String)>,
    /// Shows one choice, not a list of them.
    pub closed: bool,
    pub own_words: bool,
    pub lines: bool,
    pub comb: bool,
    pub most: usize,
    /// Before the page is turned.
    pub size: [f32; 2],
    pub font: String,
    /// 0 when it is to fit.
    pub points: f32,
    pub ink: [f32; 3],
    /// Left, middle, right.
    pub align: u8,
    pub back: Option<[f32; 3]>,
    pub edge: Option<[f32; 3]>,
    pub line: f32,
}

fn floats(list: Option<Array>) -> Vec<f32> {
    list.map(|l| l.iter::<f32>().take(MOST).map(|n| if n.is_finite() { n } else { 0.0 }).collect()).unwrap_or_default()
}

fn colour(parts: &[f32]) -> Option<[f32; 3]> {
    match *parts {
        [g] => Some([g; 3]),
        [r, g, b] => Some([r, g, b]),
        [c, m, y, k] => Some([c, m, y].map(|n| (1.0 - n) * (1.0 - k))),
        _ => None,
    }
}

fn name(of: &Dict, key: &str) -> String {
    of.get::<Name>(key.as_bytes()).map(|n| String::from_utf8_lossy(&n).into_owned()).unwrap_or_default()
}

fn text(of: &Dict, key: &str) -> String {
    of.get::<Said>(key.as_bytes()).map(|t| decoded(t.as_bytes()).chars().take(WORDS).collect()).unwrap_or_default()
}

/// The nearest above that says something about it.
fn above<'a>(field: &Dict<'a>, key: &str) -> Option<Object<'a>> {
    let mut at = field.clone();
    for _ in 0..DEPTH {
        if let Some(found) = at.get::<Object>(key.as_bytes()) {
            return Some(found);
        }
        at = at.get::<Dict>(b"Parent".as_slice())?;
    }
    None
}

/// Font, size and colour out of "/Helv 12 Tf 0 g".
fn letters(how: &str) -> (String, f32, [f32; 3]) {
    let words: Vec<&str> = how.split_ascii_whitespace().collect();
    let number = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok()).filter(|n| n.is_finite());
    let (mut font, mut points, mut ink) = (String::new(), 0.0, [0.0; 3]);
    for (i, word) in words.iter().enumerate() {
        let parts = match *word {
            "Tf" if i >= 2 => {
                (font, points) = (words[i - 2].trim_start_matches('/').into(), number(i - 1).unwrap_or(0.0).clamp(0.0, 300.0));
                continue;
            }
            "g" => 1,
            "rg" => 3,
            "k" => 4,
            _ => continue,
        };
        let Some(from) = i.checked_sub(parts) else { continue };
        let parts: Option<Vec<f32>> = (from..i).map(number).collect();
        ink = parts.and_then(|p| colour(&p)).unwrap_or(ink);
    }
    (font, points, ink)
}

impl Paper {
    fn on(&self, place: Affine, area: &Area) -> Rect {
        rect(place.transform_rect_bbox(kurbo::Rect::new(area.x0, area.y0, area.x1, area.y1)))
    }

    pub(super) fn seen(&self, n: usize) -> Vec<Seen> {
        let Some(page) = self.page(n) else { return vec![] };
        let place = Self::place(page, 0);
        let Some(notes) = page.raw().get::<Array>(b"Annots".as_slice()) else { return vec![] };
        let one = |(at, note): (usize, Dict<'static>)| {
            let kind = name(&note, "Subtype");
            let hidden = note.get::<i32>(b"F".as_slice()).unwrap_or(0) & 0x22 != 0;
            // Answers belong to the mark they answer.
            if hidden || matches!(kind.as_str(), "" | "Link" | "Widget" | "Popup") || note.contains_key(b"IRT".as_slice()) {
                return None;
            }
            let spot = |p: &[f32]| { let p = place * kurbo::Point::new(p[0].into(), p[1].into()); [p.x as f32, p.y as f32] };
            let quads = floats(note.get(b"QuadPoints".as_slice()));
            let boxes = quads.as_chunks::<8>().0.iter().map(|q| {
                let all: Vec<[f32; 2]> = q.as_chunks::<2>().0.iter().map(|p| spot(p)).collect();
                let least = |i: usize| all.iter().map(|p| p[i]).fold(f32::MAX, f32::min);
                let most = |i: usize| all.iter().map(|p| p[i]).fold(f32::MIN, f32::max);
                [least(0), least(1), most(0) - least(0), most(1) - least(1)]
            }).collect();
            let strokes = note.get::<Array>(b"InkList".as_slice()).map(|l| l.iter::<Array>().take(500).map(|s| floats(Some(s)).as_chunks::<2>().0.iter().map(|p| spot(p)).collect()).collect()).unwrap_or_default();
            let width = note.get::<Dict>(b"BS".as_slice()).and_then(|b| b.get::<f32>(b"W".as_slice())).filter(|w| w.is_finite()).unwrap_or(1.0).clamp(0.1, 100.0);
            let area = self.on(place, &note.get::<Area>(b"Rect".as_slice())?);
            Some(Seen { at, area, boxes, strokes, width, colour: colour(&floats(note.get(b"C".as_slice()))).unwrap_or([1.0, 0.8, 0.0]), text: text(&note, "Contents"), by: text(&note, "T"), kind })
        };
        // Counted as the writer counts them, also those that can't be read.
        notes.raw_iter().enumerate().take(MOST).filter_map(|(at, part)| Some((at, self.dict(part)?))).filter_map(one).collect()
    }

    fn dict(&self, part: MaybeRef<Object<'static>>) -> Option<Dict<'static>> {
        match part {
            MaybeRef::Ref(at) => self.pdf.xref().get::<Dict>(at.into()),
            MaybeRef::NotRef(object) => object.into_dict(),
        }
    }

    pub(super) fn form_fields(&self) -> Vec<Field> {
        let form = self.root().and_then(|r| r.get::<Dict>(b"AcroForm".as_slice()));
        let Some(form) = form else { return vec![] };
        let common = text(&form, "DA");
        let mut out = vec![];
        for n in 0..self.pdf.pages().len() {
            let Some(notes) = self.page(n).and_then(|p| p.raw().get::<Array>(b"Annots".as_slice())) else { continue };
            for part in notes.raw_iter().take(MOST) {
                let Some(at) = part.as_obj_ref() else { continue };
                if out.len() >= FIELDS {
                    return out;
                }
                out.extend(self.dict(part).and_then(|d| self.field(n, (at.obj_number, at.gen_number), &d, &common)));
            }
        }
        out
    }

    fn field(&self, page: usize, widget: Key, d: &Dict<'static>, common: &str) -> Option<Field> {
        if name(d, "Subtype") != "Widget" || d.get::<i32>(b"F".as_slice()).unwrap_or(0) & 0x62 != 0 {
            return None;
        }
        // A box without a name belongs to the field above it.
        let (id, top) = match d.contains_key(b"T".as_slice()) {
            true => (widget, d.clone()),
            false => { let up = d.get_ref(b"Parent".as_slice())?; ((up.obj_number, up.gen_number), d.get::<Dict>(b"Parent".as_slice())?) }
        };
        let look = d.get::<Dict>(b"MK".as_slice()).unwrap_or_default();
        let flags = above(d, "Ff").and_then(Object::into_i32).unwrap_or(0) as u32;
        let is = |bit: u32| flags & (1 << (bit - 1)) != 0;
        // Only to be read, or written sideways.
        if is(1) || look.get::<i32>(b"R".as_slice()).unwrap_or(0) % 360 != 0 {
            return None;
        }
        let area = d.get::<Area>(b"Rect".as_slice())?;
        let said = |o: Object| match o {
            Object::String(s) => Some(decoded(s.as_bytes()).chars().take(WORDS).collect::<String>()),
            Object::Name(n) => String::from_utf8(n.to_vec()).ok(),
            Object::Null(_) => Some(String::new()),
            // Several choices at once, or a text too long for a string.
            _ => None,
        };
        let value = match above(d, "V") {
            Some(Object::Array(list)) if list.raw_iter().count() < 2 => list.iter::<Object>().next().map_or(Some(String::new()), said)?,
            Some(v) => said(v)?,
            None => String::new(),
        };
        let shown = above(d, "DA").and_then(Object::into_string).map(|s| decoded(s.as_bytes()));
        let (font, points, ink) = letters(shown.as_deref().unwrap_or(common));
        let paint = |key: &str| colour(&floats(look.get(key.as_bytes())));
        let mut field = Field {
            id, widget, page,
            area: self.on(Self::place(self.page(page)?, 0), &area),
            name: Some(text(&top, "TU")).filter(|t| !t.is_empty()).unwrap_or_else(|| text(&top, "T")),
            value, font, points, ink,
            size: [(area.x1 - area.x0).abs() as f32, (area.y1 - area.y0).abs() as f32],
            align: above(d, "Q").and_then(Object::into_i32).unwrap_or(0).clamp(0, 2) as u8,
            back: paint("BG"), edge: paint("BC"),
            line: d.get::<Dict>(b"BS".as_slice()).and_then(|b| b.get::<f32>(b"W".as_slice())).unwrap_or(1.0).clamp(0.0, 12.0),
            ..Field::default()
        };
        if field.size.iter().any(|n| !(1.0..20_000.0).contains(n)) {
            return None;
        }
        match above(d, "FT").and_then(Object::into_name).as_deref() {
            Some(b"Tx") => {
                // A password would be there for everyone to read, and a name of a file means nothing here.
                if is(14) || is(21) {
                    return None;
                }
                field.lines = is(13);
                field.most = above(d, "MaxLen").and_then(Object::into_i32).unwrap_or(0).max(0) as usize;
                field.comb = is(25) && field.most > 0 && !field.lines;
            }
            Some(b"Btn") if !is(17) => {
                (field.kind, field.radio) = (FieldKind::Check, is(15));
                if field.value == "Off" {
                    field.value.clear();
                }
                let faces = d.get::<Dict>(b"AP".as_slice())?.get::<Dict>(b"N".as_slice())?;
                field.on = faces.keys().filter(|k| &**k != b"Off".as_slice()).find_map(|k| String::from_utf8(k.to_vec()).ok())?;
            }
            Some(b"Ch") => {
                (field.kind, field.closed, field.own_words) = (FieldKind::Choice, is(18), is(18) && is(19));
                if is(22) {
                    return None;
                }
                field.choices = above(d, "Opt")?.into_array()?.iter::<Object>().take(CHOICES).filter_map(|one| match one {
                    Object::Array(two) => { let mut two = two.iter::<Said>().map(|s| decoded(s.as_bytes())); Some((two.next()?, two.next()?)) }
                    Object::String(s) => { let s = decoded(s.as_bytes()); Some((s.clone(), s)) }
                    _ => None,
                }).collect();
            }
            _ => return None,
        }
        Some(field)
    }

    /// Whether there is a form, and whether somebody has signed.
    pub(super) fn form(&self) -> (bool, bool) {
        let Some(form) = self.root().and_then(|r| r.get::<Dict>(b"AcroForm".as_slice())) else { return (false, false) };
        (form.get::<Array>(b"Fields".as_slice()).is_some_and(|f| f.raw_iter().next().is_some()), form.get::<i32>(b"SigFlags".as_slice()).unwrap_or(0) & 1 != 0)
    }

    pub(super) fn allows(&self) -> write::Allowed {
        write::allows(self.pdf)
    }
}

#[cfg(test)]
mod tests {
    use super::letters;

    #[test]
    fn how_a_field_is_written() {
        assert_eq!(letters("/Helv 12 Tf 0 g"), ("Helv".into(), 12.0, [0.0; 3]));
        assert_eq!(letters("0 0 0.6 rg /TiRo 0 Tf"), ("TiRo".into(), 0.0, [0.0, 0.0, 0.6]));
        assert_eq!(letters("Tf g 1 rg"), (String::new(), 0.0, [0.0; 3]));
    }
}
