//! What a file says about itself beyond its entry: when a photo was taken, how long a song is, what a
//! folder holds. Reading it costs a look into the file, so it is done for the rows on screen, or for a
//! whole folder in the background, and kept beside the listing.

use crate::entry::{Entry, Kind};
use crate::notes::{self, Notes};
use rayon::prelude::*;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufReader, Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Which part of `Meta` someone wants: each costs a different kind of look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Need(u8);

impl Need {
    pub const NOTHING: Need = Need(0);
    /// Last opened, and where a link points.
    pub const STAT: Need = Need(1);
    /// How many items a folder holds.
    pub const ITEMS: Need = Need(2);
    /// What is written inside pictures, sounds and films.
    pub const MEDIA: Need = Need(4);
    /// Stars and comment.
    pub const NOTES: Need = Need(8);

    pub fn and(self, other: Need) -> Need {
        Need(self.0 | other.0)
    }

    fn has(self, other: Need) -> bool {
        self.0 & other.0 == other.0
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    have: Need,
    pub opened: Option<i64>,
    pub target: Option<Box<str>>,
    pub items: Option<u32>,
    pub notes: Notes,
    /// Width and height the way it is meant to be seen, turned if the camera was.
    pub pixels: Option<(u32, u32)>,
    pub taken: Option<i64>,
    pub seconds: Option<u32>,
    pub camera: Option<Box<str>>,
    pub title: Option<Box<str>>,
    pub artist: Option<Box<str>>,
    pub album: Option<Box<str>>,
    pub track: Option<u32>,
    pub year: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medium {
    Picture,
    Sound,
    Film,
}

/// By the ending of the name alone.
pub fn medium(entry: &Entry) -> Option<Medium> {
    if entry.kind != Kind::File || entry.broken {
        return None;
    }
    Some(match entry.extension().as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "heif" | "avif" | "jxl" => Medium::Picture,
        end if crate::raster::RAW.contains(&end) => Medium::Picture,
        "mp3" | "flac" | "ogg" | "oga" | "opus" | "m4a" | "m4b" | "aac" | "wav" | "aif" | "aiff" | "ape" | "wv" | "mpc" | "spx" => Medium::Sound,
        "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" | "ogv" | "3gp" | "m2ts" | "mts" => Medium::Film,
        _ => return None,
    })
}

type Known = HashMap<OsString, (i64, u64, Arc<Meta>)>;
static KNOWN: LazyLock<Mutex<HashMap<Arc<Path>, Known>>> = LazyLock::new(Default::default);
/// Files remembered before other folders are forgotten.
const MOST: usize = 150_000;

/// What is known about this version of a file, when that covers `need`.
pub fn known(entry: &Entry, need: Need) -> Option<Arc<Meta>> {
    let known = KNOWN.lock().unwrap();
    let (modified, size, meta) = known.get(&entry.dir)?.get(&entry.name)?;
    (*modified == entry.modified && *size == entry.size && meta.have.has(need)).then(|| meta.clone())
}

/// After an explicit reload everything in the folder is read again.
pub fn forget(dir: &Path) {
    KNOWN.lock().unwrap().remove(dir);
}

/// Reads what is missing, several files at once. False when `until` came or it was cancelled first.
pub fn learn(entries: &[Arc<Entry>], need: Need, until: Option<Instant>, cancel: &crate::Cancel) -> bool {
    // Not the shared pool: a folder of films must not hold up listings.
    // Nor must a share that went away hold up the other folders.
    type Pool = LazyLock<Option<rayon::ThreadPool>>;
    fn pool() -> Option<rayon::ThreadPool> {
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(2, 6);
        rayon::ThreadPoolBuilder::new().num_threads(threads).thread_name(|_| "metadata".into()).build().ok()
    }
    static NEAR: Pool = LazyLock::new(pool);
    static FAR: Pool = LazyLock::new(pool);
    let missing: Vec<_> = entries.iter().filter(|e| known(e, need).is_none()).collect();
    if missing.is_empty() {
        return true;
    }
    let whole = AtomicBool::new(true);
    let work = || {
        missing.par_chunks(16).for_each(|some| {
            let mut found = vec![];
            for e in some {
                if cancel.is_cancelled() || until.is_some_and(|t| Instant::now() > t) {
                    whole.store(false, Relaxed);
                    break;
                }
                found.push((*e, Arc::new(read(e, need, known(e, Need::NOTHING).as_deref()))));
            }
            keep(found);
        })
    };
    match if crate::far::is_far(&missing[0].dir) { &*FAR } else { &*NEAR } {
        Some(pool) => pool.install(work),
        None => work(),
    }
    whole.into_inner()
}

fn keep(found: Vec<(&Arc<Entry>, Arc<Meta>)>) {
    // Dropped after the lock is free again: the interface waits for it.
    let mut _old = None;
    let mut known = KNOWN.lock().unwrap();
    for (e, meta) in found {
        if !known.contains_key(&e.dir) && known.values().map(|d| d.len()).sum::<usize>() > MOST {
            _old = Some(std::mem::take(&mut *known));
        }
        known.entry(e.dir.clone()).or_default().insert(e.name.clone(), (e.modified, e.size, meta));
    }
}

fn read(entry: &Entry, need: Need, before: Option<&Meta>) -> Meta {
    let mut meta = before.cloned().unwrap_or_default();
    let missing = |part| need.has(part) && !meta.have.has(part);
    let (stat, items, media, notes) = (missing(Need::STAT), missing(Need::ITEMS), missing(Need::MEDIA), missing(Need::NOTES));
    meta.have = meta.have.and(need);
    let path = entry.path();
    if stat {
        meta.opened = path.metadata().or_else(|_| path.symlink_metadata()).ok().map(|m| m.atime());
        meta.target = if entry.is_link { std::fs::read_link(&path).ok().map(|t| t.to_string_lossy().into()) } else { None };
    }
    if notes {
        meta.notes = notes::of(&path);
    }
    if items && entry.is_dir() {
        meta.items = std::fs::read_dir(&path).ok().map(|d| d.count() as u32);
    }
    if media && let Some(medium) = medium(entry) {
        // These readers take in whatever people download; one bad file must not stop the rest.
        let read = std::panic::catch_unwind(|| {
            let mut found = Meta::default();
            match medium {
                Medium::Picture => picture(&path, &mut found),
                // Finding the length can take reading most of the file, which nobody wants over a network.
                _ if path.as_os_str().as_bytes().windows(6).any(|w| w == b"/gvfs/") => {}
                Medium::Sound => sound(&path, &mut found),
                Medium::Film => film(&path, &mut found),
            }
            found
        });
        if let Ok(f) = read {
            meta = Meta { have: meta.have, opened: meta.opened, target: meta.target, items: meta.items, notes: meta.notes, ..f };
        }
    }
    meta
}

/// Without spaces and zero bytes around it; None when nothing is left.
fn text(raw: &str) -> Option<Box<str>> {
    let raw = raw.trim_matches(|c: char| c.is_whitespace() || c.is_control());
    // A title is a line, however much someone wrote into the field.
    (!raw.is_empty()).then(|| raw.chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect::<String>().into())
}

fn picture(path: &Path, meta: &mut Meta) {
    let Ok(file) = std::fs::File::open(path) else { return };
    let mut file = BufReader::new(file);
    let raw = path.extension().is_some_and(|e| ["dng", "nef", "cr2", "arw", "orf", "rw2", "pef", "srw"].iter().any(|r| e.eq_ignore_ascii_case(r)));
    if !raw {
        meta.pixels = imagesize::reader_size(&mut file).ok().and_then(|s| Some((s.width.try_into().ok()?, s.height.try_into().ok()?)));
        if file.rewind().is_err() {
            return;
        }
    }
    let Ok(exif) = exif::Reader::new().read_from_container(&mut file) else { return };
    let field = |tag| exif.get_field(tag, exif::In::PRIMARY);
    let number = |tag| field(tag).and_then(|f| f.value.get_uint(0));
    let words = |tag| match &field(tag)?.value {
        exif::Value::Ascii(lines) => text(&String::from_utf8_lossy(lines.first()?)),
        _ => None,
    };
    if raw {
        // The plain size tags of a raw file often tell about the small picture inside it.
        meta.pixels = number(exif::Tag::PixelXDimension).zip(number(exif::Tag::PixelYDimension));
    }
    // HEIF turns the picture itself, and says so again here.
    let turned = number(exif::Tag::Orientation).is_some_and(|o| (5..=8).contains(&o));
    if turned && !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif")) {
        meta.pixels = meta.pixels.map(|(w, h)| (h, w));
    }
    meta.camera = match (words(exif::Tag::Make), words(exif::Tag::Model)) {
        (Some(make), Some(model)) => {
            // "Canon" and "Canon EOS R6" are one name; "NIKON CORPORATION" is best left at "NIKON".
            let brand = make.split_whitespace().next().unwrap_or_default();
            if model.to_lowercase().starts_with(&brand.to_lowercase()) { Some(model) } else { Some(format!("{brand} {model}").into()) }
        }
        (make, model) => model.or(make),
    };
    meta.taken = [exif::Tag::DateTimeOriginal, exif::Tag::DateTimeDigitized].into_iter().find_map(|tag| match &field(tag)?.value {
        exif::Value::Ascii(lines) => exif::DateTime::from_ascii(lines.first()?).ok().and_then(|d| local(d.year.into(), d.month.into(), d.day.into(), d.hour.into(), d.minute.into(), d.second.into())),
        _ => None,
    });
    meta.title = words(exif::Tag::ImageDescription);
    meta.artist = words(exif::Tag::Artist);
}

