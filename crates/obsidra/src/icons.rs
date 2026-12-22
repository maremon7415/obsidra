//! Our own file icons, so the app looks the same on every distro. They are drawn from paths at
//! the exact pixel size and kept as textures: a thousand rows of one type share one image.
//!
//! The colours here belong to the drawings, like the ones in an SVG file would.

use adw::prelude::*;
use gtk::{cairo, gdk, gio, glib, gsk};
use obsidra_core::{Entry, Kind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Home,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    Desktop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Folder(Option<Place>),
    /// A folder with nothing in it, for empty states.
    Hollow,
    Image,
    Video,
    Audio,
    Archive,
    Code,
    Text,
    Document,
    Pdf,
    Sheet,
    Slides,
    Font,
    Disk,
    Program,
    Unknown,
    Link,
    Broken,
    Locked,
}

pub struct FileType {
    pub icon: Icon,
    /// "PNG image", as the desktop calls it.
    pub label: Rc<str>,
}

type Drawn = (Icon, i32, [u8; 3], bool);

thread_local! {
    static DRAWN: RefCell<HashMap<Drawn, gdk::Texture>> = RefCell::default();
    static TYPES: RefCell<HashMap<String, Rc<FileType>>> = RefCell::default();
    static PLACES: HashMap<PathBuf, Place> = places();
    static FOLDER: Rc<FileType> = Rc::new(FileType { icon: Icon::Folder(None), label: "Folder".into() });
}

fn places() -> HashMap<PathBuf, Place> {
    use glib::UserDirectory as D;
    let mut map = HashMap::new();
    for (dir, place) in [
        (D::Documents, Place::Documents),
        (D::Downloads, Place::Downloads),
        (D::Pictures, Place::Pictures),
        (D::Music, Place::Music),
        (D::Videos, Place::Videos),
        (D::Desktop, Place::Desktop),
    ] {
        if let Some(path) = glib::user_special_dir(dir) {
            map.insert(path, place);
        }
    }
    // Last: folders missing from user-dirs.dirs are reported as the home folder itself.
    map.insert(glib::home_dir(), Place::Home);
    map
}

pub fn folder(path: &Path) -> Icon {
    Icon::Folder(PLACES.with(|p| p.get(path).copied()))
}

pub fn of(entry: &Entry) -> Icon {
    if entry.is_dir() { folder(&entry.path()) } else { file_type(entry).icon }
}

/// Icon and type name from the file's name alone: nothing is read from the disk.
pub fn file_type(entry: &Entry) -> Rc<FileType> {
    if entry.is_dir() {
        return FOLDER.with(Rc::clone);
    }
    let ext = entry.extension();
    let program = ext.is_empty() && entry.kind == Kind::File && entry.mode & 0o111 != 0;
    let key = match (entry.kind, ext.is_empty()) {
        (Kind::Special, _) => "|special".into(),
        _ if entry.broken => "|broken".into(),
        _ if program => "|program".into(),
        (_, true) => entry.display_name().into_owned(),
        _ => ext,
    };
    if let Some(known) = TYPES.with_borrow(|t| t.get(&key).cloned()) {
        return known;
    }
    let made = Rc::new(match key.as_str() {
        "|special" => FileType { icon: Icon::Unknown, label: "Device or pipe".into() },
        "|broken" => FileType { icon: Icon::Unknown, label: "Broken link".into() },
        "|program" => FileType { icon: Icon::Program, label: "Program".into() },
        _ => guess(&entry.name.to_string_lossy(), &key),
    });
    TYPES.with_borrow_mut(|t| {
        // Names without an extension are keys of their own; don't let them pile up.
        if t.len() > 4096 {
            t.clear();
        }
        t.insert(key, made.clone());
    });
    made
}

