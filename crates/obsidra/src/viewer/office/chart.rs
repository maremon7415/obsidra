//! Draws the charts of documents, sheets and slides from the numbers saved with them.

use super::draw::Area;
use super::setter::{Item, Setter};
use gtk::{gdk, pango};
use obsidra_core::doc::chart::{Chart, Kind, Series};
use obsidra_core::doc::shape::{Fill, Seg, Stroke, arc, ellipse};
use obsidra_core::doc::{Rgb, number};

struct Pen<'a> {
    set: &'a Setter,
    ink: gdk::RGBA,
    size: f32,
    out: &'a mut Vec<Item>,
}

fn wide(layout: &pango::Layout) -> f32 {
    layout.size().0 as f32 / pango::SCALE as f32
}

impl Pen<'_> {
    /// Writes a word with its anchor at a point: 0 is its left or top, 1 its right or bottom.
    fn word(&mut self, text: &str, x: f32, y: f32, anchor: (f32, f32), room: f32, bold: bool) {
        let layout = self.set.label(text, if bold { self.size * 1.35 } else { self.size }, bold);
        if wide(&layout) > room {
            layout.set_width((room.max(4.0) * pango::SCALE as f32) as i32);
            layout.set_ellipsize(pango::EllipsizeMode::End);
        }
        let (w, h) = (wide(&layout), layout.size().1 as f32 / pango::SCALE as f32);
        self.out.push(Item::Mark { x: x - w * anchor.0, y: y - h * anchor.1, layout, ink: self.ink.with_alpha(if bold { 1.0 } else { 0.8 }) });
    }

    fn form(&mut self, form: Vec<Seg>, area: Area, fill: Fill, line: Option<Stroke>) {
        self.out.push(Item::Form(area, form, fill, line));
    }

    fn line(&mut self, points: &[(f32, f32)], colour: Rgb, width: f32) {
        let form: Vec<Seg> = points.iter().enumerate().map(|(i, p)| if i == 0 { Seg::Move(p.0, p.1) } else { Seg::Line(p.0, p.1) }).collect();
        self.form(form, Area::new(0.0, 0.0, 1.0, 1.0), Fill::None, Some(Stroke { width, colour, solid: 1.0, dash: None, arrows: (false, false) }));
    }

    fn dot(&mut self, x: f32, y: f32, r: f32, colour: Rgb) {
        self.form(ellipse(x - r, y - r, r * 2.0, r * 2.0), Area::new(x - r, y - r, r * 2.0, r * 2.0), Fill::Solid(colour, 1.0), None);
    }
}

fn say(v: f64, shares: bool) -> String {
    if shares {
        return format!("{:.0}%", v * 100.0);
    }
    let format = if v.abs() >= 1000.0 && v.fract().abs() < 1e-9 { "#,##0" } else { "General" };
    // Sums of steps end in noise, like 0.30000000000000004.
    number::Format::new(format).write((v * 1e9).round() / 1e9, false).text
}

pub fn lay(set: &Setter, chart: &Chart, area: Area, ink: gdk::RGBA, out: &mut Vec<Item>) {
    if area.w < 20.0 || area.h < 20.0 {
        return;
    }
    let size = (area.w.min(area.h * 1.4) / 34.0).clamp(5.0, 14.0);
    let mut pen = Pen { set, ink, size, out };
    let pad = size * 0.9;
    let mut plot = Area::new(area.x + pad, area.y + pad, area.w - pad * 2.0, area.h - pad * 2.0);
    if !chart.title.is_empty() {
        pen.word(&chart.title, plot.x + plot.w / 2.0, plot.y, (0.5, 0.0), plot.w, true);
        plot.y += size * 2.3;
        plot.h -= size * 2.3;
    }
    let round = matches!(chart.kind, Kind::Pie | Kind::Ring);
    if chart.legend {
        let entries: Vec<(String, Rgb)> = match (round, chart.series.first()) {
            (true, Some(s)) => s.each.iter().enumerate().map(|(i, c)| (chart.names.get(i).cloned().unwrap_or_else(|| (i + 1).to_string()), *c)).collect(),
            _ => chart.series.iter().map(|s| (s.name.clone(), s.colour)).collect(),
        };
        legend(&mut pen, &entries[..entries.len().min(24)], &mut plot);
    }
    if plot.w < 10.0 || plot.h < 10.0 {
        return;
    }
    match chart.kind {
        Kind::Pie | Kind::Ring => pie(&mut pen, chart, plot),
        Kind::Web => web(&mut pen, chart, plot),
        Kind::Bars => bars(&mut pen, chart, plot),
        _ => upright(&mut pen, chart, plot),
    }
}

