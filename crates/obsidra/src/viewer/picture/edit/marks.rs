//! What is drawn on a picture. The same code draws it on the screen and into the full picture.

use gtk::cairo::{self, Matrix};
use gtk::pango;
use obsidra_core::retouch::{Look, Painter, Pixels, toned};
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

pub type Point = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Arrow,
    Line,
    Box,
    Ellipse,
    Pen,
    Marker,
    Text,
    Number,
    /// Squares of one colour each instead of the picture.
    Pixels,
    Cover,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub kind: Kind,
    /// Two for most, which are its ends or corners; all of them for the pens; one for words and numbers.
    /// In pixels, the way the picture lay when it was drawn.
    pub points: Vec<Point>,
    pub colour: [f64; 3],
    /// Of the line, in pixels. Words and numbers grow with it; for `Pixels` it is the side of a square.
    pub width: f64,
    pub text: String,
    /// From there to the pixels of the file.
    pub to: Matrix,
}

/// Left, top, right, bottom.
pub type Bounds = [f64; 4];

/// Handles of a box: the corners, then the sides, as directions from the middle.
pub const AROUND: [(i32, i32); 8] = [(-1, -1), (1, -1), (1, 1), (-1, 1), (0, -1), (1, 0), (0, 1), (-1, 0)];

pub fn matrix(look: &Look, size: Point) -> Matrix {
    let [a, b, c, d, e, f] = look.matrix(size);
    Matrix::new(a, b, c, d, e, f)
}

/// The box around another one after it was turned.
pub fn around(m: &Matrix, [l, t, r, b]: Bounds) -> Bounds {
    let all = [(l, t), (r, t), (r, b), (l, b)].map(|(x, y)| m.transform_point(x, y));
    let of = |pick: fn(&Point) -> f64, best: fn(f64, f64) -> f64| all.iter().map(pick).reduce(best).unwrap_or_default();
    [of(|p| p.0, f64::min), of(|p| p.1, f64::min), of(|p| p.0, f64::max), of(|p| p.1, f64::max)]
}

fn far((ax, ay): Point, (bx, by): Point) -> f64 {
    (ax - bx).hypot(ay - by)
}

/// How far a point is from the line between two others.
fn beside(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let long = dx * dx + dy * dy;
    let t = if long > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
    far(p, (a.0 + t * dx, a.1 + t * dy))
}

/// Dark on a light ground, light on a dark one.
fn on(colour: [f64; 3]) -> [f64; 3] {
    if colour[0] * 0.3 + colour[1] * 0.59 + colour[2] * 0.11 > 0.68 { [0.1; 3] } else { [1.0; 3] }
}

/// The colours of the squares that stand for a part of the picture.
pub struct Cells {
    across: usize,
    colours: Vec<[f32; 4]>,
}

impl Mark {
    pub fn is_box(&self) -> bool {
        matches!(self.kind, Kind::Box | Kind::Ellipse | Kind::Pixels | Kind::Cover)
    }

    /// Too small to have been meant.
    pub fn is_nothing(&self, least: f64) -> bool {
        match self.kind {
            Kind::Pen | Kind::Marker | Kind::Number => false,
            Kind::Text => self.text.trim().is_empty(),
            Kind::Arrow | Kind::Line => far(self.points[0], self.points[1]) < least,
            _ => { let [l, t, r, b] = self.corners(); r - l < least || b - t < least }
        }
    }

