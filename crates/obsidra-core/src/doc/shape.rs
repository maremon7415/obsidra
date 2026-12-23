//! Pictures, text boxes and drawn forms, the same in documents and on slides.

use super::chart::Chart;
use super::{Block, Rgb, Stand, Table};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Curve(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Fill {
    #[default]
    None,
    Solid(Rgb, f32),
    /// Stops with their places, colours and how solid they are; the way it goes in degrees, None from the middle out.
    Gradient(Vec<(f32, Rgb, f32)>, Option<f32>),
    Picture(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub colour: Rgb,
    pub solid: f32,
    /// Lengths of dash and gap, in widths of the line.
    pub dash: Option<(f32, f32)>,
    /// Arrow heads at the start and at the end.
    pub arrows: (bool, bool),
}

/// Text in a shape.
#[derive(Clone, Debug)]
pub struct Frame {
    pub blocks: Vec<Block>,
    /// Top, right, bottom, left.
    pub pad: [f32; 4],
    pub stand: Stand,
    pub wrap: bool,
    /// Letters and the space between lines get smaller until it fits.
    pub shrink: bool,
    /// Quarter turns, for text that runs down the side.
    pub turn: i32,
}

impl Default for Frame {
    fn default() -> Self {
        Frame { blocks: vec![], pad: [3.6, 7.2, 3.6, 7.2], stand: Stand::Top, wrap: true, shrink: false, turn: 0 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Beside {
    /// Moves with the text like a letter.
    #[default]
    Letter,
    /// Text goes around it.
    Around,
    /// Text stops above and goes on below.
    Below,
    Behind,
    Front,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum From {
    Page,
    #[default]
    Margin,
    /// The column, or the paragraph it hangs on.
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum At {
    Off(f32),
    Start,
    Middle,
    End,
}

impl Default for At {
    fn default() -> Self {
        At::Off(0.0)
    }
}

/// Where a shape is that does not move with the letters.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub beside: Beside,
    pub across: (From, At),
    pub down: (From, At),
    /// Top, right, bottom, left.
    pub gap: [f32; 4],
}

#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Degrees, clockwise.
    pub turn: f32,
    pub flip: (bool, bool),
    /// In the shape's own points; empty is its box.
    pub form: Vec<Seg>,
    pub fill: Fill,
    pub line: Option<Stroke>,
    pub picture: Option<u32>,
    /// What is cut off the picture at the top, right, bottom and left, as parts of 1.
    pub crop: [f32; 4],
    pub text: Option<Frame>,
    pub table: Option<Arc<Table>>,
    pub chart: Option<Arc<Chart>>,
    pub kids: Vec<Arc<Shape>>,
    pub place: Place,
    pub alt: String,
    pub link: Option<Arc<str>>,
}

impl Shape {
    /// The text in it and in what is grouped below it.
    pub fn each_frame(&self, visit: &mut dyn FnMut(&Frame)) {
        fn walk(shape: &Shape, visit: &mut dyn FnMut(&Frame), depth: usize) {
            if let Some(frame) = &shape.text {
                visit(frame);
            }
            if let Some(table) = &shape.table {
                visit(&Frame { blocks: vec![Block::Table(table.clone())], ..Frame::default() });
            }
            if depth < 24 {
                shape.kids.iter().for_each(|k| walk(k, visit, depth + 1));
            }
        }
        walk(self, visit, 0);
    }
}

fn poly(w: f32, h: f32, points: &[(f32, f32)]) -> Vec<Seg> {
    let mut out: Vec<Seg> = points.iter().enumerate().map(|(i, (x, y))| if i == 0 { Seg::Move(x * w, y * h) } else { Seg::Line(x * w, y * h) }).collect();
    out.push(Seg::Close);
    out
}

/// A quarter of a circle, as a curve.
const ROUND: f32 = 0.552_284_8;

pub fn ellipse(x: f32, y: f32, w: f32, h: f32) -> Vec<Seg> {
    let (rx, ry) = (w / 2.0, h / 2.0);
    let (cx, cy, kx, ky) = (x + rx, y + ry, rx * ROUND, ry * ROUND);
    vec![
        Seg::Move(cx + rx, cy),
        Seg::Curve(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry),
        Seg::Curve(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy),
        Seg::Curve(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry),
        Seg::Curve(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy),
        Seg::Close,
    ]
}

/// A box with corners of these radii: top left, top right, bottom right, bottom left.
pub fn rounded(w: f32, h: f32, r: [f32; 4]) -> Vec<Seg> {
    let k = 1.0 - ROUND;
    let [a, b, c, d] = r.map(|r| r.clamp(0.0, w.min(h) / 2.0));
    vec![
        Seg::Move(a, 0.0),
        Seg::Line(w - b, 0.0),
        Seg::Curve(w - b * k, 0.0, w, b * k, w, b),
        Seg::Line(w, h - c),
        Seg::Curve(w, h - c * k, w - c * k, h, w - c, h),
        Seg::Line(d, h),
        Seg::Curve(d * k, h, 0.0, h - d * k, 0.0, h - d),
        Seg::Line(0.0, a),
        Seg::Curve(0.0, a * k, a * k, 0.0, a, 0.0),
        Seg::Close,
    ]
}

/// Part of an ellipse; degrees clockwise from the right.
pub fn arc(cx: f32, cy: f32, rx: f32, ry: f32, from: f32, sweep: f32, start: bool) -> Vec<Seg> {
    let steps = (sweep.abs() / 45.0).ceil().clamp(1.0, 16.0) as usize;
    let step = sweep.to_radians() / steps as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let mut a = from.to_radians();
    let point = |a: f32| (cx + rx * a.cos(), cy + ry * a.sin());
    let mut out = vec![];
    if start {
        out.push(Seg::Move(point(a).0, point(a).1));
    }
    for _ in 0..steps {
        let b = a + step;
        let ((x1, y1), (x2, y2)) = (point(a), point(b));
        out.push(Seg::Curve(x1 - k * rx * a.sin(), y1 + k * ry * a.cos(), x2 + k * rx * b.sin(), y2 - k * ry * b.cos(), x2, y2));
        a = b;
    }
    out
}

/// The forms office programs know by name. `adjust` are their yellow handles, as parts of 1.
/// A form that is not listed is drawn as its box.
pub fn preset(name: &str, w: f32, h: f32, adjust: &[f32]) -> Vec<Seg> {
    let adj = |i: usize, usual: f32| adjust.get(i).copied().filter(|a| a.is_finite()).unwrap_or(usual);
    let short = w.min(h);
    let star = |points: usize, inner: f32| {
        let ring: Vec<(f32, f32)> = (0..points * 2)
            .map(|i| {
                let r = if i % 2 == 0 { 0.5 } else { inner };
                let a = std::f32::consts::PI * (i as f32 / points as f32 - 0.5);
                (0.5 + r * a.cos(), 0.5 + r * a.sin())
            })
            .collect();
        poly(w, h, &ring)
    };
    let ring = |corners: usize, turn: f32| {
        let all: Vec<(f32, f32)> = (0..corners).map(|i| (std::f32::consts::TAU * i as f32 / corners as f32 + turn).sin_cos()).map(|(s, c)| (0.5 + c / 2.0, 0.5 + s / 2.0)).collect();
        poly(w, h, &all)
    };
    // Arrows: how thick the shaft is, and how long the head.
    let (shaft, tip) = (adj(0, 0.5).clamp(0.0, 1.0), adj(1, 0.5));
    let along = |long: f32| (tip * short / long.max(0.1)).clamp(0.0, 1.0);
    match name {
        "ellipse" | "flowChartConnector" | "oval" | "circle" => ellipse(0.0, 0.0, w, h),
        "roundRect" | "flowChartAlternateProcess" | "round-rectangle" => rounded(w, h, [adj(0, 0.16667) * short; 4]),
        "round1Rect" => rounded(w, h, [0.0, adj(0, 0.16667) * short, 0.0, 0.0]),
        "round2SameRect" => rounded(w, h, [adj(0, 0.16667) * short, adj(0, 0.16667) * short, adj(1, 0.0) * short, adj(1, 0.0) * short]),
        "round2DiagRect" => rounded(w, h, [adj(0, 0.16667) * short, adj(1, 0.0) * short, adj(0, 0.16667) * short, adj(1, 0.0) * short]),
        "flowChartTerminator" => rounded(w, h, [short / 2.0; 4]),
        "snip1Rect" | "flowChartPunchedCard" => {
            let c = adj(0, 0.16667) * short;
            poly(1.0, 1.0, &[(0.0, 0.0), (w - c, 0.0), (w, c), (w, h), (0.0, h)])
        }
        "snip2SameRect" => {
            let c = adj(0, 0.16667) * short;
            poly(1.0, 1.0, &[(c, 0.0), (w - c, 0.0), (w, c), (w, h), (0.0, h), (0.0, c)])
        }
        "foldedCorner" => {
            let c = adj(0, 0.16667) * short;
            poly(1.0, 1.0, &[(0.0, 0.0), (w, 0.0), (w, h - c), (w - c, h), (0.0, h)])
        }
        "triangle" | "isosceles-triangle" | "flowChartExtract" => poly(w, h, &[(adj(0, 0.5), 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "flowChartMerge" => poly(w, h, &[(0.0, 0.0), (1.0, 0.0), (0.5, 1.0)]),
        "rtTriangle" | "right-triangle" => poly(w, h, &[(0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "diamond" | "flowChartDecision" => poly(w, h, &[(0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)]),
        "parallelogram" | "flowChartInputOutput" => {
            let c = (adj(0, 0.25) * short / w.max(0.1)).clamp(0.0, 1.0);
            poly(w, h, &[(c, 0.0), (1.0, 0.0), (1.0 - c, 1.0), (0.0, 1.0)])
        }
        "trapezoid" => {
            let c = (adj(0, 0.25) * short / w.max(0.1)).clamp(0.0, 0.5);
            poly(w, h, &[(c, 0.0), (1.0 - c, 0.0), (1.0, 1.0), (0.0, 1.0)])
        }
        "flowChartManualOperation" => poly(w, h, &[(0.0, 0.0), (1.0, 0.0), (0.8, 1.0), (0.2, 1.0)]),
        "pentagon" => ring(5, -std::f32::consts::FRAC_PI_2),
        "hexagon" | "flowChartPreparation" => {
            let c = (adj(0, 0.25) * short / w.max(0.1)).clamp(0.0, 0.5);
            poly(w, h, &[(c, 0.0), (1.0 - c, 0.0), (1.0, 0.5), (1.0 - c, 1.0), (c, 1.0), (0.0, 0.5)])
        }
        "heptagon" => ring(7, -std::f32::consts::FRAC_PI_2),
        "octagon" => poly(w, h, &[(0.29, 0.0), (0.71, 0.0), (1.0, 0.29), (1.0, 0.71), (0.71, 1.0), (0.29, 1.0), (0.0, 0.71), (0.0, 0.29)]),
        "decagon" => ring(10, 0.0),
        "dodecagon" => ring(12, 0.26),
        "star4" => star(4, adj(0, 0.19)),
        "star5" | "star" => star(5, 0.19),
        "star6" => star(6, 0.289),
        "star8" => star(8, adj(0, 0.375)),
        "star10" | "star12" => star(12, adj(0, 0.375)),
        "star16" | "star24" | "star32" => star(24, adj(0, 0.375)),
        "homePlate" | "pentagon-right" => {
            let c = 1.0 - (adj(0, 0.5) * short / w.max(0.1)).clamp(0.0, 1.0);
            poly(w, h, &[(0.0, 0.0), (c, 0.0), (1.0, 0.5), (c, 1.0), (0.0, 1.0)])
        }
        "chevron" => {
            let c = (adj(0, 0.5) * short / w.max(0.1)).clamp(0.0, 1.0);
            poly(w, h, &[(0.0, 0.0), (1.0 - c, 0.0), (1.0, 0.5), (1.0 - c, 1.0), (0.0, 1.0), (c, 0.5)])
        }
        "rightArrow" | "right-arrow" => {
            let (a, b, t) = (0.5 - shaft / 2.0, 0.5 + shaft / 2.0, 1.0 - along(w));
            poly(w, h, &[(0.0, a), (t, a), (t, 0.0), (1.0, 0.5), (t, 1.0), (t, b), (0.0, b)])
        }
        "leftArrow" | "left-arrow" => {
            let (a, b, t) = (0.5 - shaft / 2.0, 0.5 + shaft / 2.0, along(w));
            poly(w, h, &[(1.0, a), (t, a), (t, 0.0), (0.0, 0.5), (t, 1.0), (t, b), (1.0, b)])
        }
        "upArrow" | "up-arrow" => {
            let (a, b, t) = (0.5 - shaft / 2.0, 0.5 + shaft / 2.0, along(h));
            poly(w, h, &[(a, 1.0), (a, t), (0.0, t), (0.5, 0.0), (1.0, t), (b, t), (b, 1.0)])
        }
        "downArrow" | "down-arrow" => {
            let (a, b, t) = (0.5 - shaft / 2.0, 0.5 + shaft / 2.0, 1.0 - along(h));
            poly(w, h, &[(a, 0.0), (a, t), (0.0, t), (0.5, 1.0), (1.0, t), (b, t), (b, 0.0)])
        }
        "leftRightArrow" | "left-right-arrow" => {
            let (a, b, t) = (0.5 - shaft / 2.0, 0.5 + shaft / 2.0, along(w).min(0.5));
            poly(w, h, &[(0.0, 0.5), (t, 0.0), (t, a), (1.0 - t, a), (1.0 - t, 0.0), (1.0, 0.5), (1.0 - t, 1.0), (1.0 - t, b), (t, b), (t, 1.0)])
        }
        "upDownArrow" | "up-down-arrow" => {
            let (a, b, t) = (0.5 - shaft / 2.0, 0.5 + shaft / 2.0, along(h).min(0.5));
            poly(w, h, &[(0.5, 0.0), (1.0, t), (b, t), (b, 1.0 - t), (1.0, 1.0 - t), (0.5, 1.0), (0.0, 1.0 - t), (a, 1.0 - t), (a, t), (0.0, t)])
        }
        "plus" | "mathPlus" | "cross" => {
            let (x, y) = ((adj(0, 0.25) * short / w.max(0.1)).clamp(0.0, 0.5), (adj(0, 0.25) * short / h.max(0.1)).clamp(0.0, 0.5));
            poly(w, h, &[(x, 0.0), (1.0 - x, 0.0), (1.0 - x, y), (1.0, y), (1.0, 1.0 - y), (1.0 - x, 1.0 - y), (1.0 - x, 1.0), (x, 1.0), (x, 1.0 - y), (0.0, 1.0 - y), (0.0, y), (x, y)])
        }
        "mathMinus" => poly(w, h, &[(0.13, 0.38), (0.87, 0.38), (0.87, 0.62), (0.13, 0.62)]),
        "line" | "straightConnector1" => vec![Seg::Move(0.0, 0.0), Seg::Line(w, h)],
        "bentConnector2" => vec![Seg::Move(0.0, 0.0), Seg::Line(w, 0.0), Seg::Line(w, h)],
        "bentConnector3" | "bentConnector4" | "bentConnector5" => vec![Seg::Move(0.0, 0.0), Seg::Line(w * adj(0, 0.5), 0.0), Seg::Line(w * adj(0, 0.5), h), Seg::Line(w, h)],
        "curvedConnector2" | "curvedConnector3" | "curvedConnector4" | "curvedConnector5" => vec![Seg::Move(0.0, 0.0), Seg::Curve(w * 0.5, 0.0, w * 0.5, h, w, h)],
        "donut" => {
            let r = (adj(0, 0.25) * short).clamp(0.0, short / 2.0);
            let mut out = ellipse(0.0, 0.0, w, h);
            // The hole goes the other way round, so that it stays empty.
            let inner = ellipse(w - r, r, 2.0 * r - w, h - 2.0 * r);
            out.extend(inner);
            out
        }
        "arc" => arc(w / 2.0, h / 2.0, w / 2.0, h / 2.0, 270.0, 90.0, true),
        "pie" | "chord" => {
            let mut out = arc(w / 2.0, h / 2.0, w / 2.0, h / 2.0, 0.0, 270.0, true);
            if name == "pie" {
                out.push(Seg::Line(w / 2.0, h / 2.0));
            }
            out.push(Seg::Close);
            out
        }
        "wedgeRectCallout" | "rectangular-callout" | "wedgeRoundRectCallout" | "round-rectangular-callout" => {
            let (x, y) = (w * (0.5 + adj(0, -0.20833)), h * (0.5 + adj(1, 0.625)));
            let foot = if x < w / 2.0 { (w / 6.0, w * 5.0 / 12.0) } else { (w * 7.0 / 12.0, w * 5.0 / 6.0) };
            if y < 0.0 {
                poly(1.0, 1.0, &[(0.0, 0.0), (foot.0, 0.0), (x, y), (foot.1, 0.0), (w, 0.0), (w, h), (0.0, h)])
            } else {
                poly(1.0, 1.0, &[(0.0, 0.0), (w, 0.0), (w, h), (foot.1, h), (x, y), (foot.0, h), (0.0, h)])
            }
        }
        "wedgeEllipseCallout" | "cloudCallout" | "cloud" => ellipse(0.0, 0.0, w, h),
        "can" | "flowChartMagneticDisk" => {
            let e = (short * 0.125).min(h / 2.0);
            let mut out = vec![Seg::Move(0.0, e)];
            out.extend(arc(w / 2.0, e, w / 2.0, e, 180.0, 180.0, false));
            out.push(Seg::Line(w, h - e));
            out.extend(arc(w / 2.0, h - e, w / 2.0, e, 0.0, 180.0, false));
            out.push(Seg::Close);
            out.push(Seg::Move(0.0, e));
            out.extend(arc(w / 2.0, e, w / 2.0, e, 180.0, -180.0, false));
            // Back the same way, so that the line is drawn and nothing is filled twice.
            out.extend(arc(w / 2.0, e, w / 2.0, e, 0.0, 180.0, false));
            out
        }
        "heart" => vec![
            Seg::Move(w * 0.5, h * 0.25),
            Seg::Curve(w * 0.71, -h * 0.33, w * 1.52, h * 0.25, w * 0.5, h),
            Seg::Curve(-w * 0.52, h * 0.25, w * 0.29, -h * 0.33, w * 0.5, h * 0.25),
            Seg::Close,
        ],
        "teardrop" => {
            let mut out = vec![Seg::Move(w, 0.0), Seg::Line(w, h / 2.0)];
            out.extend(arc(w / 2.0, h / 2.0, w / 2.0, h / 2.0, 0.0, 270.0, false));
            out.push(Seg::Close);
            out
        }
        "leftBracket" | "leftBrace" => vec![Seg::Move(w, 0.0), Seg::Curve(w * 0.3, 0.0, w * 0.5, h * 0.4, 0.0, h * 0.5), Seg::Curve(w * 0.5, h * 0.6, w * 0.3, h, w, h)],
        "rightBracket" | "rightBrace" => vec![Seg::Move(0.0, 0.0), Seg::Curve(w * 0.7, 0.0, w * 0.5, h * 0.4, w, h * 0.5), Seg::Curve(w * 0.5, h * 0.6, w * 0.7, h, 0.0, h)],
        _ => vec![],
    }
}

/// Whether a form is only a line, so that it has nothing to fill.
pub fn is_line(name: &str) -> bool {
    name.contains("onnector") || matches!(name, "line" | "arc" | "leftBracket" | "rightBracket" | "leftBrace" | "rightBrace") && name != "flowChartConnector"
}

/// The path language of SVG and OpenDocument, in the units it is written in.
pub fn svg_path(text: &str) -> Vec<Seg> {
    let mut out: Vec<Seg> = vec![];
    let mut numbers: Vec<f32> = vec![];
    let mut command = 'M';
    let (mut x, mut y, mut start) = (0f32, 0f32, (0f32, 0f32));
    let mut last = None;
    let mut rest = text;
    while out.len() < 100_000 {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let Some(c) = rest.chars().next() else { break };
        if c.is_ascii_alphabetic() {
            command = c;
            numbers.clear();
            rest = &rest[1..];
            if c.eq_ignore_ascii_case(&'z') {
                out.push(Seg::Close);
                (x, y) = start;
            }
            continue;
        }
        let bytes = rest.as_bytes();
        let mut end = usize::from(matches!(bytes[0], b'-' | b'+'));
        let mut dot = false;
        while let Some(&b) = bytes.get(end) {
            match b {
                b'0'..=b'9' => {}
                b'.' if !dot => dot = true,
                b'e' | b'E' => if matches!(bytes.get(end + 1), Some(b'-' | b'+')) { end += 1 },
                _ => break,
            }
            end += 1;
        }
        let Some(n) = rest.get(..end).and_then(|n| n.parse::<f32>().ok()).filter(|n| n.is_finite()) else { break };
        rest = &rest[end..];
        numbers.push(n);
        let (dx, dy) = if command.is_ascii_lowercase() { (x, y) } else { (0.0, 0.0) };
        let need = match command.to_ascii_lowercase() { 'h' | 'v' => 1, 'm' | 'l' | 't' => 2, 's' | 'q' => 4, 'c' => 6, 'a' => 7, _ => break };
        if numbers.len() < need {
            continue;
        }
        let n = std::mem::take(&mut numbers);
        let mut control = None;
        match command.to_ascii_lowercase() {
            'm' => {
                (x, y) = (n[0] + dx, n[1] + dy);
                start = (x, y);
                out.push(Seg::Move(x, y));
                command = if command == 'm' { 'l' } else { 'L' };
                last = None;
                continue;
            }
            'h' => x = n[0] + dx,
            'v' => y = n[0] + dy,
            'c' => {
                out.push(Seg::Curve(n[0] + dx, n[1] + dy, n[2] + dx, n[3] + dy, n[4] + dx, n[5] + dy));
                control = Some((n[2] + dx, n[3] + dy));
                (x, y) = (n[4] + dx, n[5] + dy);
            }
            's' => {
                let (cx, cy) = last.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy));
                out.push(Seg::Curve(cx, cy, n[0] + dx, n[1] + dy, n[2] + dx, n[3] + dy));
                control = Some((n[0] + dx, n[1] + dy));
                (x, y) = (n[2] + dx, n[3] + dy);
            }
            'q' => {
                let (cx, cy, ex, ey) = (n[0] + dx, n[1] + dy, n[2] + dx, n[3] + dy);
                out.push(quadratic((x, y), (cx, cy), (ex, ey)));
                (x, y) = (ex, ey);
            }
            // Arcs are rare here; their ends are what matters.
            'a' => (x, y) = (n[5] + dx, n[6] + dy),
            _ => (x, y) = (n[0] + dx, n[1] + dy),
        }
        if !matches!(command.to_ascii_lowercase(), 'c' | 's' | 'q') {
            out.push(Seg::Line(x, y));
        }
        last = control;
    }
    out
}

pub fn quadratic(a: (f32, f32), c: (f32, f32), b: (f32, f32)) -> Seg {
    let mid = |p: f32, c: f32| p + (c - p) * 2.0 / 3.0;
    Seg::Curve(mid(a.0, c.0), mid(a.1, c.1), mid(b.0, c.0), mid(b.1, c.1), b.0, b.1)
}

pub fn scale(path: &mut [Seg], kx: f32, ky: f32, dx: f32, dy: f32) {
    for seg in path {
        *seg = match *seg {
            Seg::Move(x, y) => Seg::Move(x * kx + dx, y * ky + dy),
            Seg::Line(x, y) => Seg::Line(x * kx + dx, y * ky + dy),
            Seg::Curve(a, b, c, d, e, f) => Seg::Curve(a * kx + dx, b * ky + dy, c * kx + dx, d * ky + dy, e * kx + dx, f * ky + dy),
            Seg::Close => Seg::Close,
        };
    }
}

/// Makes a shape larger with all that is drawn in it; its text keeps its size.
pub fn stretch(s: &mut Shape, kx: f32, ky: f32) {
    (s.x, s.y, s.w, s.h) = (s.x * kx, s.y * ky, s.w * kx, s.h * ky);
    scale(&mut s.form, kx, ky, 0.0, 0.0);
    for kid in &mut s.kids {
        stretch(std::sync::Arc::make_mut(kid), kx, ky);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(svg_path("M1,2 l3-1.5.5 1z"), [Seg::Move(1.0, 2.0), Seg::Line(4.0, 0.5), Seg::Line(4.5, 1.5), Seg::Close]);
        assert_eq!(svg_path("m 1 1 h 2 V 5"), [Seg::Move(1.0, 1.0), Seg::Line(3.0, 1.0), Seg::Line(3.0, 5.0)]);
        for odd in ["", "x", "1", "M", "M1", "M1e99999 2", "é", "M1 2é", "M-", "L--1"] {
            svg_path(odd);
        }
        for name in ["rightArrow", "donut", "can", "star5", "what"] {
            preset(name, 0.0, 0.0, &[f32::NAN, 1e30]);
        }
        assert_eq!(preset("diamond", 10.0, 20.0, &[]).len(), 5);
    }
}