/// Names below the chart, in as many lines as they need.
fn legend(pen: &mut Pen, entries: &[(String, Rgb)], plot: &mut Area) {
    let step = pen.size * 1.55;
    let mut lines: Vec<(f32, Vec<(f32, usize)>)> = vec![(0.0, vec![])];
    for (i, (name, _)) in entries.iter().enumerate() {
        let w = (wide(&pen.set.label(name, pen.size, false)) + pen.size * 2.6).min(plot.w);
        if lines.last().is_some_and(|l| l.0 + w > plot.w && !l.1.is_empty()) {
            lines.push((0.0, vec![]));
        }
        let last = lines.len() - 1;
        let at = lines[last].0;
        lines[last].1.push((at, i));
        lines[last].0 += w;
    }
    lines.truncate(((plot.h * 0.35 / step) as usize).max(1));
    let top = plot.y + plot.h - step * lines.len() as f32 + pen.size * 0.4;
    for (n, (whole, line)) in lines.iter().enumerate() {
        let y = top + step * n as f32 + step / 2.0;
        for (at, i) in line {
            let x = plot.x + (plot.w - whole) / 2.0 + at;
            let r = pen.size * 0.75;
            let mark = Area::new(x, y - r / 2.0, r, r);
            pen.form(ellipse(mark.x, mark.y, r, r), mark, Fill::Solid(entries[*i].1, 1.0), None);
            pen.word(&entries[*i].0, x + pen.size * 1.15, y, (0.0, 0.5), plot.w - pen.size * 2.0, false);
        }
    }
    plot.h -= step * lines.len() as f32 + pen.size * 0.8;
}

fn boxed(pen: &mut Pen, area: Area, colour: Rgb) {
    let form = vec![Seg::Move(area.x, area.y), Seg::Line(area.x + area.w, area.y), Seg::Line(area.x + area.w, area.y + area.h), Seg::Line(area.x, area.y + area.h), Seg::Close];
    pen.form(form, area, Fill::Solid(colour, 1.0), None);
}

/// Every how many names there is room for one.
fn thin(count: usize, room: f32, each: f32) -> usize {
    ((count as f32 * each / room.max(1.0)).ceil() as usize).max(1)
}

/// The sum of all series at each place, for charts of shares.
fn sums(chart: &Chart) -> Vec<f64> {
    (0..chart.length()).map(|i| chart.series.iter().filter_map(|s| s.values.get(i).copied().flatten()).map(f64::abs).sum::<f64>().max(1e-300)).collect()
}

