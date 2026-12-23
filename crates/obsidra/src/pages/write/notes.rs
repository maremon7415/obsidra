//! Marks and filled in fields, in the way every other reader knows them.

use super::value::{Map, Value, name, numbers, words};
use super::{Done, Id, Maker, Refused};
use crate::dict;
use crate::pages::Rect;
use crate::pages::notes::Key;
use hayro::hayro_syntax::object::{Array, Dict, MaybeRef};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::{Affine, Point};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::io::Write;

/// The side of the small picture that stands for a note.
pub const NOTE: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Highlight,
    Underline,
    StrikeOut,
    Pen,
    Note,
}

/// A mark that is new. Places are in points from the top left of the page as the file has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub kind: Kind,
    pub colour: [f32; 3],
    pub width: f32,
    pub boxes: Vec<Rect>,
    pub strokes: Vec<Vec<[f32; 2]>>,
    pub text: String,
    /// "D:20261223101500".
    pub made: String,
}

/// What is different on one page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    pub new: Vec<Note>,
    /// Places in its list of marks.
    pub gone: Vec<usize>,
}

/// A field of the first file with something else in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub id: Key,
    pub value: String,
    /// It is switched, and nothing is written in it.
    pub button: bool,
    /// Each of its boxes, and the page that shows what it looks like now.
    pub faces: Vec<(Key, usize)>,
}

/// The line through or under words of this height.
pub fn thick(high: f32) -> f32 {
    (high * 0.085).max(0.9)
}

fn id(key: Key) -> Id {
    Id::new(key.0, key.1)
}

/// The strokes of a pen, round where the hand was quicker than the mouse.
fn curves(strokes: &[Vec<[f32; 2]>], out: &mut String) {
    for stroke in strokes {
        let Some(first) = stroke.first() else { continue };
        let _ = write!(out, "{} {} m ", first[0], first[1]);
        let mut at = *first;
        for pair in stroke.windows(2).skip(1) {
            let (over, next) = (pair[0], pair[1]);
            let to = [(over[0] + next[0]) / 2.0, (over[1] + next[1]) / 2.0];
            let near = |end: [f32; 2]| [end[0] + (over[0] - end[0]) * 2.0 / 3.0, end[1] + (over[1] - end[1]) * 2.0 / 3.0];
            let (a, b) = (near(at), near(to));
            let _ = write!(out, "{} {} {} {} {} {} c ", a[0], a[1], b[0], b[1], to[0], to[1]);
            at = to;
        }
        let last = stroke[stroke.len() - 1];
        let _ = writeln!(out, "{} {} l S", last[0], last[1]);
    }
}

impl<'a, W: Write> Maker<'a, W> {
    /// Marks what goes, with what belongs to it, so that nothing leads there any more.
    pub(super) fn drop_notes(&mut self, file: usize, page: usize, edit: &Edit) {
        let page = &self.files[file].pdf.pages()[page];
        let Some(list) = page.raw().get::<Array>(b"Annots".as_slice()) else { return };
        let all: Vec<Option<Id>> = list.raw_iter().map(|n| n.as_obj_ref().map(Id::from)).collect();
        let mut gone: Vec<Id> = edit.gone.iter().filter_map(|i| *all.get(*i)?).collect();
        let xref = self.files[file].pdf.xref();
        // Its open window, the answers to it, and the answers to those.
        for _ in 0..8 {
            let more: Vec<Id> = all.iter().flatten().filter(|n| !gone.contains(n)).filter(|n| {
                let to = |key: &str| xref.get::<Dict>(**n).and_then(|d| d.get_ref(key.as_bytes())).is_some_and(|r| gone.contains(&r.into()));
                to("Parent") || to("IRT")
            }).copied().collect();
            if more.is_empty() {
                break;
            }
            gone.extend(more);
        }
        self.files[file].gone.extend(gone);
    }