/// Cameras write the time on the wall, which is taken as the wall's here.
fn local(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<i64> {
    if year < 1900 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None; // A camera without a clock writes zeros.
    }
    // SAFETY: an all-zero tm is valid, and mktime only reads and corrects the one it is given.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst) = (year - 1900, month - 1, day, hour, minute, second, -1);
        Some(libc::mktime(&mut tm)).filter(|&t| t != -1)
    }
}

fn sound(path: &Path, meta: &mut Meta) {
    use lofty::config::ParseOptions;
    use lofty::prelude::*;
    let Ok(probe) = lofty::probe::Probe::open(path).map(|p| p.options(ParseOptions::new().read_cover_art(false))) else { return };
    let Ok(file) = probe.guess_file_type().map_err(Into::into).and_then(|p| p.read()) else { return };
    meta.seconds = Some(file.properties().duration().as_secs_f64().round() as u32).filter(|&s| s > 0);
    if let Some(tag) = file.primary_tag().or(file.first_tag()) {
        meta.title = tag.title().and_then(|t| text(&t));
        meta.artist = tag.artist().and_then(|t| text(&t));
        meta.album = tag.album().and_then(|t| text(&t));
        meta.track = tag.track();
        meta.year = tag.date().map(|d| d.year);
    }
}

/// ffprobe knows every film; without it only MP4 files tell their length.
fn film(path: &Path, meta: &mut Meta) {
    static FFPROBE: LazyLock<bool> = LazyLock::new(|| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("ffprobe").is_file())));
    if !*FFPROBE {
        return sound(path, meta);
    }
    let mut input = OsString::from("file:");
    input.push(path);
    let what = "format=duration:format_tags=title,artist,album,creation_time:stream=width,height:stream_side_data=rotation";
    let mut command = Command::new("ffprobe");
    command.args(["-v", "quiet", "-protocol_whitelist", "file", "-select_streams", "v:0", "-show_entries", what, "-of", "default=noprint_wrappers=1", "-i"]).arg(input);
    let Some(out) = output(command) else { return };
    let (mut size, mut turned) = ((0, 0), false);
    for (key, value) in out.lines().filter_map(|l| l.split_once('=')) {
        match key {
            "width" => size.0 = value.parse().unwrap_or(0),
            "height" => size.1 = value.parse().unwrap_or(0),
            "rotation" => turned = value.parse::<f64>().is_ok_and(|r| (r / 90.0).round() as i64 % 2 != 0),
            "duration" => meta.seconds = value.parse::<f64>().ok().map(|s| s.round() as u32),
            "TAG:title" => meta.title = text(value),
            "TAG:artist" => meta.artist = text(value),
            "TAG:album" => meta.album = text(value),
            "TAG:creation_time" => meta.taken = utc(value),
            _ => {}
        }
    }
    meta.pixels = (size.0 > 0 && size.1 > 0).then_some(if turned { (size.1, size.0) } else { size });
}