/// Columns, lines, areas and points.
fn upright(pen: &mut Pen, chart: &Chart, plot: Area) {
    let (low, high, step) = chart.scale();
    let size = pen.size;
    let marks: Vec<f64> = (0..=((high - low) / step).round() as usize).map(|i| low + i as f64 * step).collect();
    let side = marks.iter().map(|m| wide(&pen.set.label(&say(*m, chart.shares), size, false))).fold(0.0, f32::max) + size * 0.7;
    let area = Area::new(plot.x + side, plot.y + size * 0.6, (plot.w - side).max(4.0), (plot.h - size * 2.4).max(4.0));
    let y = |v: f64| area.y + area.h * (1.0 - ((v - low) / (high - low)).clamp(0.0, 1.0) as f32);
    let faint = pen.ink.with_alpha(0.14);
    for m in &marks {
        let at = y(*m);
        pen.out.push(Item::Colour(Area::new(area.x, at - 0.25, area.w, 0.5), faint));
        pen.word(&say(*m, chart.shares), area.x - size * 0.5, at, (1.0, 0.5), side, false);
    }
    let count = chart.length();
    if chart.kind == Kind::Points {
        let all = || chart.series.iter().flat_map(|s| s.across.iter().copied());
        let (a, b) = all().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
        let (a, b, step) = obsidra_core::doc::chart::steps(if a > 0.0 && a < (b - a) { 0.0 } else { a }, b);
        let x = |v: f64| area.x + area.w * ((v - a) / (b - a)).clamp(0.0, 1.0) as f32;
        for i in 0..=((b - a) / step).round() as usize {
            let v = a + i as f64 * step;
            pen.word(&say(v, false), x(v), area.y + area.h + size * 0.5, (0.5, 0.0), area.w, false);
        }
        for s in &chart.series {
            for (v, at) in s.values.iter().zip(&s.across) {
                if let Some(v) = v {
                    pen.dot(x(*at), y(*v), size * 0.32, s.colour);
                }
            }
        }
        return;
    }
    let slot = area.w / count.max(1) as f32;
    let widest = chart.names.iter().take(60).map(|n| wide(&pen.set.label(n, size, false))).fold(size * 2.0, f32::max);
    let every = thin(count, area.w, (widest + size * 0.6).min(size * 9.0));
    for (i, name) in chart.names.iter().enumerate().step_by(every) {
        pen.word(name, area.x + slot * (i as f32 + 0.5), area.y + area.h + size * 0.5, (0.5, 0.0), slot * every as f32 - 1.0, false);
    }
    let total = if chart.shares { sums(chart) } else { vec![] };
    let share = |v: f64, i: usize| if chart.shares { v / total[i] } else { v };
    let columns: Vec<&Series> = chart.series.iter().filter(|s| matches!(s.kind, Kind::Columns | Kind::Bars)).collect();
    let (mut up, mut down) = (vec![0f64; count], vec![0f64; count]);
    let wide = slot * 0.72 / if chart.stacked { 1.0 } else { columns.len().max(1) as f32 };
    for (n, s) in columns.iter().enumerate() {
        for (i, v) in s.values.iter().enumerate() {
            let Some(v) = v.map(|v| share(v, i)) else { continue };
            let base = if !chart.stacked { 0.0 } else if v >= 0.0 { up[i] } else { down[i] };
            if chart.stacked {
                *if v >= 0.0 { &mut up[i] } else { &mut down[i] } += v;
            }
            let x = area.x + slot * (i as f32 + 0.14) + if chart.stacked { 0.0 } else { wide * n as f32 };
            let (a, b) = (y(base + v), y(base));
            boxed(pen, Area::new(x, a.min(b), wide * if chart.stacked { 1.0 } else { 0.92 }, (a - b).abs()), s.colour);
        }
    }
    let mut under = vec![0f64; count];
    for s in chart.series.iter().filter(|s| matches!(s.kind, Kind::Lines | Kind::Area)) {
        let at = |i: usize, v: f64| (area.x + slot * (i as f32 + 0.5), y(v));
        let below = under.clone();
        let mut run: Vec<(usize, f64)> = vec![];
        #[allow(clippy::needless_range_loop)]
        for i in 0..=s.values.len() {
            if let Some(v) = s.values.get(i).copied().flatten() {
                let v = share(v, i) + if chart.stacked { under[i] } else { 0.0 };
                if chart.stacked {
                    under[i] = v;
                }
                run.push((i, v));
                continue;
            }
            // A gap in the numbers is a gap in the line.
            let points: Vec<(f32, f32)> = run.iter().map(|(i, v)| at(*i, *v)).collect();
            if s.kind == Kind::Area && points.len() > 1 {
                let mut form: Vec<Seg> = points.iter().enumerate().map(|(i, p)| if i == 0 { Seg::Move(p.0, p.1) } else { Seg::Line(p.0, p.1) }).collect();
                form.extend(run.iter().rev().map(|(i, _)| at(*i, if chart.stacked { below[*i] } else { 0.0 })).map(|p| Seg::Line(p.0, p.1)));
                form.push(Seg::Close);
                pen.form(form, area, Fill::Solid(s.colour, if chart.stacked { 0.85 } else { 0.35 }), None);
            }
            if points.len() == 1 {
                pen.dot(points[0].0, points[0].1, size * 0.3, s.colour);
            }
            pen.line(&points, s.colour, size * 0.2);
            if s.kind == Kind::Lines && points.len() > 1 && points.len() <= 24 {
                points.iter().for_each(|p| pen.dot(p.0, p.1, size * 0.27, s.colour));
            }
            run.clear();
        }
    }
    let base = y(0f64.clamp(low, high));
    pen.out.push(Item::Colour(Area::new(area.x, base - 0.4, area.w, 0.8), pen.ink.with_alpha(0.45)));
}