    /// The list of marks of a page, with what is new.
    pub(super) fn notes(&mut self, file: usize, page: &Page<'a>, at: u32, edit: &Edit) -> Done<Value> {
        let mut out = vec![];
        let old: Vec<_> = page.raw().get::<Array>(b"Annots".as_slice()).map(|l| l.raw_iter().collect()).unwrap_or_default();
        for (i, part) in old.into_iter().enumerate() {
            let gone = matches!(&part, MaybeRef::Ref(r) if self.files[file].gone.contains(&(*r).into()));
            if !gone && !edit.gone.contains(&i) {
                out.push(self.part(file, part, 0)?);
            }
        }
        let back = Affine::new(page.initial_transform(true).as_coeffs()).inverse();
        for note in &edit.new {
            out.push(self.note(note, back, at)?);
        }
        Ok(Value::List(out))
    }

    /// `back` leads from the page as it is seen to its own space.
    fn note(&mut self, note: &Note, back: Affine, page: u32) -> Done<Value> {
        let all = note.boxes.iter().flatten().chain(note.strokes.iter().flatten().flatten());
        if !back.as_coeffs().iter().all(|n| n.is_finite()) || !all.copied().chain(note.colour).chain([note.width]).all(f32::is_finite) {
            return Err(Refused::Broken);
        }
        let spot = |x: f32, y: f32| { let p = back * Point::new(x.into(), y.into()); [p.x, p.y] };
        let corners = |[x, y, w, h]: Rect| [spot(x, y), spot(x + w, y), spot(x, y + h), spot(x + w, y + h)];
        let points: Vec<[f64; 2]> = note.boxes.iter().flat_map(|b| corners(*b)).chain(note.strokes.iter().flatten().map(|p| spot(p[0], p[1]))).collect();
        if points.is_empty() {
            return Err(Refused::Broken);
        }
        let more = if note.kind == Kind::Pen { f64::from(note.width) / 2.0 + 1.0 } else { 0.0 };
        let least = |i: usize| points.iter().map(|p| p[i]).fold(f64::MAX, f64::min) - more;
        let most = |i: usize| points.iter().map(|p| p[i]).fold(f64::MIN, f64::max) + more;
        let area = numbers([least(0), least(1), most(0), most(1)]);

        // Drawn on the page as it is seen.
        let mut draw = "q".to_owned();
        back.as_coeffs().iter().for_each(|n| _ = write!(draw, " {n:.6}"));
        let [r, g, b] = note.colour;
        let _ = writeln!(draw, " cm {r} {g} {b} rg {r} {g} {b} RG");
        let mut about = dict! { "Type": name("Annot"), "Rect": area.clone(), "C": numbers(note.colour), "F": Value::Number(4.0), "P": Value::At(page), "M": words(&note.made), "Contents": words(&note.text) };
        let subtype = match note.kind {
            Kind::Highlight => "Highlight",
            Kind::Underline => "Underline",
            Kind::StrikeOut => "StrikeOut",
            Kind::Pen => "Ink",
            Kind::Note => "Text",
        };
        about.insert(b"Subtype".into(), name(subtype));
        match note.kind {
            Kind::Highlight | Kind::Underline | Kind::StrikeOut => {
                about.insert(b"QuadPoints".into(), numbers(note.boxes.iter().flat_map(|b| corners(*b)).flatten()));
                draw.push_str("/G gs\n");
                for [x, y, w, h] in &note.boxes {
                    let thick = thick(*h);
                    let _ = match note.kind {
                        Kind::Highlight => writeln!(draw, "{x} {y} {w} {h} re f"),
                        Kind::Underline => writeln!(draw, "{x} {} {w} {thick} re f", y + h * 0.93),
                        _ => writeln!(draw, "{x} {} {w} {thick} re f", y + h * 0.56),
                    };
                }
            }
            Kind::Pen => {
                about.insert(b"InkList".into(), Value::List(note.strokes.iter().map(|s| numbers(s.iter().flat_map(|p| spot(p[0], p[1])))).collect()));
                about.insert(b"BS".into(), Value::Dict(dict! { "W": Value::Number(note.width.into()), "S": name("S") }));
                let _ = writeln!(draw, "{} w 1 J 1 j", note.width);
                curves(&note.strokes, &mut draw);
            }
            Kind::Note => {
                about.insert(b"Name".into(), name("Comment"));
                about.insert(b"Open".into(), Value::Bool(false));
                let [x, y, w, h] = note.boxes.first().copied().ok_or(Refused::Broken)?;
                // A sheet with a corner for speaking and three lines.
                let _ = writeln!(draw, "q {} 0 0 {} {x} {y} cm 0.25 0.2 0.05 RG 1 w 1 j 1 J 2 2 m 18 2 l 18 14 l 10 14 l 6 18 l 6 14 l 2 14 l h B 5 5.5 m 15 5.5 l 5 8 m 15 8 l 5 10.5 m 11 10.5 l S Q", w / NOTE, h / NOTE);
            }
        }
        draw.push('Q');
        // The words under a marker can still be read.
        let state = dict! { "G": Value::Dict(dict! { "Type": name("ExtGState"), "BM": name(if note.kind == Kind::Highlight { "Multiply" } else { "Normal" }) }) };
        let look = self.out.claim();
        self.out.put_stream(look, dict! { "Type": name("XObject"), "Subtype": name("Form"), "BBox": area, "Resources": Value::Dict(dict! { "ExtGState": Value::Dict(state) }) }, draw.as_bytes())?;
        about.insert(b"AP".into(), Value::Dict(dict! { "N": Value::At(look) }));
        let at = self.out.claim();
        self.out.put(at, &Value::Dict(about))?;
        Ok(Value::At(at))
    }