fn guess(name: &str, ext: &str) -> FileType {
    let (mime, _) = gio::content_type_guess(Some(name), None::<&[u8]>);
    let known = by_extension(ext);
    if mime == "application/octet-stream" {
        let label = if name.len() > ext.len() { format!("{} file", ext.to_uppercase()) } else { "File".into() };
        return FileType { icon: known.unwrap_or(Icon::Unknown), label: label.into() };
    }
    let text = gio::content_type_get_description(&mime);
    let mut letters = text.chars();
    let label = letters.next().map_or_else(String::new, |c| c.to_uppercase().chain(letters).collect());
    let icon = known.unwrap_or_else(|| match mime.split('/').next().unwrap_or_default() {
        "image" => Icon::Image,
        "video" => Icon::Video,
        "audio" => Icon::Audio,
        "font" => Icon::Font,
        "text" => Icon::Text,
        _ if gio::content_type_is_a(&mime, "text/plain") => Icon::Code,
        _ => Icon::Unknown,
    });
    FileType { icon, label: label.into() }
}

fn by_extension(ext: &str) -> Option<Icon> {
    Some(match ext {
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "txz" | "zst" | "lz4" | "lzma" | "cab" | "jar" | "deb" | "rpm" | "apk" => Icon::Archive,
        "rs" | "py" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "c" | "h" | "cc" | "cpp" | "hpp" | "go" | "java" | "kt" | "rb" | "php" | "lua" | "swift" | "cs" | "zig"
        | "sql" | "html" | "css" | "scss" | "vue" | "svelte" | "json" | "toml" | "yaml" | "yml" | "xml" | "qml" | "dart" | "ex" | "hs" | "nix" => Icon::Code,
        "sh" | "bash" | "fish" | "zsh" | "appimage" | "run" | "exe" | "msi" | "desktop" | "bin" => Icon::Program,
        "md" | "txt" | "log" | "rst" | "org" | "ini" | "conf" | "cfg" | "env" | "nfo" => Icon::Text,
        "doc" | "docx" | "odt" | "rtf" | "pages" | "epub" | "mobi" | "tex" => Icon::Document,
        "pdf" | "ps" | "djvu" => Icon::Pdf,
        "xls" | "xlsx" | "ods" | "csv" | "tsv" | "numbers" | "db" | "sqlite" | "sqlite3" | "parquet" => Icon::Sheet,
        "ppt" | "pptx" | "odp" => Icon::Slides,
        "ttf" | "otf" | "woff" | "woff2" | "ttc" => Icon::Font,
        "iso" | "img" | "qcow2" | "vdi" | "vmdk" | "dmg" => Icon::Disk,
        "ts2" | "mkv" | "mp4" | "webm" | "mov" | "avi" | "m4v" | "flv" | "wmv" | "mpg" | "mpeg" | "ogv" | "m2ts" => Icon::Video,
        "svg" | "xcf" | "psd" | "kra" | "ai" => Icon::Image,
        _ => return None,
    })
}

/// The icon at `px` real pixels, tinted with the accent.
pub fn texture(icon: Icon, px: i32, accent: &gdk::RGBA, dark: bool) -> gdk::Texture {
    let tint = [accent.red(), accent.green(), accent.blue()].map(|c| (c * 255.0) as u8);
    let key = (icon, px, tint, dark);
    if let Some(t) = DRAWN.with_borrow(|d| d.get(&key).cloned()) {
        return t;
    }
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, px, px).expect("a small image");
    {
        let cr = cairo::Context::new(&surface).expect("a fresh surface");
        cr.scale(px as f64 / 64.0, px as f64 / 64.0);
        draw(&cr, icon, px, tint.map(|c| c as f64 / 255.0), dark);
    }
    let stride = surface.stride() as usize;
    let bytes = glib::Bytes::from(&*surface.data().expect("nothing else draws on it"));
    let made: gdk::Texture = gdk::MemoryTexture::new(px, px, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, stride).upcast();
    DRAWN.with_borrow_mut(|d| {
        // Zooming and changing the accent leave old sizes behind.
        if d.len() > 256 {
            d.clear();
        }
        d.insert(key, made.clone());
    });
    made
}

