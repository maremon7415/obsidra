//! Reads a file into something that can be shown. Runs on a worker thread, and expects the worst:
//! huge files, broken files, files made to hurt a decoder.

use obsidra_core::{lang::tr, t, tn};
use super::text::{self, Styled};
use crate::pages::{self, Book, Opened};
use crate::thumbs::{self, sandbox::Desk};
use crate::viewer::media::engine;
use crate::viewer::{kinds, office};
use crate::viewer::picture::load::{self, Loaded, texture};
use gtk::{gdk, gio, glib, prelude::*};
use obsidra_core::meta::{self, Meta, Need};
use obsidra_core::{Cancel, Entry, Kind, archive, format, list, shot, sort, subtitles};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

/// Text past this is cut: a preview is for a look, not for reading a log of 4 GB.
const TEXT_BYTES: u64 = 256 * 1024;

pub enum Shown {
    Picture(Loaded),
    /// Why a picture can't be shown.
    Refused(String),
    Text(Styled),
    /// `whole` when a page is looked at as one, as in a comic.
    Pages { book: Book, sizes: Vec<[f32; 2]>, whole: bool },
    /// What to install to see this.
    Missing(String),
    /// Read by the viewer's own reader for documents, sheets and slides.
    Office,
    /// The same for letters, contacts, databases and the like, by their type.
    Own(String),
    /// `cover` for sound, `said` for films: the subtitle files beside it.
    /// `song` is its title, artist and album.
    Media { video: bool, cover: Option<gdk::Texture>, song: [Option<String>; 3], said: Vec<(String, Vec<subtitles::Line>)> },
    /// What a camera wrote into the picture, or a musician into the song.
    Details(Vec<(&'static str, String)>),
    /// What there is to say about any file.
    About(Vec<(&'static str, String)>),
    Font(super::font::Sample),
    Names { rows: Vec<(String, bool)>, total: usize },
    /// Nothing to draw, and why.
    Nothing(&'static str),
}

/// Sends what the file holds, then the line of facts that goes under it.
pub fn read(entry: &Entry, dark: bool, cancel: &Cancel, send: &dyn Fn(Shown)) -> Vec<String> {
    let path = entry.path();
    let mut facts = vec![];
    send(Shown::About(about(entry)));
    if entry.kind == Kind::Special {
        send(Shown::Nothing(t!("This is a device or a socket, not a file with contents")));
        return vec![t!("Special file").into()];
    }
    if entry.broken {
        send(Shown::Nothing(t!("This link points to something that no longer exists")));
        return vec![t!("Broken link").into()];
    }
    if entry.is_dir() {
        facts.push(t!("Folder").into());
        match list::list_dir(&path) {
            Ok(all) => facts.push(names(all, send)),
            Err(_) => send(Shown::Nothing(t!("This folder can't be opened"))),
        }
        facts.push(date(entry.modified));
        return facts;
    }
    let head = head(&path, 4096);
    let (guess, _) = gio::content_type_guess(Some(&entry.name), Some(&head[..]));
    let mime = gio::content_type_get_mime_type(&guess).unwrap_or_default().to_string();
    facts.push(crate::icons::describe_file(entry, &guess));
    facts.extend(contents(entry, &path, &mime, &head, dark, cancel, send));
    facts.push(format::size(entry.size));
    facts.push(date(entry.modified));
    facts
}

fn about(entry: &Entry) -> Vec<(&'static str, String)> {
    let target = entry.is_link.then(|| std::fs::read_link(entry.path()).ok()).flatten();
    let [owner, group] = [(entry.uid, false), (entry.gid, true)].map(|(id, group)| crate::pane::owner(id, group));
    [
        (t!("Where"), Some(crate::places::short(&entry.dir).to_string())),
        (t!("Points to"), target.map(|t| t.to_string_lossy().into_owned())),
        (t!("Type"), Some(crate::icons::file_type(entry).label.to_string())),
        (t!("Size"), (!entry.is_dir()).then(|| crate::transfers::exact_size(entry.size))),
        (t!("Modified"), (entry.modified > 0).then(|| date(entry.modified))),
        (t!("Created"), entry.created.map(date)),
        (t!("Permissions"), Some(format!("{}  \u{b7}  {owner}, {group}", crate::pane::permissions(entry.mode)))),
    ].into_iter().filter_map(|(what, value)| Some((what, value?))).collect()
}

/// What is written inside a song or a film.
fn inside(entry: &Entry, cancel: &Cancel) -> Arc<Meta> {
    meta::learn(&[Arc::new(entry.clone())], Need::MEDIA, None, cancel);
    meta::known(entry, Need::NOTHING).unwrap_or_default()
}

/// What `contents` below has a view for, other than text.
pub fn knows(name: &str, mime: &str) -> bool {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    archive::is_archive(name)
        || kinds::knows(name, mime)
        || ["image/", "video/", "audio/", "font/"].iter().any(|m| mime.starts_with(m))
        || mime == "application/pdf"
        || mime.contains("opentype")
        || mime.contains("x-font")
        || OFFICE.contains(&ext.as_str())
        || office::knows(Path::new(name))
        || ["cbz", "desktop", "appimage", "ttf", "otf", "ttc", "woff", "woff2"].contains(&ext.as_str())
}

fn contents(entry: &Entry, path: &Path, mime: &str, head: &[u8], dark: bool, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    let ext = entry.extension();
    if kinds::fits(entry, mime) {
        send(Shown::Own(mime.into()));
        return None;
    }
    if archive::is_archive(&entry.display_name()) {
        return match archive::entries_unless(path, Path::new(""), cancel) {
            Ok(all) => Some(names(all, send)),
            Err(_) => {
                send(Shown::Nothing(t!("This archive can't be opened")));
                None
            }
        };
    }
    if let Some(kind) = pages::Kind::of(&entry.display_name(), mime) {
        return paged(path, kind, None, cancel, send);
    }
    if mime.starts_with("image/") {
        let facts = picture(path, cancel, send);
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
        engine::prepare();
        let song = if video { None } else { Some(inside(entry, cancel)) };
        let words = |t: &Option<Box<str>>| t.as_deref().map(str::to_owned);
        send(Shown::Media {
            video,
            song: song.as_deref().map(|m| [words(&m.title), words(&m.artist), words(&m.album)]).unwrap_or_default(),
            cover: if video { None } else { thumbs::cover(path).as_ref().map(texture) },
            said: if video && !engine::shows_words() { subtitles::beside(path).into_iter().take(20).filter_map(said).collect() } else { vec![] },
        });
        // Reading a film can take a moment, and it plays already.
        let meta = song.unwrap_or_else(|| inside(entry, cancel));
        let details = [
            (t!("Dimensions"), meta.pixels.map(|(w, h)| format!("{w} \u{d7} {h}"))),
            (t!("Duration"), meta.seconds.map(meta::length)),
            (t!("Title"), words(&meta.title)),
            (t!("Artist"), words(&meta.artist)),
            (t!("Album"), words(&meta.album)),
            (t!("Year"), meta.year.map(|y| y.to_string())),
        ];
        send(Shown::Details(details.into_iter().filter_map(|(what, value)| Some((what, value?))).collect()));
        return meta.seconds.map(meta::length);
    }
    // A table of text is read whole, which is too much for a glance at a large one.
    let large_table = ["csv", "tsv", "tab"].contains(&ext.as_str()) && entry.size > 8 << 20;
    if entry.size > 0 && !large_table && office::knows(path) {
        send(Shown::Office);
        return None;
    }
    if OFFICE.contains(&ext.as_str()) {
        return by_suite(path, cancel, send);
    }
    if ext == "desktop" || ext == "appimage" {
        // The icon says more than the first lines of either.
        if let Some(icon) = thumbs::large(path) {
            send(Shown::Picture(Loaded::of(texture(&icon))));
            return None;
        }
    }
    if mime.starts_with("font/") || mime.contains("opentype") || mime.contains("x-font") || ["ttf", "otf", "ttc", "woff", "woff2"].contains(&ext.as_str()) {
        // A font made to break its reader breaks a process of its own, not the app.
        let sample = crate::thumbs::font_is_sound(path).then(|| super::font::Sample::of(path)).flatten();
        send(sample.map_or_else(|| Shown::Nothing(t!("This font can't be shown")), Shown::Font));
        return None;
    }
    if entry.size == 0 {
        send(Shown::Nothing(t!("This file is empty")));
        return None;
    }
    if head.is_empty() {
        send(Shown::Nothing(t!("This file can't be read. You may not have permission.")));
        return None;
    }
    if head.contains(&0) {
        send(Shown::Text(text::bytes(&head[..head.len().min(2048)], dark)));
        return (entry.size > 2048).then(|| t!("only the beginning is shown").into());
    }
    let bytes = self::head(path, TEXT_BYTES);
    let cut = entry.size > TEXT_BYTES;
    let text = String::from_utf8_lossy(&bytes);
    send(Shown::Text(text::code(&text, &entry.display_name(), dark, cancel)));
    cut.then(|| t!("only the beginning is shown").into())
}

/// Kinds that only LibreOffice can draw.
const OFFICE: [&str; 7] = ["odg", "wps", "wpd", "vsd", "vsdx", "pub", "odf"];

/// Through LibreOffice when it is here; else the picture that lies in the file.
fn by_suite(path: &Path, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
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
            return paged(&pdf, pages::Kind::Pdf, Some(desk), cancel, send);
        }
        if cancel.is_cancelled() {
            return None;
        }
    }
    match thumbs::cover(path) {
        Some(cover) => send(Shown::Picture(Loaded::of(texture(&cover)))),
        None => send(Shown::Nothing(if suite.is_some() { t!("LibreOffice could not open this document. It may be damaged or need a password.") } else { t!("Install LibreOffice to see this kind of document here") })),
    }
    None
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
    tn!("{n} item", "{n} items", n = total)
}

pub fn date(seconds: i64) -> String {
    crate::lang::moment(seconds, t!("%-d %b %Y, %H:%M"))
}

fn picture(path: &Path, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    match load::base(path, cancel) {
        Ok(loaded) => {
            let facts = format!("{} \u{d7} {}", loaded.size.0, loaded.size.1);
            send(Shown::Picture(loaded));
            Some(facts)
        }
        Err(why) => {
            send(Shown::Refused(why));
            None
        }
    }
}

fn paged(path: &Path, kind: pages::Kind, desk: Option<Desk>, cancel: &Cancel, send: &dyn Fn(Shown)) -> Option<String> {
    let book = Book::new(path, kind, desk);
    let opened = book.open_now(&|| cancel.is_cancelled());
    if cancel.is_cancelled() {
        return None;
    }
    match opened {
        Opened::Ready(sizes) => {
            let count = tn!("{n} page", "{n} pages", n = sizes.len());
            send(Shown::Pages { book, sizes, whole: kind == pages::Kind::Comic });
            return Some(count);
        }
        Opened::Locked { .. } => send(Shown::Nothing(t!("This file needs a password. Open it to type the password."))),
        Opened::Broken => send(Shown::Nothing(t!("This file can’t be opened. It may be damaged or incomplete."))),
        Opened::Missing(what) => send(Shown::Missing(tr(&what).into())),
    }
    None
}

/// The picture in a file, for comparing. None when it is none.
pub fn still(entry: &Entry) -> Option<Loaded> {
    let path = entry.path();
    let (mime, _) = gio::content_type_guess(Some(&entry.name), Some(&head(&path, 4096)[..]));
    if !mime.starts_with("image/") && !obsidra_core::raster::knows(&entry.extension()) {
        return None;
    }
    load::base(&path, &Cancel::default()).ok()
}