fn bars(pen: &mut Pen, chart: &Chart, plot: Area) {
    let (low, high, step) = chart.scale();
    let size = pen.size;
    let side = chart.names.iter().take(100).map(|n| wide(&pen.set.label(n, size, false))).fold(0.0, f32::max).min(plot.w * 0.35) + size * 0.7;
    let area = Area::new(plot.x + side, plot.y, (plot.w - side - size).max(4.0), (plot.h - size * 1.8).max(4.0));
    let x = |v: f64| area.x + area.w * ((v - low) / (high - low)).clamp(0.0, 1.0) as f32;
    let count = ((high - low) / step).round() as usize;
    for i in 0..=count {
        let v = low + i as f64 * step;
        pen.out.push(Item::Colour(Area::new(x(v) - 0.25, area.y, 0.5, area.h), pen.ink.with_alpha(0.14)));
        pen.word(&say(v, chart.shares), x(v), area.y + area.h + size * 0.4, (0.5, 0.0), area.w / count.max(1) as f32, false);
    }
    let length = chart.length();
    let slot = area.h / length.max(1) as f32;
    // The first is at the bottom, as the programs that make them do.
    let place = |i: usize| area.y + area.h - slot * (i as f32 + 1.0);
    for (i, name) in chart.names.iter().enumerate().step_by(thin(length, area.h, size * 1.3)) {
        pen.word(name, area.x - size * 0.5, place(i) + slot / 2.0, (1.0, 0.5), side - size * 0.5, false);
    }
    let total = if chart.shares { sums(chart) } else { vec![] };
    let tall = slot * 0.72 / if chart.stacked { 1.0 } else { chart.series.len() as f32 };
    let (mut up, mut down) = (vec![0f64; length], vec![0f64; length]);
    for (n, s) in chart.series.iter().enumerate() {
        for (i, v) in s.values.iter().enumerate() {
            let Some(v) = v.map(|v| if chart.shares { v / total[i] } else { v }) else { continue };
            let base = if !chart.stacked { 0.0 } else if v >= 0.0 { up[i] } else { down[i] };
            if chart.stacked {
                *if v >= 0.0 { &mut up[i] } else { &mut down[i] } += v;
            }
            let y = place(i) + slot * 0.14 + if chart.stacked { 0.0 } else { tall * (chart.series.len() - 1 - n) as f32 };
            let (a, b) = (x(base), x(base + v));
            boxed(pen, Area::new(a.min(b), y, (a - b).abs(), tall * if chart.stacked { 1.0 } else { 0.92 }), s.colour);
        }
    }
    let base = x(0f64.clamp(low, high));
    pen.out.push(Item::Colour(Area::new(base - 0.4, area.y, 0.8, area.h), pen.ink.with_alpha(0.45)));
}

