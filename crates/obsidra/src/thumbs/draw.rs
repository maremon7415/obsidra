//! Pictures we draw ourselves: a page of text, a font, and the pictures inside a folder.

use crate::icons;
use crate::preview::text::{self, Look, Styled};
use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{cairo, gdk_pixbuf, glib, pango};
use obsidra_core::Cancel;
use obsidra_core::raster::preview::{self, Small};
use obsidra_core::raster::{self, Found};
use obsidra_core::text::secret;
use std::io::Read;
use std::path::{Path, PathBuf};

/// More pixels than this are not decoded: a small file can unpack to gigabytes.
pub const PIXELS: i64 = 64_000_000;

/// A PNG is read row by row, which only costs time.
const PNG: i64 = 1_000_000_000;

/// `obsidra --thumbnail-worker KIND INPUT OUTPUT PX`: decoders that a hostile file could crash or
/// keep busy run in a process of their own, inside the sandbox.
pub fn worker() -> bool {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    let [kind, input, output, px] = &args[..] else { return false };
    let Some(px) = px.to_str().and_then(|p| p.parse().ok()).filter(|p| (16..=4096).contains(p)) else { return false };
    let input = Path::new(input);
    let made = match kind.to_str() {
        Some("font") => font(input, px),
        Some("office") => crate::viewer::office::first(input, px),
        Some("model") => model(input, px),
        Some("pdf" | "comic") => sheet(input, &kind.to_string_lossy(), px),
        _ => picture(input, px),
    };
    made.is_some_and(|p| p.savev(PathBuf::from(output), "png", &[]).is_ok())
}

/// A 3D model in the colour of its icon, which stands out from light and dark.
fn model(path: &Path, px: i32) -> Option<Pixbuf> {
    // More than this is not worth the wait for a small picture.
    path.metadata().ok().filter(|m| m.len() < 150 << 20)?;
    let made = obsidra_core::kinds::model::read(path).ok()?;
    let mut bytes = obsidra_core::kinds::model::solid::fine(&made, &Default::default(), px as usize, px as usize, [118, 128, 212]);
    // The colours of a pixbuf don't have the alpha in them.
    bytes.as_chunks_mut::<4>().0.iter_mut().filter(|p| !matches!(p[3], 0 | 255)).for_each(|p| (0..3).for_each(|k| p[k] = (u32::from(p[k]) * 255 / u32::from(p[3])).min(255) as u8));
    Some(Pixbuf::from_bytes(&glib::Bytes::from_owned(bytes), gdk_pixbuf::Colorspace::Rgb, true, 8, px, px, px * 4))
}

/// The first page of a PDF or a comic.
fn sheet(path: &Path, kind: &str, px: i32) -> Option<Pixbuf> {
    let p = crate::pages::worker::first(path, kind, px)?;
    let row = p.w as i32 * 3;
    Some(Pixbuf::from_bytes(&glib::Bytes::from_owned(p.rgb), gdk_pixbuf::Colorspace::Rgb, false, 8, p.w as i32, p.h as i32, row))
}

/// Decodes a picture to fit `px`, the right way up.
pub fn picture(path: &Path, px: i32) -> Option<Pixbuf> {
    if let Some(small) = preview::of(path, px as usize).filter(|s| s.sure && s.size.0.max(s.size.1) >= px as usize) {
        return small_one(small, Some(px));
    }
    let made = raster::read(path, Some(px as usize)).or_else(|| {
        let (format, w, h) = Pixbuf::file_info(path)?;
        // The library decodes all of a PNG first.
        (format.name()? == "png" && w.max(h) >= px * 4 && i64::from(w) * i64::from(h) < PNG).then(|| raster::png(path, px as usize * 2)).flatten().map(Found::Pixels)
    });
    match made {
        Some(Found::Pixels(r)) => {
            let row = r.wide * r.deep;
            return fitting(Pixbuf::from_mut_slice(r.bytes, gdk_pixbuf::Colorspace::Rgb, r.deep == 4, 8, r.wide as i32, r.high as i32, row as i32), px);
        }
        Some(Found::File { bytes, lies, .. }) => {
            let stream = gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
            let p = Pixbuf::from_stream_at_scale(&stream, px, px, true, gtk::gio::Cancellable::NONE).ok()?;
            return if lies == 0 { p.apply_embedded_orientation() } else { turned(p, lies) };
        }
        None => {}
    }
    let (format, w, h) = Pixbuf::file_info(path)?;
    let name = format.name().unwrap_or_default();
    let drawing = name.contains("svg");
    if !drawing && name != "jpeg" && w as i64 * h as i64 > PIXELS {
        return None;
    }
    let small = !drawing && w > 0 && w <= px && h <= px;
    let made = if small { Pixbuf::from_file(path) } else { Pixbuf::from_file_at_scale(path, px, px, true) }.ok()?;
    made.apply_embedded_orientation().or(Some(made))
}

