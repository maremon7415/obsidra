//! Drawings as the old office programs keep them: records inside records, with numbered properties.

use super::ole::{cut, i16_at, i32_at, u16_at, u32_at};
use super::shape;
use super::{Fill, Rgb, Seg, Shape, Source, Stroke};
use std::collections::HashMap;

pub struct Record<'a> {
    pub kind: usize,
    pub instance: usize,
    /// Holds other records.
    pub holds: bool,
    pub body: &'a [u8],
    /// With its head.
    pub whole: &'a [u8],
}

pub fn records(bytes: &[u8]) -> impl Iterator<Item = Record<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        if at + 8 > bytes.len() {
            return None;
        }
        let (ver, len) = (u16_at(bytes, at), u32_at(bytes, at + 4) as usize);
        let out = Record { kind: u16_at(bytes, at + 2), instance: ver >> 4, holds: ver & 15 == 15, body: cut(bytes, at + 8, len), whole: cut(bytes, at, len.saturating_add(8)) };
        at = at.saturating_add(len.saturating_add(8));
        Some(out)
    })
}

/// The first record of a kind right below.
pub fn first(bytes: &[u8], kind: usize) -> Option<&[u8]> {
    records(bytes).find(|r| r.kind == kind).map(|r| r.body)
}

/// The pictures of a file, in the order that shapes count them.
pub fn pictures(group: &[u8], delayed: &[u8]) -> Vec<Option<Source>> {
    let Some(store) = first(group, 0xF001) else { return vec![] };
    records(store).take(100_000).map(|r| {
        let blip = if r.kind != 0xF007 {
            r.whole
        } else {
            let inside = cut(r.body, 36 + r.body.get(33).copied().unwrap_or(0) as usize, usize::MAX);
            if inside.len() > 8 { inside } else { cut(delayed, u32_at(r.body, 28) as usize, usize::MAX) }
        };
        bytes_of(blip)
    }).collect()
}

/// A picture that stands alone or in its entry.
pub fn bytes_of(blip: &[u8]) -> Option<Source> {
    let first = records(blip).next()?;
    let record = if first.kind == 0xF007 { cut(first.body, 36 + first.body.get(33).copied().unwrap_or(0) as usize, usize::MAX) } else { first.whole };
    if u16_at(record, 2) == 0xF01F {
        // One or two marks of 16 bytes come first, then the picture without the head a file has.
        let at = [25, 41].into_iter().find(|at| u32_at(record, *at) == 40)?;
        return Some(Source::Bytes(super::ole::bitmap(cut(record, at, u32_at(record, 4) as usize)).into()));
    }
    Some(Source::Bytes(super::ole::picture(record)?.into()))
}

/// What a shape says about itself.
#[derive(Default)]
pub struct Art<'a> {
    pub id: u32,
    pub kind: usize,
    pub flags: u32,
    pub props: HashMap<u16, u32>,
    long: HashMap<u16, &'a [u8]>,
    /// The words and the hints of the program the drawing belongs to.
    pub text: Option<&'a [u8]>,
    pub data: Option<&'a [u8]>,
    pub anchor: Option<&'a [u8]>,
    pub child: Option<[f32; 4]>,
    /// The space that shapes in a group are placed in.
    pub space: Option<[f32; 4]>,
}

fn four(b: &[u8]) -> [f32; 4] {
    [0, 4, 8, 12].map(|i| i32_at(b, i) as f32)
}

/// Reads one shape from inside its container.
pub fn art(body: &[u8]) -> Art<'_> {
    let mut out = Art::default();
    for r in records(body) {
        match r.kind {
            0xF009 => out.space = Some(four(r.body)),
            0xF00A => (out.kind, out.id, out.flags) = (r.instance, u32_at(r.body, 0), u32_at(r.body, 4)),
            0xF00B | 0xF121 | 0xF122 => {
                let mut tail = r.instance * 6;
                for i in 0..r.instance.min(r.body.len() / 6) {
                    let (id, value) = (u16_at(r.body, i * 6), u32_at(r.body, i * 6 + 2));
                    let key = (id & 0x3FFF) as u16;
                    if id & 0x8000 != 0 {
                        out.long.insert(key, cut(r.body, tail, value as usize));
                        tail = tail.saturating_add(value as usize);
                    }
                    out.props.insert(key, value);
                }
            }
            0xF00D => out.text = Some(r.body),
            0xF00F => out.child = Some(four(r.body)),
            0xF010 => out.anchor = Some(r.body),
            0xF011 => out.data = Some(r.body),
            _ => {}
        }
    }
    out
}

