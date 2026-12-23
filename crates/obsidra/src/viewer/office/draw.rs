//! Draws forms, pictures and letters on the screen through GSK, or on paper and thumbnails through cairo.
//! One way to say what a page looks like, two places to put it.

use adw::prelude::*;
use gtk::gdk_pixbuf::Pixbuf;
use gtk::{cairo, gdk, graphene, gsk, pango};
use obsidra_core::doc::shape::{Fill, Seg, Stroke};
use obsidra_core::doc::{Border, Rgb, Under};

pub enum Canvas<'a> {
    Screen(&'a gtk::Snapshot, &'a dyn Fn(u32) -> Option<gdk::Texture>),
    Paper(&'a cairo::Context, &'a dyn Fn(u32) -> Option<Pixbuf>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Area { x, y, w, h }
    }

    fn rect(&self) -> graphene::Rect {
        graphene::Rect::new(self.x, self.y, self.w, self.h)
    }

    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// A colour of the style sheet, by its name.
#[allow(deprecated)] // They have no other way into a drawing.
pub fn named(widget: &impl IsA<gtk::Widget>, name: &str) -> gdk::RGBA {
    widget.style_context().lookup_color(name).unwrap_or(gdk::RGBA::BLACK)
}

pub fn rgba(c: Rgb, solid: f32) -> gdk::RGBA {
    gdk::RGBA::new(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, solid)
}

fn source(cr: &cairo::Context, c: &gdk::RGBA) {
    cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
}

fn trace(cr: &cairo::Context, form: &[Seg]) {
    cr.new_path();
    for s in form {
        match *s {
            Seg::Move(x, y) => cr.move_to(x as f64, y as f64),
            Seg::Line(x, y) => cr.line_to(x as f64, y as f64),
            Seg::Curve(a, b, c, d, e, f) => cr.curve_to(a as f64, b as f64, c as f64, d as f64, e as f64, f as f64),
            Seg::Close => cr.close_path(),
        }
    }
}

fn path(form: &[Seg]) -> gsk::Path {
    let path = gsk::PathBuilder::new();
    for s in form {
        match *s {
            Seg::Move(x, y) => path.move_to(x, y),
            Seg::Line(x, y) => path.line_to(x, y),
            Seg::Curve(a, b, c, d, e, f) => path.cubic_to(a, b, c, d, e, f),
            Seg::Close => path.close(),
        }
    }
    path.to_path()
}

/// Where a gradient at this angle starts and ends in a box.
fn along(area: &Area, degrees: f32) -> ((f32, f32), (f32, f32)) {
    let (s, c) = degrees.to_radians().sin_cos();
    let half = (area.w * c.abs() + area.h * s.abs()) / 2.0;
    let (x, y) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    ((x - c * half, y - s * half), (x + c * half, y + s * half))
}