fn pie(pen: &mut Pen, chart: &Chart, plot: Area) {
    let ring = chart.kind == Kind::Ring;
    let radius = plot.w.min(plot.h) / 2.0;
    let (cx, cy) = (plot.x + plot.w / 2.0, plot.y + plot.h / 2.0);
    let series = if ring { &chart.series[..chart.series.len().min(6)] } else { &chart.series[..1] };
    let inner = if ring { radius * 0.55 } else { 0.0 };
    let thick = (radius - inner) / series.len() as f32;
    for (n, s) in series.iter().enumerate() {
        let sum: f64 = s.values.iter().flatten().map(|v| v.abs()).sum();
        if !(sum > 0.0 && sum.is_finite()) {
            continue;
        }
        let r = inner + thick * (n + 1) as f32;
        let hole = r - thick;
        let mut from = -90f32;
        for (i, v) in s.values.iter().enumerate() {
            let part = v.unwrap_or(0.0).abs() / sum;
            let sweep = (part * 360.0) as f32;
            if sweep <= 0.0 {
                continue;
            }
            let colour = s.each.get(i).copied().unwrap_or(s.colour);
            let mut form = arc(cx, cy, r, r, from, sweep.min(359.99), true);
            if hole > 0.5 {
                form.extend(arc(cx, cy, hole, hole, from + sweep.min(359.99), -sweep.min(359.99), false));
            } else {
                form.push(Seg::Line(cx, cy));
            }
            form.push(Seg::Close);
            let edge = Stroke { width: (pen.size * 0.09).max(0.4), colour: [255, 255, 255], solid: 1.0, dash: None, arrows: (false, false) };
            pen.form(form, Area::new(cx - r, cy - r, r * 2.0, r * 2.0), Fill::Solid(colour, 1.0), (part < 0.999).then_some(edge));
            if part >= 0.05 {
                let at = (from + sweep / 2.0).to_radians();
                let d = if hole > 0.5 { (r + hole) / 2.0 } else { r * 0.68 };
                let old = pen.ink;
                let light = (0.3 * colour[0] as f32 + 0.59 * colour[1] as f32 + 0.11 * colour[2] as f32) > 150.0;
                pen.ink = if light { gdk::RGBA::BLACK } else { gdk::RGBA::WHITE };
                pen.word(&format!("{:.0}%", part * 100.0), cx + d * at.cos(), cy + d * at.sin(), (0.5, 0.5), r, false);
                pen.ink = old;
            }
            from += sweep;
        }
    }
}

fn web(pen: &mut Pen, chart: &Chart, plot: Area) {
    let (low, high, step) = chart.scale();
    let count = chart.length().max(3);
    let radius = (plot.w.min(plot.h) / 2.0 - pen.size * 1.6).max(4.0);
    let (cx, cy) = (plot.x + plot.w / 2.0, plot.y + plot.h / 2.0);
    let at = |i: usize, k: f32| {
        let a = (i as f32 / count as f32 * 360.0 - 90.0).to_radians();
        (cx + radius * k * a.cos(), cy + radius * k * a.sin())
    };
    let grey = [150, 156, 160];
    for m in 1..=((high - low) / step).round() as usize {
        let k = (m as f64 * step / (high - low)) as f32;
        let mut ring: Vec<(f32, f32)> = (0..count).map(|i| at(i, k)).collect();
        ring.push(ring[0]);
        pen.line(&ring, grey, 0.4);
        pen.word(&say(low + m as f64 * step, false), cx - 2.0, cy - radius * k, (1.0, 0.5), radius, false);
    }
    for (i, name) in chart.names.iter().enumerate().take(count) {
        let p = at(i, 1.0);
        pen.line(&[(cx, cy), p], grey, 0.4);
        let far = at(i, 1.0 + pen.size * 0.5 / radius);
        let side = (far.0 - cx) / radius;
        pen.word(name, far.0, far.1, (0.5 - side * 0.5, 0.5 - (far.1 - cy) / radius * 0.5), plot.w / 3.0, false);
    }
    for s in &chart.series {
        let mut points: Vec<(f32, f32)> = s.values.iter().enumerate().map(|(i, v)| at(i, ((v.unwrap_or(low) - low) / (high - low)).clamp(0.0, 1.0) as f32)).collect();
        if let Some(first) = points.first().copied() {
            points.push(first);
        }
        pen.line(&points, s.colour, pen.size * 0.18);
    }
}
