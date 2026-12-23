//! What a filled in field looks like: the same drawing for the screen and for the file. Pango writes it, so every
//! language and script works, whatever fonts the form came with.

use crate::pages::notes::{Field, FieldKind};
use anyhow::Context;
use gtk::{cairo, pango};
use std::path::Path;

/// What people read for a value.
pub fn shown(field: &Field, value: &str) -> String {
    match field.kind {
        FieldKind::Choice => field.choices.iter().find(|c| c.0 == value).map_or(value, |c| &c.1).into(),
        _ => value.into(),
    }
}

pub fn font(field: &Field, points: f64) -> pango::FontDescription {
    let name = field.font.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|p| name.contains(p));
    let mut font = pango::FontDescription::from_string(match () {
        _ if has(&["cour", "cobo", "mono"]) => "Courier New,Liberation Mono,Monospace",
        _ if has(&["tiro", "tibo", "times", "serif"]) && !has(&["sans"]) => "Times New Roman,Liberation Serif,Serif",
        _ => "Arial,Liberation Sans,Sans",
    });
    if has(&["bold", "hebo", "tibo", "cobo"]) {
        font.set_weight(pango::Weight::Bold);
    }
    font.set_absolute_size(points * f64::from(pango::SCALE));
    font
}

/// The size of the letters, where the form leaves it to us.
pub fn points(field: &Field) -> f64 {
    let high = f64::from(field.size[1]) - 2.0 * f64::from(field.line);
    match field.points {
        p if p > 0.0 => p.into(),
        _ if field.lines || (field.kind == FieldKind::Choice && !field.closed) => 12.0_f64.min(high * 0.7).max(4.0),
        _ => (high * 0.68).clamp(4.0, 24.0),
    }
}

/// From the edge of the field to the letters.
pub fn inset(field: &Field) -> f64 {
    f64::from(field.line).max(1.0) + 2.0
}

pub fn draw(cr: &cairo::Context, field: &Field, value: &str) -> Result<(), cairo::Error> {
    let [w, h] = field.size.map(f64::from);
    let paint = |c: [f32; 3]| cr.set_source_rgb(c[0].into(), c[1].into(), c[2].into());
    if let Some(back) = field.back {
        paint(back);
        cr.rectangle(0.0, 0.0, w, h);
        cr.fill()?;
    }
    if let Some(edge) = field.edge.filter(|_| field.line > 0.0) {
        let line = f64::from(field.line);
        paint(edge);
        cr.set_line_width(line);
        cr.rectangle(line / 2.0, line / 2.0, w - line, h - line);
        cr.stroke()?;
    }
    let text = shown(field, value);
    let context = pangocairo::functions::create_context(cr);
    let mut options = cairo::FontOptions::new()?;
    options.set_hint_style(cairo::HintStyle::None);
    options.set_hint_metrics(cairo::HintMetrics::Off);
    pangocairo::functions::context_set_font_options(&context, Some(&options));
    context.set_round_glyph_positions(false);
    let layout = |text: &str, points: f64| {
        let layout = pango::Layout::new(&context);
        layout.set_font_description(Some(&font(field, points)));
        layout.set_text(text);
        layout
    };
    let size = |l: &pango::Layout| { let (w, h) = l.size(); (f64::from(w) / f64::from(pango::SCALE), f64::from(h) / f64::from(pango::SCALE)) };
    let edge = f64::from(field.line);
    cr.rectangle(edge, edge, w - 2.0 * edge, h - 2.0 * edge);
    cr.clip();
    let (inset, mut points) = (inset(field), points(field));
    let room = (w - 2.0 * inset).max(1.0);
    if field.kind == FieldKind::Choice && !field.closed {
        return list(cr, field, value, &|t| layout(t, points), room);
    }
    paint(field.ink);
    if field.comb {
        let cell = w / field.most as f64;
        for (i, letter) in text.chars().take(field.most).enumerate() {
            let one = layout(&letter.to_string(), points);
            let (wide, high) = size(&one);
            cr.move_to(cell * (i as f64 + 0.5) - wide / 2.0, (h - high) / 2.0);
            pangocairo::functions::show_layout(cr, &one);
        }
        return cr.status();
    }
    let make = |points: f64| {
        let made = layout(&text, points);
        made.set_alignment([pango::Alignment::Left, pango::Alignment::Center, pango::Alignment::Right][usize::from(field.align.min(2))]);
        if field.lines {
            made.set_width((room * f64::from(pango::SCALE)) as i32);
            made.set_wrap(pango::WrapMode::WordChar);
        } else {
            made.set_single_paragraph_mode(true);
        }
        made
    };
    let mut made = make(points);
    // Letters without a size of their own get smaller until all of it fits.
    while field.points == 0.0 && points > 4.0 && (size(&made).0 > room + 0.1 || size(&made).1 > h - if field.lines { inset } else { 0.0 }) {
        points = (points * 0.93).max(4.0);
        made = make(points);
    }
    let (wide, high) = size(&made);
    let x = if field.lines { inset } else { [inset, (w - wide) / 2.0, w - inset - wide][usize::from(field.align.min(2))] };
    cr.move_to(x, if field.lines { inset } else { (h - high) / 2.0 });
    pangocairo::functions::show_layout(cr, &made);
    cr.status()
}

/// An open list, with the chosen line in sight.
fn list(cr: &cairo::Context, field: &Field, value: &str, layout: &dyn Fn(&str) -> pango::Layout, room: f64) -> Result<(), cairo::Error> {
    let high = f64::from(layout("Xg").size().1) / f64::from(pango::SCALE);
    let fit = (f64::from(field.size[1]) / high.max(1.0)).floor().max(1.0) as usize;
    let now = field.choices.iter().position(|c| c.0 == value);
    let first = now.map_or(0, |n| (n + 1).saturating_sub(fit));
    for (row, (_, name)) in field.choices.iter().enumerate().skip(first).take(fit + 1) {
        let y = f64::from(field.line) + (row - first) as f64 * high;
        if now == Some(row) {
            cr.set_source_rgb(0.6, 0.76, 0.86);
            cr.rectangle(0.0, y, room + 40.0, high);
            cr.fill()?;
        }
        cr.set_source_rgb(field.ink[0].into(), field.ink[1].into(), field.ink[2].into());
        cr.move_to(inset(field), y);
        pangocairo::functions::show_layout(cr, &layout(name));
    }
    cr.status()
}

/// A file with a page for each of these fields, on a thread that may wait.
pub fn write(fields: &[(Field, String)], to: &Path) -> anyhow::Result<()> {
    let first = &fields.first().context("nothing to draw")?.0;
    let pages = cairo::PdfSurface::new(first.size[0].into(), first.size[1].into(), to)?;
    for (field, value) in fields {
        pages.set_size(field.size[0].into(), field.size[1].into())?;
        let cr = cairo::Context::new(&pages)?;
        draw(&cr, field, value)?;
        cr.show_page()?;
    }
    pages.finish();
    pages.status()?;
    Ok(())
}