    pub fn corners(&self) -> Bounds {
        let ((ax, ay), (bx, by)) = (self.points[0], self.points[self.points.len() - 1]);
        [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
    }

    /// The side of the squares for a box of this size: too large to guess at letters.
    pub fn grain(&self, unit: f64) -> f64 {
        let [l, t, r, b] = self.corners();
        ((r - l).min(b - t) / 4.0).clamp(unit * 7.0, unit * 40.0).round().max(3.0)
    }

    pub fn font(&self) -> f64 {
        self.width * 5.5
    }

    fn radius(&self) -> f64 {
        self.width * 3.2
    }

    fn line(&self) -> f64 {
        if self.kind == Kind::Marker { self.width * 4.5 } else { self.width }
    }

    fn layout(&self, cr: Option<&cairo::Context>) -> pango::Layout {
        let context = match cr {
            Some(cr) => pangocairo::functions::create_context(cr),
            None => pango::prelude::FontMapExt::create_context(&pangocairo::FontMap::default()),
        };
        // Sizes that do not follow the pixels of the screen, so that lines are as long in the file.
        let mut options = cairo::FontOptions::new().expect("cairo works");
        options.set_hint_style(cairo::HintStyle::None);
        options.set_hint_metrics(cairo::HintMetrics::Off);
        pangocairo::functions::context_set_font_options(&context, Some(&options));
        context.set_round_glyph_positions(false);
        let layout = pango::Layout::new(&context);
        let mut font = pango::FontDescription::from_string("Sans");
        let size = if self.kind == Kind::Number { self.radius() * if self.text.len() > 2 { 0.85 } else { 1.15 } } else { self.font() };
        font.set_weight(if self.kind == Kind::Number { pango::Weight::Bold } else { pango::Weight::Semibold });
        font.set_absolute_size(size * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        layout.set_text(&self.text);
        layout
    }

    fn text_size(&self) -> Point {
        let (w, h) = self.layout(None).size();
        let scale = f64::from(pango::SCALE);
        (f64::from(w) / scale, f64::from(h) / scale)
    }

    /// All that it covers.
    pub fn bounds(&self) -> Bounds {
        let (x, y) = self.points[0];
        let [l, t, r, b] = match self.kind {
            Kind::Text => {
                let (w, h) = self.text_size();
                [x, y, x + w, y + h]
            }
            Kind::Number => { let r = self.radius(); [x - r, y - r, x + r, y + r] }
            Kind::Pixels | Kind::Cover => self.corners(),
            _ => self.points.iter().fold([x, y, x, y], |[l, t, r, b], p| [l.min(p.0), t.min(p.1), r.max(p.0), b.max(p.1)]),
        };
        let more = match self.kind {
            Kind::Arrow => self.width * 2.6,
            Kind::Pixels | Kind::Cover => 0.0,
            Kind::Text => self.width * 0.6,
            _ => self.line() / 2.0 + 1.0,
        };
        [l - more, t - more, r + more, b + more]
    }

    pub fn hit(&self, p: Point, slack: f64) -> bool {
        let near = slack.max(self.line() / 2.0 + slack / 2.0);
        let within = |[l, t, r, b]: Bounds, by: f64| p.0 >= l - by && p.0 <= r + by && p.1 >= t - by && p.1 <= b + by;
        match self.kind {
            Kind::Arrow | Kind::Line | Kind::Pen | Kind::Marker => self.points.len() == 1 && far(p, self.points[0]) <= near || self.points.windows(2).any(|w| beside(p, w[0], w[1]) <= near),
            Kind::Box => { let c = self.corners(); within(c, near) && !within(c, -near) }
            Kind::Ellipse => {
                let [l, t, r, b] = self.corners();
                let (rx, ry) = (((r - l) / 2.0).max(1.0), ((b - t) / 2.0).max(1.0));
                let far = ((p.0 - (l + r) / 2.0) / rx).hypot((p.1 - (t + b) / 2.0) / ry);
                (far - 1.0).abs() * rx.min(ry) <= near
            }
            _ => within(self.bounds(), slack / 2.0),
        }
    }

    /// Where it can be pulled into another shape.
    pub fn handles(&self) -> Vec<Point> {
        match self.kind {
            Kind::Arrow | Kind::Line => self.points.clone(),
            Kind::Text => { let [_, _, r, b] = self.bounds(); vec![(r, b)] }
            _ if self.is_box() => {
                let [l, t, r, b] = self.corners();
                AROUND.iter().map(|&(x, y)| ((l + r + f64::from(x) * (r - l)) / 2.0, (t + b + f64::from(y) * (b - t)) / 2.0)).collect()
            }
            _ => vec![],
        }
    }

    /// The same after a handle was pulled to `p`. `even`: level, upright or slanting by half; as wide as high.
    pub fn pulled(&self, handle: usize, p: Point, even: bool) -> Self {
        let mut new = self.clone();
        match self.kind {
            Kind::Arrow | Kind::Line => {
                let other = self.points[1 - handle];
                new.points[handle] = if even { straight(other, p) } else { p };
            }
            Kind::Text => {
                let [_, _, r, b] = self.bounds();
                let (x, y) = self.points[0];
                let by = ((p.0 - x) / (r - x).max(1.0)).max((p.1 - y) / (b - y).max(1.0));
                new.width = (self.width * by).max(1.0);
            }
            _ => {
                let [mut l, mut t, mut r, mut b] = self.corners();
                let (x, y) = AROUND[handle];
                match x { -1 => l = p.0, 1 => r = p.0, _ => {} }
                match y { -1 => t = p.1, 1 => b = p.1, _ => {} }
                if even && x != 0 && y != 0 {
                    let side = (r - l).abs().max((b - t).abs());
                    if x < 0 { l = r - side * (r - l).signum() } else { r = l + side * (r - l).signum() }
                    if y < 0 { t = b - side * (b - t).signum() } else { b = t + side * (b - t).signum() }
                }
                new.points = vec![(l, t), (r, b)];
            }
        }
        new
    }

    pub fn moved(&self, dx: f64, dy: f64) -> Self {
        let mut new = self.clone();
        new.points.iter_mut().for_each(|p| *p = (p.0 + dx, p.1 + dy));
        new
    }

    /// Looks at the picture under it. `shrink`: pixels of `from` for each of the file.
    pub fn cells(&self, from: &Pixels, shrink: f64, look: &Look) -> Option<Cells> {
        if self.kind != Kind::Pixels {
            return None;
        }
        let tone = look.tone();
        let [l, t, r, b] = self.corners();
        let side = self.width;
        let (across, down) = (((r - l) / side).ceil().max(1.0) as usize, ((b - t) / side).ceil().max(1.0) as usize);
        let colours = (0..across * down).map(|i| {
            let place = self.to.transform_point(l + ((i % across) as f64 + 0.5) * side, t + ((i / across) as f64 + 0.5) * side);
            let [r, g, b, a] = from.average((place.0 * shrink, place.1 * shrink), side / 2.0 * shrink);
            let c = tone.as_ref().map_or([r, g, b], |tone| toned(tone, [r, g, b]));
            // Not quite the average, so that nobody can find out by trying which words give these squares.
            let off = ((i as u32).wrapping_mul(2_654_435_761) >> 24) as f32 / 255.0 * 0.07 - 0.035;
            [(c[0] + off).clamp(0.0, 1.0), (c[1] + off).clamp(0.0, 1.0), (c[2] + off).clamp(0.0, 1.0), a]
        });
        Some(Cells { across, colours: colours.collect() })
    }

    /// Draws it where the matrix of `cr` puts it.
    pub fn paint(&self, cr: &cairo::Context, cells: Option<&Cells>) -> Result<(), cairo::Error> {
        let [r, g, b] = self.colour;
        cr.set_source_rgb(r, g, b);
        cr.set_line_width(self.line());
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        let (x, y) = self.points[0];
        match self.kind {
            Kind::Arrow => {
                let (tx, ty) = self.points[1];
                let long = far((x, y), (tx, ty)).max(0.1);
                let (ux, uy) = ((tx - x) / long, (ty - y) / long);
                let w = self.width;
                // The head never takes more than most of a short arrow.
                let small = (long / (w * 7.0)).min(1.0);
                let at = |along: f64, side: f64| (x + ux * along - uy * side, y + uy * along + ux * side);
                let (head, wide, neck) = (w * 5.0 * small, w * 2.3 * small, w * 0.62 * small);
                let shape = [at(0.0, -w * 0.18), at(long - head * 0.86, -neck), at(long - head, -wide), at(long, 0.0), at(long - head, wide), at(long - head * 0.86, neck), at(0.0, w * 0.18)];
                shape.iter().for_each(|p| cr.line_to(p.0, p.1));
                cr.close_path();
                cr.fill_preserve()?;
                cr.set_line_width(w * 0.5 * small);
                cr.stroke()
            }
            Kind::Line => {
                cr.move_to(x, y);
                cr.line_to(self.points[1].0, self.points[1].1);
                cr.stroke()
            }
            Kind::Box => {
                let [l, t, r, b] = self.corners();
                let round = (self.width * 1.2).min((r - l).min(b - t) / 2.0);
                for (x, y, from) in [(r - round, t + round, -0.5), (r - round, b - round, 0.0), (l + round, b - round, 0.5), (l + round, t + round, 1.0)] {
                    cr.arc(x, y, round, from * PI, (from + 0.5) * PI);
                }
                cr.close_path();
                cr.stroke()
            }
            Kind::Ellipse => {
                let [l, t, r, b] = self.corners();
                cr.save()?;
                cr.translate((l + r) / 2.0, (t + b) / 2.0);
                cr.scale(((r - l) / 2.0).max(0.1), ((b - t) / 2.0).max(0.1));
                cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
                cr.restore()?;
                cr.stroke()
            }
            Kind::Pen | Kind::Marker => {
                if self.kind == Kind::Marker {
                    cr.set_source_rgba(r, g, b, 0.42);
                    if self.points.len() > 1 {
                        cr.set_line_cap(cairo::LineCap::Butt);
                    }
                }
                // Through the middle of each step, which turns the corners of the hand's way into curves.
                cr.move_to(x, y);
                let mut now = (x, y);
                for w in self.points.windows(2) {
                    let (p, middle) = (w[0], ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0));
                    let near = |a: Point| ((a.0 + 2.0 * p.0) / 3.0, (a.1 + 2.0 * p.1) / 3.0);
                    let (one, two) = (near(now), near(middle));
                    cr.curve_to(one.0, one.1, two.0, two.1, middle.0, middle.1);
                    now = middle;
                }
                let last = self.points[self.points.len() - 1];
                cr.line_to(last.0, last.1);
                cr.stroke()
            }
            Kind::Text => {
                cr.move_to(x, y);
                pangocairo::functions::show_layout(cr, &self.layout(Some(cr)));
                cr.new_path();
                Ok(())
            }
            Kind::Number => {
                cr.arc(x, y, self.radius(), 0.0, TAU);
                cr.fill()?;
                let layout = self.layout(Some(cr));
                let (ink, _) = layout.extents();
                let scale = f64::from(pango::SCALE);
                let [r, g, b] = on(self.colour);
                cr.set_source_rgb(r, g, b);
                cr.move_to(x - (f64::from(ink.x()) + f64::from(ink.width()) / 2.0) / scale, y - (f64::from(ink.y()) + f64::from(ink.height()) / 2.0) / scale);
                pangocairo::functions::show_layout(cr, &layout);
                cr.new_path();
                Ok(())
            }
            // Nothing of what is below may shine through, not even at the edge.
            Kind::Cover | Kind::Pixels => {
                let [l, t, r, b] = self.corners();
                cr.save()?;
                cr.set_antialias(cairo::Antialias::None);
                cr.set_operator(cairo::Operator::Source);
                if let Some(cells) = cells {
                    let side = self.width;
                    for (i, [cr_, cg, cb, ca]) in cells.colours.iter().enumerate() {
                        let (x, y) = (l + (i % cells.across) as f64 * side, t + (i / cells.across) as f64 * side);
                        cr.set_source_rgba((*cr_).into(), (*cg).into(), (*cb).into(), (*ca).into());
                        cr.rectangle(x, y, side.min(r - x), side.min(b - y));
                        cr.fill()?;
                    }
                } else {
                    cr.rectangle(l, t, r - l, b - t);
                    cr.fill()?;
                }
                cr.restore()
            }
        }
    }
}

/// `p`, moved so that the way from `from` is level, upright or half between.
pub fn straight(from: Point, p: Point) -> Point {
    let (dx, dy) = (p.0 - from.0, p.1 - from.1);
    let angle = (dy.atan2(dx) / (PI / 4.0)).round() * PI / 4.0;
    let long = dx * angle.cos() + dy * angle.sin();
    (from.0 + long * angle.cos(), from.1 + long * angle.sin())
}

/// Draws them into the rows of the finished picture.
pub fn painter(marks: Vec<Mark>, look: Look) -> Painter {
    /// Pixels side by side that are drawn together. Cairo has a limit, and rows can be longer.
    const TILE: usize = 4096;
    let marks = Arc::new(marks);
    Box::new(move |pixels| {
        let size = (pixels.wide as f64, pixels.high as f64);
        let (area, laid) = (look.area(size), matrix(&look, size));
        let place = Matrix::multiply(&laid, &Matrix::new(1.0, 0.0, 0.0, 1.0, -area.x, -area.y));
        let all: Vec<_> = (0..marks.len()).map(|i| {
            let m = &marks[i];
            let to = Matrix::multiply(&m.to, &place);
            (i, to, around(&to, m.bounds()), m.cells(pixels, 1.0, &look))
        }).collect();
        let marks = marks.clone();
        Box::new(move |band, first| {
            let wide = area.w as usize;
            let rows = band.len() / 4 / wide;
            for left in (0..wide).step_by(TILE) {
                let w = TILE.min(wide - left);
                let (x, y) = (left as f64, first as f64);
                let here: Vec<_> = all.iter().filter(|(_, _, [l, t, r, b], _)| *r >= x && *l <= x + w as f64 && *b >= y && *t <= y + rows as f64).collect();
                if here.is_empty() {
                    continue;
                }
                let line = |row: usize| (row * wide + left) * 4..(row * wide + left + w) * 4;
                let mut tile = Vec::with_capacity(w * rows * 4);
                for row in 0..rows {
                    for p in band[line(row)].as_chunks::<4>().0 {
                        let on = |v: u8| ((u32::from(v) * u32::from(p[3]) + 127) / 255) as u8;
                        tile.extend(u32::from_be_bytes([p[3], on(p[0]), on(p[1]), on(p[2])]).to_ne_bytes());
                    }
                }
                let Ok(mut surface) = cairo::ImageSurface::create_for_data(tile, cairo::Format::ARgb32, w as i32, rows as i32, w as i32 * 4) else { continue };
                if let Ok(cr) = cairo::Context::new(&surface) {
                    for (i, to, _, cells) in here {
                        cr.set_matrix(Matrix::multiply(to, &Matrix::new(1.0, 0.0, 0.0, 1.0, -x, -y)));
                        let _ = marks[*i].paint(&cr, cells.as_ref());
                    }
                }
                let Ok(data) = surface.data() else { continue };
                for row in 0..rows {
                    for (p, new) in band[line(row)].as_chunks_mut::<4>().0.iter_mut().zip(data[row * w * 4..].as_chunks::<4>().0) {
                        let [a, r, g, b] = u32::from_ne_bytes(*new).to_be_bytes();
                        let off = |v: u8| if a == 0 { 0 } else { ((u32::from(v) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8 };
                        *p = [off(r), off(g), off(b), a];
                    }
                }
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn mark(kind: Kind, points: &[Point]) -> Mark {
        Mark { kind, points: points.to_vec(), colour: [1.0, 0.0, 0.0], width: 4.0, text: "7".into(), to: Matrix::identity() }
    }

    #[test]
    fn found_where_they_are() {
        let line = mark(Kind::Line, &[(0.0, 0.0), (100.0, 0.0)]);
        assert!(line.hit((50.0, 5.0), 6.0) && !line.hit((50.0, 20.0), 6.0) && !line.hit((120.0, 0.0), 6.0));
        let frame = mark(Kind::Box, &[(100.0, 80.0), (0.0, 0.0)]);
        assert!(frame.hit((1.0, 40.0), 6.0) && !frame.hit((50.0, 40.0), 6.0), "a frame is empty inside");
        assert!(mark(Kind::Cover, &[(0.0, 0.0), (100.0, 80.0)]).hit((50.0, 40.0), 6.0));
        let ring = mark(Kind::Ellipse, &[(0.0, 0.0), (100.0, 80.0)]);
        assert!(ring.hit((100.0, 40.0), 4.0) && !ring.hit((0.0, 0.0), 4.0) && !ring.hit((50.0, 40.0), 4.0));
        assert!(line.is_nothing(200.0) && !frame.is_nothing(3.0));
    }

    #[test]
    fn pulled_by_a_corner() {
        let frame = mark(Kind::Box, &[(0.0, 0.0), (100.0, 80.0)]);
        assert_eq!(frame.pulled(0, (10.0, 20.0), false).corners(), [10.0, 20.0, 100.0, 80.0]);
        assert_eq!(frame.pulled(5, (130.0, 999.0), false).corners(), [0.0, 0.0, 130.0, 80.0]);
        assert_eq!(frame.pulled(2, (50.0, 60.0), true).corners(), [0.0, 0.0, 60.0, 60.0]);
        // Over the opposite corner.
        assert_eq!(frame.pulled(0, (150.0, 90.0), false).corners(), [100.0, 80.0, 150.0, 90.0]);
        let line = mark(Kind::Line, &[(0.0, 0.0), (100.0, 0.0)]).pulled(1, (80.0, 9.0), true);
        assert_eq!(line.points[1].1.round(), 0.0);
    }

    #[test]
    fn what_is_hidden_is_gone() {
        // Stripes of black and white, one pixel wide.
        let (w, h) = (200usize, 100usize);
        let stripes = || Pixels::new((0..w * h * 3).map(|i| if i / 3 % w % 2 == 0 { 0 } else { 255 }).collect(), (w, h), w * 3, 3, 1).unwrap();
        for kind in [Kind::Pixels, Kind::Cover] {
            for look in [Look::default(), Look { quarters: 1, mirrored: true, angle: 7.0, ..Look::default() }] {
                let hide = Mark { width: 10.0, ..mark(kind, &[(40.0, 20.0), (160.0, 80.0)]) };
                let pixels = stripes();
                let made = painter(vec![hide.clone()], look);
                let paint = made(&pixels);
                let size = (w as f64, h as f64);
                let area = look.area(size);
                let mut all = vec![255u8; area.w as usize * area.h as usize * 4];
                // In two bands, as when it is saved.
                let half = area.w as usize * 4 * 37;
                let (one, two) = all.split_at_mut(half);
                paint(one, 0);
                paint(two, 37);
                let to = Matrix::multiply(&matrix(&look, size), &Matrix::new(1.0, 0.0, 0.0, 1.0, -area.x, -area.y));
                for (x, y) in [(60.5, 40.5), (61.5, 40.5), (100.5, 50.5), (150.5, 70.5)] {
                    let (x, y) = to.transform_point(x, y);
                    let p = &all[(y as usize * area.w as usize + x as usize) * 4..][..4];
                    if kind == Kind::Cover { assert_eq!(p, [255, 0, 0, 255]) } else { assert!(p[..3].iter().all(|v| (100..=155).contains(v)), "{p:?}") }
                }
            }
        }
    }
}