type Rgb = [f64; 3];
const WHITE: Rgb = [1.0, 1.0, 1.0];
const BLACK: Rgb = [0.0, 0.0, 0.0];

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn path(cr: &cairo::Context, d: &str) {
    cr.new_path();
    gsk::Path::parse(d).expect("our own path").to_cairo(cr);
}

fn ink(cr: &cairo::Context, c: Rgb, a: f64) {
    cr.set_source_rgba(c[0], c[1], c[2], a);
}

/// Fills the current path from `top` to `bottom`.
fn shade(cr: &cairo::Context, y: (f64, f64), top: Rgb, bottom: Rgb) {
    let g = cairo::LinearGradient::new(0.0, y.0, 0.0, y.1);
    g.add_color_stop_rgb(0.0, top[0], top[1], top[2]);
    g.add_color_stop_rgb(1.0, bottom[0], bottom[1], bottom[2]);
    cr.set_source(&g).expect("a gradient");
    let _ = cr.fill_preserve();
}

enum Glyph {
    Fill(&'static str),
    Line(&'static str),
}
use Glyph::{Fill, Line};

/// Drawn in a 24 by 24 box.
fn glyph(cr: &cairo::Context, shapes: &[Glyph], center: (f64, f64), scale: f64, weight: f64, color: Rgb, alpha: f64) {
    let _ = cr.save();
    cr.translate(center.0 - 12.0 * scale, center.1 - 12.0 * scale);
    cr.scale(scale, scale);
    cr.set_line_width(weight);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    ink(cr, color, alpha);
    for shape in shapes {
        match shape {
            Fill(d) => {
                path(cr, d);
                let _ = cr.fill();
            }
            Line(d) => {
                path(cr, d);
                let _ = cr.stroke();
            }
        }
    }
    let _ = cr.restore();
}

fn draw(cr: &cairo::Context, icon: Icon, px: i32, accent: Rgb, dark: bool) {
    let small = px <= 26;
    let hue = |r: u8, g: u8, b: u8| [r, g, b].map(|c| c as f64 / 255.0);
    let (color, shapes): (Rgb, &[Glyph]) = match icon {
        Icon::Folder(place) => return draw_folder(cr, place, small, accent),
        Icon::Hollow => return draw_hollow(cr, accent, dark),
        Icon::Link => return draw_badge(cr, accent, &[Line("M8 16 L16 8 M9 8 H16 V15")]),
        Icon::Broken => return draw_badge(cr, hue(208, 82, 66), &[Line("M8 8 L16 16 M16 8 L8 16")]),
        Icon::Locked => return draw_badge(cr, hue(104, 113, 122), &[Fill("M7 11 H17 V18 H7 Z"), Line("M9 11 V8.5 A3 3 0 0 1 15 8.5 V11")]),
        Icon::Image => (hue(76, 175, 150), &[Fill("M2 19 L9 8.5 L13.5 15 L16 11.5 L22 19 Z"), Fill("M18.5 4 A2.3 2.3 0 1 1 18.4 4 Z")]),
        Icon::Video => (hue(150, 108, 196), &[Fill("M7 4 L20 12 L7 20 Z"), Line("M7 4 L20 12 L7 20 Z")]),
        Icon::Audio => (hue(222, 106, 134), &[Line("M3 10.5 V13.5 M7.5 7 V17 M12 3.5 V20.5 M16.5 8 V16 M21 10.5 V13.5")]),
        Icon::Archive => (hue(204, 150, 62), &[Fill("M12 2 H16 V5.5 H12 Z M8 5.5 H12 V9 H8 Z M12 9 H16 V12.5 H12 Z"), Line("M8.5 15 H15.5 V21 H8.5 Z")]),
        Icon::Code => (hue(86, 142, 214), &[Line("M7.5 6.5 L2 12 L7.5 17.5 M16.5 6.5 L22 12 L16.5 17.5 M13.7 4.5 L10.3 19.5")]),
        Icon::Text => (hue(128, 141, 152), &[Line("M3 6 H21 M3 12 H21 M3 18 H13")]),
        Icon::Document => (hue(72, 128, 210), &[Fill("M3 4 H12 V11 H3 Z"), Line("M16 5 H21 M16 10 H21 M4 15 H21 M4 20 H15")]),
        Icon::Pdf => (hue(216, 84, 72), &[Line("M3.5 20 C9 17 12.5 10 12 4.5 C11.8 2.5 9.8 3 10.3 5.5 C11.3 11 15 15.5 20.5 16 C22 16.2 21.8 14 19.5 14 C13 14 8 16 3.5 20 Z")]),
        Icon::Sheet => (hue(74, 160, 96), &[Line("M3 4.5 H21 V19.5 H3 Z M3 9.5 H21 M3 14.5 H21 M9.5 4.5 V19.5")]),
        Icon::Slides => (hue(224, 122, 62), &[Line("M3 4 H21 V15.5 H3 Z M12 15.5 V20 M7.5 20.5 H16.5"), Fill("M7 12 V9.5 H9.5 V12 Z M11 12 V7 H13.5 V12 Z M15 12 V8.5 H17.5 V12 Z")]),
        Icon::Font => (hue(178, 112, 176), &[Line("M4 20 L12 3.5 L20 20 M7.2 14 H16.8")]),
        Icon::Disk => (hue(108, 132, 168), &[Line("M12 3 A9 9 0 1 1 11.9 3 Z M12 9.5 A2.5 2.5 0 1 1 11.9 9.5 Z")]),
        Icon::Program => (hue(92, 160, 170), &[Line("M4 6 L10 12 L4 18 M13 18.5 H21")]),
        Icon::Unknown => (hue(128, 141, 152), &[]),
    };
    draw_sheet(cr, color, shapes, small, dark);
}

/// A folder cut like obsidian: the tab falls away to the right in one facet, the front rises in the other.
fn draw_folder(cr: &cairo::Context, place: Option<Place>, small: bool, accent: Rgb) {
    path(cr, "M4 15 Q4 10 9 10 H23 Q25 10 26.5 11.5 L32 17 H55 Q60 17 60 22 V49 Q60 54 55 54 H9 Q4 54 4 49 Z");
    shade(cr, (10.0, 40.0), mix(accent, BLACK, 0.22), mix(accent, BLACK, 0.42));
    path(cr, "M4 33 Q4 29 8 29 H27 Q29 29 30.4 27.6 L34.6 23.4 Q36 22 38 22 H56 Q60 22 60 26 V49 Q60 54 55 54 H9 Q4 54 4 49 Z");
    shade(cr, (22.0, 54.0), mix(accent, WHITE, 0.30), mix(accent, WHITE, 0.02));
    // Light on the cut edge.
    let _ = cr.save();
    cr.clip();
    path(cr, "M4 33 Q4 29 8 29 H27 Q29 29 30.4 27.6 L34.6 23.4 Q36 22 38 22 H56 Q60 22 60 26");
    cr.set_line_width(if small { 4.0 } else { 1.8 });
    ink(cr, WHITE, 0.38);
    let _ = cr.stroke();
    let _ = cr.restore();
    let shapes: &[Glyph] = match place {
        None => return,
        Some(Place::Home) => &[Fill("M12 3 L22 12 H19 V21 H14 V15 H10 V21 H5 V12 H2 Z")],
        Some(Place::Documents) => &[Line("M4 6 H20 M4 12 H20 M4 18 H13")],
        Some(Place::Downloads) => &[Line("M12 3 V15 M6.5 10 L12 15.5 L17.5 10 M4 20.5 H20")],
        Some(Place::Pictures) => &[Fill("M2 20 L9 8.5 L13.5 15.5 L16 12 L22 20 Z"), Fill("M18 3.5 A2.5 2.5 0 1 1 17.9 3.5 Z")],
        Some(Place::Music) => &[Fill("M7 14.5 A3.2 3.2 0 1 1 6.9 14.5 Z M17.5 12.5 A3.2 3.2 0 1 1 17.4 12.5 Z"), Line("M9.6 17.5 V5.5 L20.1 3.5 V15.5")],
        Some(Place::Videos) => &[Fill("M6.5 3.5 L20.5 12 L6.5 20.5 Z")],
        Some(Place::Desktop) => &[Line("M3 4 H21 V16 H3 Z M8 20.5 H16")],
    };
    glyph(cr, shapes, (32.0, 41.0), if small { 0.95 } else { 0.72 }, if small { 3.4 } else { 2.4 }, mix(accent, BLACK, 0.55), 0.9);
}

fn draw_hollow(cr: &cairo::Context, accent: Rgb, dark: bool) {
    let line = if dark { mix(accent, WHITE, 0.25) } else { accent };
    cr.set_line_width(1.6);
    cr.set_line_join(cairo::LineJoin::Round);
    path(cr, "M5 16 Q5 11 10 11 H23 Q25 11 26.5 12.5 L32 18 H54 Q59 18 59 23 V48 Q59 53 54 53 H10 Q5 53 5 48 Z");
    ink(cr, accent, 0.10);
    let _ = cr.fill_preserve();
    ink(cr, line, 0.55);
    let _ = cr.stroke();
    path(cr, "M5 34 Q5 30 9 30 H27 Q29 30 30.4 28.6 L34.6 24.4 Q36 23 38 23 H55 Q59 23 59 27");
    ink(cr, line, 0.9);
    let _ = cr.stroke();
}

fn draw_sheet(cr: &cairo::Context, color: Rgb, shapes: &[Glyph], small: bool, dark: bool) {
    let (top, bottom, edge) = if dark { ([0.235, 0.263, 0.298], [0.169, 0.192, 0.224], WHITE) } else { (WHITE, [0.933, 0.949, 0.945], BLACK) };
    let tint = if small { 0.22 } else { 0.05 };
    path(cr, "M11 9 Q11 4 16 4 H40 L53 17 V55 Q53 60 48 60 H16 Q11 60 11 55 Z");
    shade(cr, (4.0, 60.0), mix(top, color, tint), mix(bottom, color, tint));
    ink(cr, if small { color } else { edge }, if small { 0.6 } else { 0.15 });
    let _ = cr.save();
    cr.clip_preserve();
    cr.set_line_width(if small { 5.0 } else { 2.4 });
    let _ = cr.stroke();
    let _ = cr.restore();
    // The chipped corner carries the colour of the type.
    path(cr, "M40 4 L53 17 H44 Q40 17 40 13 Z");
    ink(cr, color, 1.0);
    let _ = cr.fill();
    let ink_color = if dark { mix(color, WHITE, 0.18) } else { mix(color, BLACK, 0.08) };
    if small {
        glyph(cr, shapes, (32.0, 38.0), 1.18, 3.6, ink_color, 1.0);
    } else {
        glyph(cr, shapes, (32.0, 38.0), 0.98, 2.1, ink_color, 1.0);
    }
}

fn draw_badge(cr: &cairo::Context, color: Rgb, shapes: &[Glyph]) {
    cr.arc(32.0, 32.0, 30.0, 0.0, std::f64::consts::TAU);
    ink(cr, color, 1.0);
    let _ = cr.fill();
    glyph(cr, shapes, (32.0, 32.0), 2.1, 3.0, WHITE, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_draws() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 64, 64).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        use Icon::*;
        let places = [Place::Home, Place::Documents, Place::Downloads, Place::Pictures, Place::Music, Place::Videos, Place::Desktop];
        let all = [Hollow, Image, Video, Audio, Archive, Code, Text, Document, Pdf, Sheet, Slides, Font, Disk, Program, Unknown, Link, Broken, Locked];
        for icon in all.into_iter().chain(places.map(|p| Folder(Some(p)))) {
            for px in [16, 64] {
                draw(&cr, icon, px, WHITE, px == 16);
                cr.status().unwrap();
            }
        }
    }
}
