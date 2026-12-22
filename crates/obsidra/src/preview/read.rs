//! Reads a file into something that can be shown. Runs on a worker thread, and expects the worst:
//! huge files, broken files, files made to hurt a decoder.

use super::text::{self, Styled};
use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use obsidra_core::{Cancel, Entry, Kind, archive, format, list, sort};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Text past this is cut: a preview is for a look, not for reading a log of 4 GB.
const TEXT_BYTES: u64 = 256 * 1024;
const PIXELS: i64 = 120_000_000;
const EDGE: i32 = 3200;
const PDF_PAGES: u32 = 20;

pub enum Shown {
    Picture(gdk::Texture),
    /// An animation: each frame and how long it stays.
    Frames(Vec<(gdk::Texture, Duration)>),
    Text(Styled),
    /// One page; more follow.
    Page(gdk::Texture),
    Media { video: bool },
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

fn contents(entry: &Entry, path: &Path, mime: &str, head: &[u8], dark: bool, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    let ext = entry.extension();
    if archive::is_archive(&entry.display_name()) {
        return match archive::entries(path, Path::new("")) {
            Ok(all) => Some(names(all, send)),
            Err(_) => {
                send(Shown::Nothing("This archive can't be opened"));
                None
            }
        };
    }
    if mime.starts_with("image/") {
        return picture(path, mime, entry.size, cancel, send);
    }
    if mime.starts_with("video/") || mime.starts_with("audio/") {
        send(Shown::Media { video: mime.starts_with("video/") });
        return None;
    }
    if mime == "application/pdf" {
        return pdf(path, cancel, send);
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
    send(Shown::Text(if ["md", "markdown"].contains(&ext.as_str()) { text::markdown(&text) } else { text::code(&text, &entry.display_name(), &ext, dark, cancel) }));
    cut.then(|| "only the beginning is shown".into())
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
        send(Shown::Nothing(CANT));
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

fn pdf(path: &Path, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    let mut pages = 0;
    for page in 1..=PDF_PAGES {
        let n = page.to_string();
        let mut command = Command::new("pdftoppm");
        command.args(["-f", &n, "-l", &n, "-scale-to", "1500", "-png"]).arg(path);
        match run(command, 60_000_000, cancel) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                send(Shown::Nothing("Install poppler (pdftoppm) to see PDF pages here"));
                return None;
            }
            Ok(png) if !png.is_empty() => match gdk::Texture::from_bytes(&glib::Bytes::from_owned(png)) {
                Ok(t) => send(Shown::Page(t)),
                Err(_) => break,
            },
            _ => break,
        }
        pages = page;
    }
    if pages == 0 && !cancel.is_cancelled() {
        send(Shown::Nothing("This PDF can't be opened. It may be damaged or need a password."));
    }
    (pages == PDF_PAGES).then(|| format!("first {PDF_PAGES} pages"))
}

/// Runs a helper with a limit on time and output, and stops it when the preview moves on.
fn run(mut command: Command, most: u64, cancel: &Cancel) -> std::io::Result<Vec<u8>> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let pipe = child.stdout.take().expect("piped above");
    let reader = std::thread::spawn(move || {
        let mut out = vec![];
        let _ = pipe.take(most).read_to_end(&mut out);
        out
    });
    let start = Instant::now();
    while !reader.is_finished() {
        if cancel.is_cancelled() || start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    // Harmless once it has ended; needed when it had more to say than we take.
    let _ = child.kill();
    child.wait()?;
    let out = reader.join().unwrap_or_default();
    Ok(if cancel.is_cancelled() { vec![] } else { out })
}
