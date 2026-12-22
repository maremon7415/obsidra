//! Reads a file into something that can be shown. Runs on a worker thread, and expects the worst:
//! huge files, broken files, files made to hurt a decoder.

use super::pager::Pages;
use super::text::{self, Styled};
use super::{table, words};
use crate::thumbs::{self, sandbox::Desk};
use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use obsidra_core::{Cancel, Entry, Kind, archive, format, list, shot, sort, subtitles};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// Text past this is cut: a preview is for a look, not for reading a log of 4 GB.
const TEXT_BYTES: u64 = 256 * 1024;
const PIXELS: i64 = 120_000_000;
const EDGE: i32 = 3200;

pub enum Shown {
    Picture(gdk::Texture),
    /// An animation: each frame and how long it stays.
    Frames(Vec<(gdk::Texture, Duration)>),
    Text(Styled),
    Pages(Pages),
    /// A book or a letter: its cover, its name and its words.
    Words { cover: Option<gdk::Texture>, title: Option<String>, words: Styled },
    Table(Vec<Vec<String>>),
    /// `cover` for sound, `said` for films: the subtitle files beside it.
    Media { video: bool, cover: Option<gdk::Texture>, said: Vec<(String, Vec<subtitles::Line>)> },
    /// What a camera wrote into the picture.
    Details(Vec<(&'static str, String)>),
    Font,
    Names { rows: Vec<(String, bool)>, total: usize },
    /// Nothing to draw, and why.
    Nothing(&'static str),
}

/// Sends what the file holds, then the line of facts that goes under it.
pub fn read(entry: &Entry, dark: bool, cancel: &Cancel, send: &dyn Fn(Shown)) -> Vec<String> {
    let path = entry.path();
    let mut facts = vec![];
    if entry.kind == Kind::Special {
        send(Shown::Nothing("This is a device or a socket, not a file with contents"));
        return vec!["Special file".into()];
    }
    if entry.broken {
        send(Shown::Nothing("This link points to something that no longer exists"));
        return vec!["Broken link".into()];
    }
    if entry.is_dir() {
        facts.push("Folder".into());
        match list::list_dir(&path) {
            Ok(all) => facts.push(names(all, send)),
            Err(_) => send(Shown::Nothing("This folder can't be opened")),
        }
        facts.push(date(entry.modified));
        return facts;
    }
    let head = head(&path, 4096);
    let (guess, _) = gio::content_type_guess(Some(&entry.name), Some(&head[..]));
    let mime = gio::content_type_get_mime_type(&guess).unwrap_or_default().to_string();
    facts.push(gio::content_type_get_description(&guess).into());
    facts.extend(contents(entry, &path, &mime, &head, dark, cancel, send));
    facts.push(format::size(entry.size));
    facts.push(date(entry.modified));
    facts
}

/// What `contents` below has a view for, other than text.
pub fn knows(name: &str, mime: &str) -> bool {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    archive::is_archive(name)
        || ["image/", "video/", "audio/", "font/"].iter().any(|m| mime.starts_with(m))
        || mime == "application/pdf"
        || mime.contains("opentype")
        || mime.contains("x-font")
        || OFFICE.contains(&ext.as_str())
        || ["epub", "cbz", "csv", "tsv", "md", "markdown", "desktop", "appimage", "ttf", "otf", "ttc", "woff", "woff2"].contains(&ext.as_str())
}

fn contents(entry: &Entry, path: &Path, mime: &str, head: &[u8], dark: bool, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    let ext = entry.extension();
    // Comics and books are archives as well, but nobody wants to see them as such.
    if archive::is_archive(&entry.display_name()) && !matches!(ext.as_str(), "epub" | "cbz") {
        return match archive::entries(path, Path::new("")) {
            Ok(all) => Some(names(all, send)),
            Err(_) => {
                send(Shown::Nothing("This archive can't be opened"));
                None
            }
        };
    }
    if mime.starts_with("image/") {
        let facts = picture(path, mime, entry.size, cancel, send);
        let details = shot::details(path);
        if !details.is_empty() {
            send(Shown::Details(details));
        }
        return facts;
    }
    if mime.starts_with("video/") || mime.starts_with("audio/") {
        let video = mime.starts_with("video/");
        let said = |(label, file): (String, std::path::PathBuf)| {
            let lines = subtitles::read(&String::from_utf8_lossy(&self::head(&file, 4 << 20)));
            (!lines.is_empty()).then_some((label, lines))
        };
        send(Shown::Media {
            video,
            cover: if video { None } else { thumbs::cover(path).as_ref().map(texture) },
            said: if video { subtitles::beside(path).into_iter().take(20).filter_map(said).collect() } else { vec![] },
        });
        return None;
    }
    if mime == "application/pdf" {
        return Desk::new().and_then(|desk| pdf(path, desk, cancel, send));
    }
    if ext == "epub"
        && let Some((title, words)) = words::book(path)
    {
        send(Shown::Words { cover: thumbs::cover(path).as_ref().map(texture), title, words });
        return None;
    }
    if ext == "cbz"
        && let Some(cover) = thumbs::cover(path)
    {
        send(Shown::Picture(texture(&cover)));
        return archive::entries(path, Path::new("")).ok().map(|all| format::count(all.len(), "page", "pages"));
    }
    if OFFICE.contains(&ext.as_str()) {
        return office(path, &ext, cancel, send);
    }
    if ext == "desktop" || ext == "appimage" {
        // The icon says more than the first lines of either.
        if let Some(icon) = thumbs::large(path) {
            send(Shown::Picture(texture(&icon)));
            return None;
        }
    }
    if mime.starts_with("font/") || mime.contains("opentype") || mime.contains("x-font") || ["ttf", "otf", "ttc", "woff", "woff2"].contains(&ext.as_str()) {
        // A font made to break its reader breaks a process of its own, not the app.
        send(if crate::thumbs::font_is_sound(path) { Shown::Font } else { Shown::Nothing("This font can't be shown") });
        return None;
    }
    if entry.size == 0 {
        send(Shown::Nothing("This file is empty"));
        return None;
    }
    if head.is_empty() {
        send(Shown::Nothing("This file can't be read. You may not have permission."));
        return None;
    }
    if head.contains(&0) {
        send(Shown::Nothing("There is no preview for this kind of file"));
        return None;
    }
    let bytes = self::head(path, TEXT_BYTES);
    let cut = entry.size > TEXT_BYTES;
    let text = String::from_utf8_lossy(&bytes);
    if matches!(ext.as_str(), "csv" | "tsv") {
        let mut rows = obsidra_core::table::read(&text, table::ROWS + 1, table::COLUMNS);
        let cut = cut || rows.len() > table::ROWS;
        if cut {
            // The last one may have been cut in half.
            rows.pop();
        }
        send(Shown::Table(rows));
        return cut.then(|| "only the beginning is shown".into());
    }
    send(Shown::Text(if ["md", "markdown"].contains(&ext.as_str()) { text::markdown(&text) } else { text::code(&text, &entry.display_name(), dark, cancel) }));
    cut.then(|| "only the beginning is shown".into())
}

const OFFICE: [&str; 23] = [
    "odt", "ods", "odp", "odg", "ott", "ots", "otp", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "rtf", "wps", "wpd", "vsd", "vsdx", "pub", "odf",
];

/// Through LibreOffice when it is here; else the picture and the words that lie in the file.
fn office(path: &Path, ext: &str, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    let suite = ["soffice", "libreoffice"].iter().find_map(glib::find_program_in_path);
    if let Some(suite) = &suite
        && let Some(mut desk) = Desk::new()
    {
        desk.patient = true;
        let mut home = std::ffi::OsString::from("-env:UserInstallation=");
        home.push(gio::File::for_path(desk.at("profile")).uri().as_str());
        let args = [home, "--headless".into(), "--norestore".into(), "--convert-to".into(), "pdf".into(), "--outdir".into(), desk.at("").into(), path.into()];
        let made = path.file_stem().map(|s| format!("{}.pdf", s.to_string_lossy()));
        if desk.run(suite, &args, path, &|| cancel.is_cancelled())
            && let Some(pdf) = made.and_then(|name| desk.made(&name))
        {
            desk.patient = false;
            return self::pdf(&pdf, desk, cancel, send);
        }
        if cancel.is_cancelled() {
            return None;
        }
    }
    let cover = thumbs::cover(path).as_ref().map(texture);
    let shown = match (words::office(path, ext), cover) {
        (Some(words), cover) => Shown::Words { cover, title: None, words },
        (None, Some(cover)) => Shown::Picture(cover),
        (None, None) => {
            send(Shown::Nothing(if suite.is_some() { "LibreOffice could not open this document. It may be damaged or need a password." } else { "Install LibreOffice to see this kind of document here" }));
            return None;
        }
    };
    send(shown);
    suite.is_none().then(|| "simplified, as LibreOffice is not installed".into())
}

fn head(path: &Path, most: u64) -> Vec<u8> {
    let mut bytes = vec![];
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(most).read_to_end(&mut bytes);
    }
    bytes
}

fn names(mut all: Vec<Entry>, send: &dyn Fn(Shown)) -> String {
    all.retain(|e| !e.is_hidden());
    let total = all.len();
    all.sort_by(|a, b| sort::compare(a, b, sort::Sort::default()));
    all.truncate(200);
    send(Shown::Names { rows: all.iter().map(|e| (e.display_name().into_owned(), e.is_dir())).collect(), total });
    format::count(total, "item", "items")
}

pub fn date(seconds: i64) -> String {
    glib::DateTime::from_unix_local(seconds).and_then(|d| d.format("%-d %b %Y, %H:%M")).map(Into::into).unwrap_or_default()
}

fn texture(pixbuf: &gdk_pixbuf::Pixbuf) -> gdk::Texture {
    let format = if pixbuf.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    gdk::MemoryTexture::new(pixbuf.width(), pixbuf.height(), format, &pixbuf.read_pixel_bytes(), pixbuf.rowstride() as usize).upcast()
}

fn picture(path: &Path, mime: &str, size: u64, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    const CANT: &str = "This picture can't be shown. The format may need a loader that is not installed, or the file is damaged.";
    let Some((_, w, h)) = gdk_pixbuf::Pixbuf::file_info(path) else {
        // Another program may know the format.
        send(thumbs::large(path).map_or(Shown::Nothing(CANT), |p| Shown::Picture(texture(&p))));
        return None;
    };
    let facts = Some(format!("{w} \u{d7} {h}"));
    if w as i64 * h as i64 > PIXELS || (mime.contains("svg") && size > 20_000_000) {
        send(Shown::Nothing("This picture is too large for a preview"));
        return facts;
    }
    if ["image/gif", "image/webp", "image/apng"].contains(&mime) && let Some(frames) = frames(path, w as i64 * h as i64, cancel) {
        send(Shown::Frames(frames));
        return facts;
    }
    // Drawings have no pixels of their own, so they are made sharp for a big window.
    let wanted = if mime.contains("svg") { 1600 } else { EDGE };
    let small = w <= wanted && h <= wanted && !mime.contains("svg");
    let loaded = if small { gdk_pixbuf::Pixbuf::from_file(path) } else { gdk_pixbuf::Pixbuf::from_file_at_scale(path, wanted, wanted, true) };
    match loaded {
        Ok(p) => send(Shown::Picture(texture(&p.apply_embedded_orientation().unwrap_or(p)))),
        Err(_) => send(Shown::Nothing(CANT)),
    }
    facts
}

/// Every frame of an animation, as long as they fit in a sensible amount of memory.
#[allow(deprecated)] // GTK has no other animation reader that works without GStreamer.
fn frames(path: &Path, pixels: i64, cancel: &Cancel) -> Option<Vec<(gdk::Texture, Duration)>> {
    let animation = gdk_pixbuf::PixbufAnimation::from_file(path).ok()?;
    if animation.is_static_image() {
        return None;
    }
    let mut now = std::time::SystemTime::now();
    let iter = animation.iter(Some(now));
    let mut out = vec![];
    while out.len() < 400 && out.len() as i64 * pixels < 64_000_000 && !cancel.is_cancelled() {
        let stay = iter.delay_time()?.max(Duration::from_millis(20));
        out.push((texture(&iter.pixbuf().copy()?), stay));
        now += stay;
        // A looping animation comes around again; a full turn is enough.
        iter.advance(now);
        if iter.on_currently_loading_frame() {
            break;
        }
    }
    Some(out)
}

fn pdf(path: &Path, desk: Desk, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    match Pages::open(path, desk, cancel) {
        Ok(pages) => {
            let count = format::count(pages.count as usize, "page", "pages");
            send(Shown::Pages(pages));
            Some(count)
        }
        Err(why) => {
            if !cancel.is_cancelled() {
                send(Shown::Nothing(why));
            }
            None
        }
    }
}

/// One picture at a sensible size, for comparing. None when it is not a picture.
pub fn still(entry: &Entry) -> Option<gdk::Texture> {
    let path = entry.path();
    let (mime, _) = gio::content_type_guess(Some(&entry.name), Some(&head(&path, 4096)[..]));
    if !mime.starts_with("image/") {
        return None;
    }
    let (_, w, h) = gdk_pixbuf::Pixbuf::file_info(&path)?;
    if w as i64 * h as i64 > PIXELS {
        return None;
    }
    let loaded = if w <= EDGE && h <= EDGE && !mime.contains("svg") { gdk_pixbuf::Pixbuf::from_file(&path) } else { gdk_pixbuf::Pixbuf::from_file_at_scale(&path, EDGE, EDGE, true) }.ok()?;
    Some(texture(&loaded.apply_embedded_orientation().unwrap_or(loaded)))
}