/// What a camera put into the photo, upright and without the black around it.
pub fn small_one(small: Small, px: Option<i32>) -> Option<Pixbuf> {
    let (x, y, w, h) = small.inside();
    let stream = gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(small.bytes));
    let p = Pixbuf::from_stream(&stream, gtk::gio::Cancellable::NONE).ok()?;
    let said = p.option("orientation").and_then(|o| o.parse().ok()).unwrap_or(1);
    let mut p = p.new_subpixbuf(x as i32, y as i32, (w as i32).min(p.width() - x as i32), (h as i32).min(p.height() - y as i32));
    if let Some(px) = px {
        p = fitting(p, px)?;
    }
    turned(p, if small.lies == 0 { said } else { small.lies })
}

/// Not larger than `px`.
fn fitting(p: Pixbuf, px: i32) -> Option<Pixbuf> {
    let by = f64::from(px) / f64::from(p.width().max(p.height()));
    let side = |n: i32| (f64::from(n) * by).round().max(1.0) as i32;
    if by >= 1.0 { Some(p) } else { p.scale_simple(side(p.width()), side(p.height()), gdk_pixbuf::InterpType::Bilinear) }
}

/// Set upright, as cameras count the ways a picture can lie.
fn turned(p: Pixbuf, lies: u16) -> Option<Pixbuf> {
    if lies == 1 {
        return Some(p);
    }
    p.set_option("orientation", &lies.to_string()).then(|| p.apply_embedded_orientation()).flatten()
}

pub fn paint(w: i32, h: i32, draw: impl FnOnce(&cairo::Context)) -> Option<Pixbuf> {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).ok()?;
    draw(&cairo::Context::new(&surface).ok()?);
    #[allow(deprecated)] // The one way back from cairo to a pixbuf without unsafe code.
    gtk::gdk::pixbuf_get_from_surface(&surface, 0, 0, w, h)
}

fn paper(cr: &cairo::Context, dark: bool) {
    let (sheet, ink) = if dark { ([0.145, 0.165, 0.184], [0.82, 0.84, 0.86]) } else { ([0.988, 0.988, 0.98], [0.106, 0.125, 0.133]) };
    cr.set_source_rgb(sheet[0], sheet[1], sheet[2]);
    let _ = cr.paint();
    cr.set_source_rgb(ink[0], ink[1], ink[2]);
}