impl Art<'_> {
    pub fn get(&self, key: u16) -> Option<u32> {
        self.props.get(&key).copied()
    }

    /// Switches share a number: the low half has the values, the high half says which of them count.
    fn on(&self, key: u16, bit: u32, usual: bool) -> bool {
        self.get(key).filter(|v| v >> (16 + bit) & 1 == 1).map_or(usual, |v| v >> bit & 1 == 1)
    }

    pub fn is_line(&self) -> bool {
        matches!(self.kind, 20 | 32..=40)
    }

    pub fn fill(&self, colour: &dyn Fn(u32) -> Rgb, usual: bool, picture: &dyn Fn(u32) -> Option<u32>) -> Fill {
        if !self.on(0x1BF, 4, usual) {
            return Fill::None;
        }
        let solid = |key: u16| self.get(key).map_or(1.0, |v| (v as f32 / 65536.0).clamp(0.0, 1.0));
        let front = self.get(0x181).map_or([255; 3], colour);
        match self.get(0x180).unwrap_or(0) {
            3 | 2 if let Some(id) = self.get(0x186).and_then(picture) => Fill::Picture(id),
            4..=8 => {
                let back = self.get(0x183).map_or([255; 3], colour);
                let angle = self.get(0x18B).map_or(0.0, |a| a as i32 as f32 / 65536.0);
                let focus = self.get(0x18C).unwrap_or(0) as i32;
                let (a, b) = ((front, solid(0x182)), (back, solid(0x184)));
                let mut stops = if (1..100).contains(&focus.abs()) {
                    let k = focus.unsigned_abs() as f32 / 100.0;
                    vec![(0.0, a.0, a.1), (k, b.0, b.1), (1.0, a.0, a.1)]
                } else if focus.abs() >= 100 {
                    vec![(0.0, b.0, b.1), (1.0, a.0, a.1)]
                } else {
                    vec![(0.0, a.0, a.1), (1.0, b.0, b.1)]
                };
                // Counted from the bottom to the top.
                stops.iter_mut().for_each(|s| s.0 = 1.0 - s.0);
                stops.reverse();
                Fill::Gradient(stops, if matches!(self.get(0x180), Some(5 | 6)) { None } else { Some(90.0 - angle) })
            }
            _ => Fill::Solid(front, solid(0x182)),
        }
    }

    /// The shape with its form, colours and picture; its text belongs to whoever knows the words.
    pub fn shape(&self, area: [f32; 4], colour: &dyn Fn(u32) -> Rgb, picture: &dyn Fn(u32) -> Option<u32>) -> Shape {
        let [x, y, w, h] = area;
        let (w, h) = (w.clamp(0.0, 5000.0), h.clamp(0.0, 5000.0));
        let shown = self.get(0x104).and_then(picture);
        let form = match self.kind {
            0 | 100 if self.long.contains_key(&0x145) => self.path(w, h),
            kind => shape::preset(name(kind), w, h, &[]),
        };
        let part = |key: u16| self.get(key).map_or(0.0, |v| (v as i32 as f32 / 65536.0).clamp(-1.0, 0.95));
        let plain = self.kind == 75 || shown.is_some();
        Shape {
            x,
            y,
            w,
            h,
            turn: self.get(4).map_or(0.0, |v| v as i32 as f32 / 65536.0),
            flip: (self.flags & 0x40 != 0, self.flags & 0x80 != 0),
            form,
            fill: self.fill(colour, !plain && !self.is_line(), picture),
            line: self.on(0x1FF, 3, !plain).then(|| Stroke {
                width: (self.get(0x1CB).unwrap_or(9525) as f32 / 12700.0).clamp(0.0, 200.0),
                colour: self.get(0x1C0).map_or([0; 3], colour),
                solid: 1.0,
                dash: match self.get(0x1CE).unwrap_or(0) { 0 => None, 2 | 5 => Some((1.0, 2.0)), 6 | 8 => Some((4.0, 3.0)), _ => Some((8.0, 3.0)) },
                arrows: (self.get(0x1D0).unwrap_or(0) > 0, self.get(0x1D1).unwrap_or(0) > 0),
            }),
            picture: shown,
            crop: [part(0x100), part(0x103), part(0x101), part(0x102)],
            ..Shape::default()
        }
    }

    /// Room around the text: top, right, bottom, left.
    pub fn pad(&self) -> [f32; 4] {
        let side = |key: u16, usual: u32| (self.get(key).unwrap_or(usual) as i32 as f32 / 12700.0).clamp(0.0, 400.0);
        [side(0x82, 45720), side(0x83, 91440), side(0x84, 45720), side(0x81, 91440)]
    }

    pub fn wraps(&self) -> bool {
        self.get(0x85) != Some(2)
    }

    /// A form drawn by hand.
    fn path(&self, w: f32, h: f32) -> Vec<Seg> {
        let list = |key: u16| -> (&[u8], usize) {
            let b = self.long.get(&key).copied().unwrap_or_default();
            (cut(b, 6, usize::MAX), match u16_at(b, 4) { 0xFFF0 => 4, n => n.max(1) })
        };
        let (points, size) = list(0x145);
        let edge = |key: u16, usual: i32| self.get(key).map_or(usual, |v| v as i32) as f32;
        let (left, top) = (edge(0x140, 0), edge(0x141, 0));
        let (kx, ky) = (w / (edge(0x142, 21600) - left).max(1.0), h / (edge(0x143, 21600) - top).max(1.0));
        let count = (points.len() / size).min(50_000);
        let mut next = 0;
        let mut point = || {
            let at = next * size;
            next += 1;
            let (px, py) = if size == 4 { (i16_at(points, at), i16_at(points, at + 2)) } else { (i32_at(points, at), i32_at(points, at + 4)) };
            (next <= count).then_some(((px as f32 - left) * kx, (py as f32 - top) * ky))
        };
        let (steps, size) = list(0x146);
        let mut out = vec![];
        if steps.is_empty() {
            while let Some((x, y)) = point() {
                out.push(if out.is_empty() { Seg::Move(x, y) } else { Seg::Line(x, y) });
            }
            return out;
        }
        for step in steps.chunks_exact(size.min(steps.len()).max(2)) {
            let step = u16_at(step, 0);
            for _ in 0..(step & 0x1FFF).max(1) {
                out.push(match step >> 13 {
                    0 => { let Some(p) = point() else { return out }; Seg::Line(p.0, p.1) }
                    1 => { let (Some(a), Some(b), Some(c)) = (point(), point(), point()) else { return out }; Seg::Curve(a.0, a.1, b.0, b.1, c.0, c.1) }
                    2 => { let Some(p) = point() else { return out }; Seg::Move(p.0, p.1) }
                    3 => { out.push(Seg::Close); break }
                    _ => break,
                });
            }
        }
        out
    }
}