/// "2024-05-03T10:20:30.000000Z" as seconds.
fn utc(text: &str) -> Option<i64> {
    let mut n = text.split(|c: char| !c.is_ascii_digit()).map(|p| p.parse::<i32>().ok());
    let mut next = || n.next().flatten();
    // SAFETY: as in `local`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec) = (next()? - 1900, next()? - 1, next()?, next()?, next()?, next()?);
        // Many programs leave the field at the start of 1904 or 1970.
        Some(libc::timegm(&mut tm)).filter(|&t| t > 86_400)
    }
}

/// What a helper prints, unless it takes more than eight seconds.
fn output(mut command: Command) -> Option<String> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let started = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    let mut out = vec![];
    child.stdout.take()?.take(64 << 10).read_to_end(&mut out).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// 75 -> "1:15", 3700 -> "1:01:40".
pub fn length(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cancel;

    /// A JPEG header with an EXIF block: made on 3 May 2024 with a Canon, held upright.
    fn photo() -> Vec<u8> {
        let mut exif: Vec<u8> = b"Exif\0\0II*\0\x08\0\0\0".to_vec();
        let strings: [(u16, &[u8]); 3] = [(0x010f, b"Canon\0"), (0x0110, b"EOS R6\0"), (0x9003, b"2024:05:03 10:20:30\0")];
        // One directory with make, model, orientation and a pointer; the date sits in the EXIF directory.
        let entry = |tag: u16, kind: u16, n: u32, value: u32| [&tag.to_le_bytes()[..], &kind.to_le_bytes(), &n.to_le_bytes(), &value.to_le_bytes()].concat();
        let (make, model, sub) = (8 + 2 + 4 * 12 + 4, 8 + 2 + 4 * 12 + 4 + 6, 8 + 2 + 4 * 12 + 4 + 14);
        exif.extend(4u16.to_le_bytes());
        exif.extend(entry(strings[0].0, 2, 6, make));
        exif.extend(entry(strings[1].0, 2, 7, model));
        exif.extend(entry(0x0112, 3, 1, 6));
        exif.extend(entry(0x8769, 4, 1, sub));
        exif.extend([0; 4]);
        exif.extend(strings[0].1);
        exif.extend(strings[1].1);
        exif.push(0);
        exif.extend(1u16.to_le_bytes());
        exif.extend(entry(strings[2].0, 2, 20, sub + 2 + 12 + 4));
        exif.extend([0; 4]);
        exif.extend(strings[2].1);
        let mut out = b"\xff\xd8\xff\xe1".to_vec();
        out.extend((exif.len() as u16 + 2).to_be_bytes());
        out.extend(exif);
        // A frame of 400 by 300, then the end.
        out.extend(b"\xff\xc0\0\x0b\x08\x01\x2c\x01\x90\x01\x01\x11\0\xff\xd9");
        out
    }

    /// One second of silence.
    fn wav() -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        out.extend(8000u32.to_le_bytes());
        out.extend(8000u32.to_le_bytes());
        out.extend(b"\x01\0\x08\0data");
        out.extend(8000u32.to_le_bytes());
        out.extend([128; 8000]);
        let size = out.len() as u32 - 8;
        out[4..8].copy_from_slice(&size.to_le_bytes());
        out
    }

    #[test]
    fn reads_once_and_again_after_a_change() {
        let t = tempfile::tempdir().unwrap();
        let put = |name: &str, bytes: &[u8]| std::fs::write(t.path().join(name), bytes).unwrap();
        put("a.jpg", &photo());
        put("b.wav", &wav());
        put("broken.jpg", b"\xff\xd8\xff\xe1\0\x03");
        put("empty.mp3", b"");
        std::fs::create_dir(t.path().join("d")).unwrap();
        put("d/one", b"");
        std::os::unix::fs::symlink("d", t.path().join("link")).unwrap();
        let list = || crate::list::list_dir(t.path()).unwrap().into_iter().map(Arc::new).collect::<Vec<_>>();
        let of = |name: &str, need| known(list().iter().find(|e| e.name == name).unwrap(), need);
        let all = Need::STAT.and(Need::ITEMS).and(Need::MEDIA);
        assert!(learn(&list(), Need::ITEMS, None, &Cancel::default()));
        assert!(of("a.jpg", Need::MEDIA).is_none());
        assert!(learn(&list(), all, None, &Cancel::default()));
        let photo = of("a.jpg", all).unwrap();
        assert_eq!((photo.pixels, photo.camera.as_deref()), (Some((300, 400)), Some("Canon EOS R6")));
        assert_eq!(photo.taken, local(2024, 5, 3, 10, 20, 30));
        assert_eq!(of("b.wav", all).unwrap().seconds, Some(1));
        assert_eq!(of("broken.jpg", all).unwrap().camera, None);
        assert_eq!(of("d", all).unwrap().items, Some(1));
        assert_eq!(of("link", all).unwrap().target.as_deref(), Some("d"));
        put("b.wav", b"other");
        assert!(of("b.wav", all).is_none());
        let stop = Cancel::default();
        stop.cancel();
        assert!(!learn(&list(), all, None, &stop));
        forget(t.path());
        assert!(of("a.jpg", all).is_none());
    }

    #[test]
    fn times() {
        assert_eq!(utc("2024-05-03T10:20:30.000000Z"), Some(1_714_731_630));
        assert_eq!(utc("1970-01-01T00:00:00Z"), None);
        assert_eq!(local(0, 0, 0, 0, 0, 0), None);
        assert_eq!((length(75), length(3700)), ("1:15".into(), "1:01:40".into()));
    }
}