/// The first lines of a text file as a small sheet of paper. None when it is not text after all.
pub fn page(path: &Path, px: i32, dark: bool) -> Option<Pixbuf> {
    let mut start = vec![];
    std::fs::File::open(path).ok()?.take(6 << 10).read_to_end(&mut start).ok()?;
    if start.contains(&0) || start.iter().all(u8::is_ascii_whitespace) {
        return None;
    }
    let start = String::from_utf8_lossy(&start);
    let lines: String = start.trim_start_matches(['\u{feff}', '\n', '\r']).split_inclusive('\n').take(44).collect();
    let name = path.file_name()?.to_string_lossy();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    // A picture of a password is as bad as the password.
    let hide = secret::hides(&name);
    let mut finder = secret::Finder::new(hide);
    if hide == secret::Hide::Every || lines.lines().any(|l| !finder.next(l).is_empty()) {
        return None;
    }
    let styled = match ext.as_str() {
        "md" | "markdown" => text::markdown(&lines),
        "txt" | "" | "rst" | "org" | "nfo" => Styled { text: lines, runs: vec![], prose: true },
        _ => text::code(&lines, &name, dark, &Cancel::default()),
    };
    let (w, h) = ((px as f64 * 0.76).round(), px as f64);
    paint(w as i32, px, |cr| {
        paper(cr, dark);
        let _ = cr.save();
        let pad = (w * 0.095).round();
        cr.rectangle(pad, pad, w - pad * 1.5, h - pad * 2.0);
        cr.clip();
        cr.move_to(pad, pad);
        let layout = pangocairo::functions::create_layout(cr);
        let mut look = pango::FontDescription::new();
        look.set_family(if styled.prose { "sans" } else { "monospace" });
        look.set_absolute_size((h / 21.0).max(6.0) * pango::SCALE as f64);
        layout.set_font_description(Some(&look));
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_width(((if styled.prose { w - pad * 2.0 } else { w * 6.0 }) * pango::SCALE as f64) as i32);
        layout.set_line_spacing(1.12);
        layout.set_text(&styled.text);
        layout.set_attributes(Some(&attributes(&styled, dark)));
        pangocairo::functions::show_layout(cr, &layout);
        let _ = cr.restore();
        icons::stamp(cr, &name, w, h);
    })
}

fn attributes(styled: &Styled, dark: bool) -> pango::AttrList {
    let list = pango::AttrList::new();
    // Runs count characters, pango counts bytes.
    let places: Vec<usize> = styled.text.char_indices().map(|(i, _)| i).chain([styled.text.len()]).collect();
    for (from, to, look) in &styled.runs {
        let mut made: pango::Attribute = match *look {
            Look::Colour(r, g, b) => pango::AttrColor::new_foreground(r as u16 * 257, g as u16 * 257, b as u16 * 257).into(),
            Look::Bold => pango::AttrInt::new_weight(pango::Weight::Bold).into(),
            Look::Heading(n) => {
                let mut size = pango::AttrFloat::new_scale(if n == 1 { 1.5 } else { 1.2 });
                size.set_start_index(places[*from as usize] as u32);
                size.set_end_index(places[*to as usize] as u32);
                list.insert(size);
                pango::AttrInt::new_weight(pango::Weight::Bold).into()
            }
            Look::Italic | Look::Quote => pango::AttrInt::new_style(pango::Style::Italic).into(),
            Look::Code => pango::AttrString::new_family("monospace").into(),
            Look::Link if dark => pango::AttrColor::new_foreground(0x7a7a, 0xaeae, 0xe0e0).into(),
            Look::Link => pango::AttrColor::new_foreground(0x2828, 0x5f5f, 0x9797).into(),
        };
        made.set_start_index(places[*from as usize] as u32);
        made.set_end_index(places[*to as usize] as u32);
        list.insert(made);
    }
    list
}

/// Two letters of its script in the font itself, or the first it has.
fn font(path: &Path, px: i32) -> Option<Pixbuf> {
    let font = crate::preview::font::Font::open(path)?;
    let map = font.map()?;
    let context = map.create_context();
    let mut look = pango::FontDescription::new();
    look.set_family(&font.family);
    look.set_absolute_size(px as f64 * 0.5 * pango::SCALE as f64);
    let loaded = context.load_font(&look)?;
    let has = |c: char| loaded.has_char(c);
    let letters = match obsidra_core::font::words(has) {
        Some((letters, _)) => letters.to_owned(),
        None if has('A') && has('g') => "Ag".into(),
        None => crate::preview::font::letters(has, 2),
    };
    let size = px as f64;
    paint(px, (size * 0.8) as i32, |cr| {
        paper(cr, false);
        let layout = pango::Layout::new(&context);
        layout.set_font_description(Some(&look));
        layout.set_text(&letters);
        let (ink, _) = layout.pixel_extents();
        let room = (size * 0.8 / ink.width().max(1) as f64).min(size * 0.58 / ink.height().max(1) as f64).min(1.0);
        cr.translate(size / 2.0, size * 0.4);
        cr.scale(room, room);
        cr.move_to(-(ink.x() as f64 + ink.width() as f64 / 2.0), -(ink.y() as f64 + ink.height() as f64 / 2.0));
        pangocairo::functions::show_layout(cr, &layout);
    })
}