/// The area of a shape in a group, as part of the area the group has.
pub fn within(child: [f32; 4], space: [f32; 4], area: [f32; 4]) -> [f32; 4] {
    let (kx, ky) = (area[2] / (space[2] - space[0]).abs().max(1e-3), area[3] / (space[3] - space[1]).abs().max(1e-3));
    [area[0] + (child[0] - space[0]) * kx, area[1] + (child[1] - space[1]) * ky, (child[2] - child[0]).abs() * kx, (child[3] - child[1]).abs() * ky]
}

fn name(kind: usize) -> &'static str {
    match kind {
        2 => "roundRect", 3 => "ellipse", 4 => "diamond", 5 => "triangle", 6 => "rtTriangle", 7 => "parallelogram", 8 => "trapezoid", 9 => "hexagon", 10 => "octagon", 11 => "plus", 12 => "star5", 13 => "rightArrow",
        15 => "homePlate", 16 => "cube", 20 | 32 => "line", 22 => "can", 23 => "donut", 33 | 34 => "bentConnector3", 37 | 38 => "curvedConnector3", 55 => "chevron", 56 => "pentagon", 61 => "wedgeRectCallout", 62 => "wedgeRoundRectCallout",
        63 => "wedgeEllipseCallout", 65 => "foldedCorner", 66 => "leftArrow", 67 => "downArrow", 68 => "upArrow", 69 => "leftRightArrow", 70 => "upDownArrow", 73 => "lightningBolt", 74 => "heart", 85 => "leftBracket", 86 => "rightBracket",
        87 => "leftBrace", 88 => "rightBrace", 96 => "smileyFace", 106 => "cloud", 110 => "flowChartDecision", 116 => "flowChartTerminator", 120 => "flowChartConnector", 183 => "sun", 184 => "moon", 187 => "star4", 58 => "star8", 59 => "star16",
        _ => "rect",
    }
}

/// A colour that is not from the theme of the program.
pub fn plain_colour(v: u32) -> Rgb {
    [v as u8, (v >> 8) as u8, (v >> 16) as u8]
}