    // ---- forms

    /// `faces` is the file with a page for each box that is written in.
    pub(super) fn fill(&mut self, fills: &[Fill], faces: Option<usize>) -> Done<()> {
        let xref = self.files[0].pdf.xref();
        for fill in fills {
            let Some(field) = xref.get::<Dict>(id(fill.id)) else { return Err(Refused::Broken) };
            let value = if fill.button { name(if fill.value.is_empty() { "Off" } else { &fill.value }) } else { words(&fill.value) };
            // The same once more with colours, and which line of a list it was.
            self.files[0].over.entry(id(fill.id)).or_default().extend([("V", Some(value)), ("RV", None), ("I", None)]);
            if fill.button {
                let kids: Vec<Id> = field.get::<Array>(b"Kids".as_slice()).map(|k| k.raw_iter().filter_map(|r| r.as_obj_ref()).map(Id::from).collect()).unwrap_or_default();
                for one in if kids.is_empty() { vec![id(fill.id)] } else { kids } {
                    let faces = xref.get::<Dict>(one).and_then(|d| d.get::<Dict>(b"AP".as_slice())).and_then(|a| a.get::<Dict>(b"N".as_slice()));
                    let on = !fill.value.is_empty() && faces.is_some_and(|f| f.contains_key(fill.value.as_bytes()));
                    self.files[0].over.entry(one).or_default().push(("AS", Some(name(if on { &fill.value } else { "Off" }))));
                }
            }
            for (widget, page) in &fill.faces {
                let look = self.face(faces.ok_or(Refused::Broken)?, *page)?;
                self.files[0].over.entry(id(*widget)).or_default().push(("AP", Some(Value::Dict(dict! { "N": Value::At(look) }))));
            }
        }
        Ok(())
    }

    /// A page as a picture that can be put anywhere.
    fn face(&mut self, file: usize, page: usize) -> Done<u32> {
        let page: &'a Page<'a> = self.files[file].pdf.pages().get(page).ok_or(Refused::Broken)?;
        let resources = match page.raw().get::<Dict>(b"Resources".as_slice()) {
            Some(d) => self.map(file, &d, 0)?,
            None => Map::new(),
        };
        let area = page.media_box();
        let at = self.out.claim();
        let about = dict! { "Type": name("XObject"), "Subtype": name("Form"), "BBox": numbers([area.x0, area.y0, area.x1, area.y1]), "Resources": Value::Dict(resources) };
        self.out.put_stream(at, about, page.page_stream().unwrap_or_default())?;
        Ok(at)
    }
}