/// Up to four pictures laid out for the front of a folder icon of `px`, clear everywhere else.
pub fn folder(pictures: &[Pixbuf], px: i32) -> Option<Pixbuf> {
    // In the 64 by 64 box the icons are drawn in.
    const X: f64 = 8.5;
    const Y: f64 = 31.5;
    const W: f64 = 47.0;
    const H: f64 = 18.5;
    const GAP: f64 = 1.6;
    let (hw, hh) = ((W - GAP) / 2.0, (H - GAP) / 2.0);
    let (right, low) = (X + hw + GAP, Y + hh + GAP);
    let places: &[(f64, f64, f64, f64)] = match pictures.len() {
        0 => return None,
        1 => &[(X, Y, W, H)],
        2 => &[(X, Y, hw, H), (right, Y, hw, H)],
        3 => &[(X, Y, hw, H), (right, Y, hw, hh), (right, low, hw, hh)],
        _ => &[(X, Y, hw, hh), (right, Y, hw, hh), (X, low, hw, hh), (right, low, hw, hh)],
    };
    paint(px, px, |cr| {
        cr.scale(px as f64 / 64.0, px as f64 / 64.0);
        for (picture, &(x, y, w, h)) in pictures.iter().zip(places) {
            let _ = cr.save();
            let r = 1.8;
            let turn = std::f64::consts::FRAC_PI_2;
            cr.new_sub_path();
            cr.arc(x + w - r, y + r, r, -turn, 0.0);
            cr.arc(x + w - r, y + h - r, r, 0.0, turn);
            cr.arc(x + r, y + h - r, r, turn, 2.0 * turn);
            cr.arc(x + r, y + r, r, 2.0 * turn, 3.0 * turn);
            cr.close_path();
            cr.clip_preserve();
            cr.set_source_rgb(0.95, 0.955, 0.95);
            let _ = cr.fill();
            let (pw, ph) = (picture.width() as f64, picture.height() as f64);
            // Fills its tile; what sticks out is cut, from a tall page at the bottom only.
            let k = (w / pw).max(h / ph);
            let top = if ph > pw { 0.0 } else { (h - ph * k) / 2.0 };
            cr.translate(x + (w - pw * k) / 2.0, y + top);
            let fit = ((pw * k * px as f64 / 64.0).round() as i32, (ph * k * px as f64 / 64.0).round() as i32);
            if let Some(small) = picture.scale_simple(fit.0.clamp(1, 4096), fit.1.clamp(1, 4096), gdk_pixbuf::InterpType::Bilinear) {
                cr.scale(pw * k / small.width() as f64, ph * k / small.height() as f64);
                #[allow(deprecated)]
                cr.set_source_pixbuf(&small, 0.0, 0.0);
                let _ = cr.paint();
            }
            let _ = cr.restore();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_folders() {
        let t = std::env::temp_dir().join(format!("obsidra-page-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        for (name, body) in [("a.rs", "fn é() {} // hi\n"), ("b.md", "# Tea\n\n**bold** `x` [l](y)\n"), ("c.txt", "\u{feff}plain")] {
            std::fs::write(t.join(name), body).unwrap();
            let p = page(&t.join(name), 128, false).unwrap();
            assert_eq!((p.width(), p.height()), (97, 128));
        }
        std::fs::write(t.join("d.txt"), b"ab\0cd").unwrap();
        assert!(page(&t.join("d.txt"), 128, false).is_none());
        for (name, body, drawn) in [(".env", "A=1\n", false), ("a.json", "{\"password\": \"x\"}", false), ("b.json", "{\"name\": \"x\"}", true)] {
            std::fs::write(t.join(name), body).unwrap();
            assert_eq!(page(&t.join(name), 128, false).is_some(), drawn, "{name}");
        }
        std::fs::write(t.join("e.png"), "not a picture").unwrap();
        assert!(picture(&t.join("e.png"), 128).is_none());
        let p = page(&t.join("a.rs"), 128, false).unwrap();
        for n in 1..=5 {
            assert_eq!(folder(&vec![p.clone(); n], 96).unwrap().width(), 96);
        }
        assert!(folder(&[], 96).is_none());
        let _ = std::fs::remove_dir_all(&t);
    }
}