impl Canvas<'_> {
    pub fn colour(&self, area: &Area, colour: &gdk::RGBA) {
        match self {
            Canvas::Screen(s, _) => s.append_color(colour, &area.rect()),
            Canvas::Paper(cr, _) => {
                source(cr, colour);
                cr.rectangle(area.x as f64, area.y as f64, area.w as f64, area.h as f64);
                let _ = cr.fill();
            }
        }
    }

    pub fn save(&self) {
        match self {
            Canvas::Screen(s, _) => s.save(),
            Canvas::Paper(cr, _) => _ = cr.save(),
        }
    }

    pub fn restore(&self) {
        match self {
            Canvas::Screen(s, _) => s.restore(),
            Canvas::Paper(cr, _) => _ = cr.restore(),
        }
    }

    pub fn shift(&self, x: f32, y: f32) {
        match self {
            Canvas::Screen(s, _) => s.translate(&graphene::Point::new(x, y)),
            Canvas::Paper(cr, _) => cr.translate(x as f64, y as f64),
        }
    }

    pub fn scale(&self, x: f32, y: f32) {
        match self {
            Canvas::Screen(s, _) => s.scale(x, y),
            Canvas::Paper(cr, _) => if x != 0.0 && y != 0.0 { cr.scale(x as f64, y as f64) },
        }
    }

    pub fn turn(&self, degrees: f32) {
        match self {
            Canvas::Screen(s, _) => s.rotate(degrees),
            Canvas::Paper(cr, _) => cr.rotate(degrees.to_radians() as f64),
        }
    }

    pub fn clip(&self, area: &Area) {
        match self {
            Canvas::Screen(s, _) => s.push_clip(&area.rect()),
            Canvas::Paper(cr, _) => {
                let _ = cr.save();
                cr.rectangle(area.x as f64, area.y as f64, area.w as f64, area.h as f64);
                cr.clip();
            }
        }
    }

    pub fn unclip(&self) {
        match self {
            Canvas::Screen(s, _) => s.pop(),
            Canvas::Paper(cr, _) => _ = cr.restore(),
        }
    }

    pub fn text(&self, x: f32, y: f32, layout: &pango::Layout, ink: &gdk::RGBA) {
        self.save();
        self.shift(x, y);
        match self {
            Canvas::Screen(s, _) => s.append_layout(layout, ink),
            Canvas::Paper(cr, _) => {
                source(cr, ink);
                cr.move_to(0.0, 0.0);
                pangocairo::functions::show_layout(cr, layout);
            }
        }
        self.restore();
    }

    /// `crop` is what is cut off at the top, right, bottom and left, as parts of 1. False while the picture is not there.
    pub fn picture(&self, id: u32, area: &Area, crop: [f32; 4]) -> bool {
        let (kw, kh) = ((1.0 - crop[1] - crop[3]).max(0.01), (1.0 - crop[0] - crop[2]).max(0.01));
        let whole = Area::new(area.x - crop[3] * area.w / kw, area.y - crop[0] * area.h / kh, area.w / kw, area.h / kh);
        let cut = crop != [0.0; 4];
        match self {
            Canvas::Screen(s, find) => {
                let Some(texture) = find(id) else { return false };
                if cut {
                    self.clip(area);
                }
                s.append_scaled_texture(&texture, gsk::ScalingFilter::Trilinear, &whole.rect());
                if cut {
                    self.unclip();
                }
            }
            Canvas::Paper(cr, find) => {
                let Some(p) = find(id) else { return false };
                self.clip(area);
                cr.translate(whole.x as f64, whole.y as f64);
                let (kx, ky) = (whole.w as f64 / p.width() as f64, whole.h as f64 / p.height() as f64);
                if kx > 0.0 && ky > 0.0 {
                    cr.scale(kx, ky);
                    #[allow(deprecated)]
                    cr.set_source_pixbuf(&p, 0.0, 0.0);
                    let _ = cr.paint();
                }
                self.unclip();
            }
        }
        true
    }

    /// Fills and outlines a form whose box is `area`.
    pub fn form(&self, form: &[Seg], area: &Area, fill: &Fill, line: Option<&Stroke>, tone: &dyn Fn(Rgb) -> Rgb) {
        if form.is_empty() {
            return;
        }
        let round = path(form);
        match (self, fill) {
            (_, Fill::None) => {}
            (Canvas::Screen(s, _), Fill::Solid(c, a)) => s.append_fill(&round, gsk::FillRule::Winding, &rgba(tone(*c), *a)),
            (Canvas::Paper(cr, _), Fill::Solid(c, a)) => {
                trace(cr, form);
                source(cr, &rgba(tone(*c), *a));
                let _ = cr.fill();
            }
            (Canvas::Screen(s, _), Fill::Gradient(stops, way)) => {
                let stops: Vec<gsk::ColorStop> = stops.iter().map(|(at, c, a)| gsk::ColorStop::new(*at, rgba(tone(*c), *a))).collect();
                s.push_fill(&round, gsk::FillRule::Winding);
                match way {
                    Some(degrees) => {
                        let (a, b) = along(area, *degrees);
                        s.append_linear_gradient(&area.rect(), &graphene::Point::new(a.0, a.1), &graphene::Point::new(b.0, b.1), &stops);
                    }
                    None => s.append_radial_gradient(&area.rect(), &graphene::Point::new(area.x + area.w / 2.0, area.y + area.h / 2.0), (area.w * 0.71).max(0.1), (area.h * 0.71).max(0.1), 0.0, 1.0, &stops),
                }
                s.pop();
            }
            (Canvas::Paper(cr, _), Fill::Gradient(stops, way)) => {
                trace(cr, form);
                let add = |g: &cairo::Gradient| stops.iter().for_each(|(at, c, a)| {
                    let c = rgba(tone(*c), *a);
                    g.add_color_stop_rgba(*at as f64, c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
                });
                match way {
                    Some(degrees) => {
                        let (a, b) = along(area, *degrees);
                        let g = cairo::LinearGradient::new(a.0 as f64, a.1 as f64, b.0 as f64, b.1 as f64);
                        add(&g);
                        let _ = cr.set_source(&g);
                    }
                    None => {
                        let (x, y) = ((area.x + area.w / 2.0) as f64, (area.y + area.h / 2.0) as f64);
                        let g = cairo::RadialGradient::new(x, y, 0.0, x, y, (area.w.max(area.h) * 0.71).max(0.1) as f64);
                        add(&g);
                        let _ = cr.set_source(&g);
                    }
                }
                let _ = cr.fill();
            }
            (Canvas::Screen(s, _), Fill::Picture(id)) => {
                s.push_fill(&round, gsk::FillRule::Winding);
                self.picture(*id, area, [0.0; 4]);
                s.pop();
            }
            (Canvas::Paper(cr, _), Fill::Picture(id)) => {
                let _ = cr.save();
                trace(cr, form);
                cr.clip();
                self.picture(*id, area, [0.0; 4]);
                let _ = cr.restore();
            }
        }
        let Some(line) = line else { return };
        let colour = rgba(tone(line.colour), line.solid);
        let dash = line.dash.map(|(a, b)| [a * line.width, b * line.width]);
        match self {
            Canvas::Screen(s, _) => {
                let stroke = gsk::Stroke::new(line.width);
                stroke.set_line_join(gsk::LineJoin::Round);
                if let Some(d) = dash {
                    stroke.set_dash(&d);
                }
                s.append_stroke(&round, &stroke, &colour);
            }
            Canvas::Paper(cr, _) => {
                trace(cr, form);
                cr.set_line_width(line.width as f64);
                cr.set_line_join(cairo::LineJoin::Round);
                cr.set_dash(&dash.map(|d| d.map(f64::from)).unwrap_or_default()[..if dash.is_some() { 2 } else { 0 }], 0.0);
                source(cr, &colour);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
            }
        }
        self.arrows(form, line, &colour);
    }

    fn arrows(&self, form: &[Seg], line: &Stroke, colour: &gdk::RGBA) {
        let mut points: Vec<(f32, f32)> = vec![];
        for s in form {
            match *s {
                Seg::Move(x, y) | Seg::Line(x, y) => points.push((x, y)),
                Seg::Curve(a, b, c, d, x, y) => points.extend([(a, b), (c, d), (x, y)]),
                Seg::Close => return,
            }
        }
        points.dedup();
        let head = |tip: (f32, f32), from: (f32, f32)| {
            let long = (line.width * 4.0).max(5.0);
            let a = (tip.1 - from.1).atan2(tip.0 - from.0);
            let side = |turn: f32| (tip.0 - long * (a + turn).cos(), tip.1 - long * (a + turn).sin());
            let (l, r) = (side(0.42), side(-0.42));
            let form = [Seg::Move(tip.0, tip.1), Seg::Line(l.0, l.1), Seg::Line(r.0, r.1), Seg::Close];
            match self {
                Canvas::Screen(s, _) => s.append_fill(&path(&form), gsk::FillRule::Winding, colour),
                Canvas::Paper(cr, _) => {
                    trace(cr, &form);
                    source(cr, colour);
                    let _ = cr.fill();
                }
            }
        };
        if let [first, second, ..] = points[..] && line.arrows.0 {
            head(first, second);
        }
        if let [.., before, last] = points[..] && line.arrows.1 {
            head(last, before);
        }
    }

    /// The edge of a cell or paragraph, straight across or down.
    pub fn edge(&self, from: (f32, f32), to: (f32, f32), border: &Border, colour: &gdk::RGBA) {
        let flat = (from.1 - to.1).abs() < (from.0 - to.0).abs();
        let w = border.width;
        // Corners meet when each line is longer by half its width.
        let strip = |shift: f32, w: f32| if flat { Area::new(from.0 - w / 2.0, from.1 + shift - w / 2.0, to.0 - from.0 + w, w) } else { Area::new(from.0 + shift - w / 2.0, from.1 - w / 2.0, w, to.1 - from.1 + w) };
        match border.kind {
            Under::Double => {
                let thin = (w / 3.0).max(0.4);
                self.colour(&strip(-thin, thin), colour);
                self.colour(&strip(thin, thin), colour);
            }
            Under::Dotted => {
                let form = [Seg::Move(from.0, from.1), Seg::Line(to.0, to.1)];
                let dash = [w.max(0.75) * 3.0, w.max(0.75) * 2.0];
                match self {
                    Canvas::Screen(s, _) => {
                        let stroke = gsk::Stroke::new(w);
                        stroke.set_dash(&dash);
                        s.append_stroke(&path(&form), &stroke, colour);
                    }
                    Canvas::Paper(cr, _) => {
                        trace(cr, &form);
                        cr.set_line_width(w as f64);
                        cr.set_dash(&dash.map(f64::from), 0.0);
                        source(cr, colour);
                        let _ = cr.stroke();
                        cr.set_dash(&[], 0.0);
                    }
                }
            }
            _ => self.colour(&strip(0.0, w), colour),
        }
    }
}
