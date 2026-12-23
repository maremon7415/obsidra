//! Pictures of files, shared with other apps through ~/.cache/thumbnails (freedesktop spec).
//! A few worker threads take whatever is nearest to the middle of the screen right now; a row that
//! scrolls away simply drops out of the next wish list.

pub mod draw;
pub mod sandbox;
mod system;

use crate::icons::{self, Icon};
use crate::pages;
use crate::settings;
use crate::viewer::office;
use gtk::{gdk, gdk_pixbuf::Pixbuf, gio, glib};
use gtk::prelude::*;
use obsidra_core::kinds::model;
use obsidra_core::{Entry, Kind, covers, raster, sort};
use sandbox::Desk;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Condvar, LazyLock, Mutex};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Want {
    pub path: PathBuf,
    pub modified: i64,
    /// One of `SIZES`.
    pub px: i32,
    what: What,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum What {
    File,
    /// Drawn as a small sheet of paper, and never written to the shared cache: that would leave
    /// what private files say in a second place.
    Text { dark: bool },
    /// The pictures inside.
    Folder,
}

const SIZES: [(i32, &str); 4] = [(128, "normal"), (256, "large"), (512, "x-large"), (1024, "xx-large")];
/// Bytes of decoded pictures kept in memory.
const BUDGET: usize = 96 << 20;
/// Below this a page of text or a folder's contents are only noise.
const READABLE: i32 = 90;

pub struct Image {
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    bytes: glib::Bytes,
}

#[derive(Default)]
struct Queue {
    /// Per pane, best last, and whether they are on another computer.
    wanted: HashMap<usize, (bool, Vec<Want>)>,
    /// Those that may have a small picture of themselves inside, which come before all others.
    glances: HashMap<usize, (bool, Vec<Want>)>,
    working: HashSet<Want>,
}

static QUEUE: LazyLock<(Mutex<Queue>, Condvar)> = LazyLock::new(Default::default);
static FFMPEGTHUMBNAILER: LazyLock<Option<PathBuf>> = LazyLock::new(|| glib::find_program_in_path("ffmpegthumbnailer"));
static FFMPEG: LazyLock<Option<PathBuf>> = LazyLock::new(|| glib::find_program_in_path("ffmpeg"));
static PDFTOPPM: LazyLock<Option<PathBuf>> = LazyLock::new(|| glib::find_program_in_path("pdftoppm"));

#[derive(Default)]
struct Cache {
    ready: HashMap<Want, (gdk::Texture, usize, u64)>,
    /// What cameras put into the files, until the real one is there. None: nothing.
    rough: HashMap<Want, Option<gdk::Texture>>,
    failed: HashSet<Want>,
    bytes: usize,
    clock: u64,
}

type Listener = Rc<dyn Fn(&Want, &gdk::Texture) -> bool>;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
}

/// What to ask for to show `entry` at `px` real pixels in the light or the dark look; None when it has no picture.
pub fn want(entry: &Entry, px: i32, dark: bool) -> Option<Want> {
    if entry.broken || entry.kind == Kind::Special || (entry.size == 0 && !entry.is_dir()) {
        return None;
    }
    let ext = entry.extension();
    let what = match icons::file_type(entry).icon {
        _ if raster::knows(&ext) && !entry.is_dir() => What::File,
        _ if entry.is_dir() => (px >= READABLE && settings::get().folder_previews && matches!(icons::of(entry), Icon::Folder(None))).then_some(What::Folder)?,
        Icon::Image | Icon::Vector | Icon::Font => What::File,
        Icon::Video if FFMPEGTHUMBNAILER.is_some() || FFMPEG.is_some() => What::File,
        _ if pages::Kind::of(&entry.display_name(), &icons::mime(entry)).is_some() => What::File,
        Icon::Program if ext == "desktop" => What::File,
        Icon::Model if model::ENDS.contains(&ext.as_str()) => What::File,
        _ if office::has_page(&ext) => What::File,
        Icon::Text | Icon::Markdown | Icon::Log | Icon::Config | Icon::Code(_) | Icon::Web | Icon::Script => (px >= READABLE).then_some(What::Text { dark })?,
        _ if covers::may_have(&ext) || system::may_show(&entry.display_name(), &ext) => What::File,
        Icon::Sheet if px >= READABLE && matches!(ext.as_str(), "csv" | "tsv") => What::Text { dark },
        _ => return None,
    };
    let px = SIZES.iter().map(|s| s.0).find(|&s| s >= px).unwrap_or(1024);
    Some(Want { path: entry.path(), modified: entry.modified, px, what })
}

pub fn cached(want: &Want) -> Option<gdk::Texture> {
    CACHE.with_borrow_mut(|c| {
        c.clock += 1;
        let now = c.clock;
        c.ready.get_mut(want).map(|(t, _, used)| {
            *used = now;
            t.clone()
        })
    })
}

/// The same, or a first impression of it.
pub fn glimpse(want: &Want) -> Option<gdk::Texture> {
    cached(want).or_else(|| CACHE.with_borrow(|c| c.rough.get(want).cloned().flatten()))
}

/// The largest picture of `entry` that is in memory.
pub fn at_hand(entry: &Entry) -> Option<gdk::Texture> {
    SIZES.iter().rev().find_map(|s| glimpse(&want(entry, s.0, false)?))
}

/// Lets go of every picture in memory; they are still on the disk.
pub fn forget() {
    CACHE.take();
}

/// Called with each picture as it is ready, until it returns false.
pub fn on_ready(listener: impl Fn(&Want, &gdk::Texture) -> bool + 'static) {
    system::prepare();
    LISTENERS.with_borrow_mut(|l| l.push(Rc::new(listener)));
}

/// For a page that is shown somewhere else; from any thread. One after the other, so that they don't take the computer over.
pub fn png(path: &Path, px: i32) -> Option<Vec<u8>> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let about = path.metadata().ok()?;
    file(path, std::os::unix::fs::MetadataExt::mtime(&about), px)?.save_to_bufferv("png", &[]).ok()
}

/// Replaces everything `owner` was waiting for. The most wanted comes last. `far`: they are on another computer.
pub fn request(owner: usize, mut wants: Vec<Want>, far: bool) {
    static START: std::sync::Once = std::sync::Once::new();
    CACHE.with_borrow(|c| wants.retain(|w| !c.failed.contains(w) && !c.ready.contains_key(w)));
    let (queue, bell) = &*QUEUE;
    let mut queue = queue.lock().unwrap();
    if wants.is_empty() {
        queue.wanted.remove(&owner);
        queue.glances.remove(&owner);
        return;
    }
    let photo = |w: &&Want| w.what == What::File && w.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    let glances = CACHE.with_borrow(|c| wants.iter().filter(photo).filter(|w| !c.rough.contains_key(w)).cloned().collect());
    queue.glances.insert(owner, (far, glances));
    queue.wanted.insert(owner, (far, wants));
    drop(queue);
    bell.notify_all();
    START.call_once(|| {
        let (done, results) = async_channel::unbounded();
        let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() - 1).clamp(1, 8));
        // Other computers have one worker for themselves: when they stop answering, only that one waits for them.
        for far in (0..=workers).map(|i| i == 0) {
            let done = done.clone();
            std::thread::Builder::new().name("thumbnails".into()).spawn(move || work(&done, far)).expect("a thread");
        }
        glib::spawn_future_local(async move {
            while let Ok((want, image, rough)) = results.recv().await {
                if rough { glimpsed(want, image) } else { finished(want, image) }
            }
        });
    });
}

fn glimpsed(want: Want, image: Option<Image>) {
    let texture = image.map(|i| i.texture());
    CACHE.with_borrow_mut(|c| {
        // At most 70 KB each, and quickly read again.
        if c.rough.len() > 500 {
            c.rough.clear();
        }
        c.rough.insert(want.clone(), texture.clone());
    });
    if let Some(texture) = texture && cached(&want).is_none() {
        tell(&want, &texture);
    }
}

fn finished(want: Want, image: Option<Image>) {
    let Some(i) = image else {
        CACHE.with_borrow_mut(|c| c.failed.insert(want));
        return;
    };
    let texture = i.texture();
    CACHE.with_borrow_mut(|c| {
        if let Some(rough) = c.rough.get_mut(&want) {
            rough.take();
        }
        c.clock += 1;
        c.bytes += i.bytes.len();
        c.ready.insert(want.clone(), (texture.clone(), i.bytes.len(), c.clock));
        if c.bytes > BUDGET {
            let mut by_age: Vec<_> = c.ready.iter().map(|(w, (_, size, used))| (*used, *size, w.clone())).collect();
            by_age.sort_unstable_by_key(|(used, ..)| *used);
            for (_, size, old) in by_age {
                if c.bytes < BUDGET * 3 / 4 {
                    break;
                }
                c.ready.remove(&old);
                c.bytes -= size;
            }
        }
    });
    tell(&want, &texture);
}

fn tell(want: &Want, texture: &gdk::Texture) {
    let mut listeners = LISTENERS.take();
    listeners.retain(|l| l(want, texture));
    LISTENERS.with_borrow_mut(|added| {
        listeners.append(added);
        *added = listeners;
    });
}

fn work(done: &async_channel::Sender<(Want, Option<Image>, bool)>, far: bool) {
    // There may be as many as processors: whatever the user does comes first. SAFETY: numbers only, for this thread.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 4) };
    let (queue, bell) = &*QUEUE;
    loop {
        let want = {
            let mut q = queue.lock().unwrap();
            loop {
                if let Some(w) = q.glances.values_mut().filter(|w| w.0 == far).find_map(|w| w.1.pop()) {
                    drop(q);
                    let image = glance(&w);
                    if done.send_blocking((w, image, true)).is_err() {
                        return;
                    }
                    q = queue.lock().unwrap();
                    continue;
                }
                let next = q.wanted.values_mut().filter(|w| w.0 == far).find_map(|w| w.1.pop());
                match next {
                    Some(w) if q.working.insert(w.clone()) => break w,
                    Some(_) => {}
                    None => q = bell.wait(q).unwrap(),
                }
            }
        };
        let image = make(&want);
        queue.lock().unwrap().working.remove(&want);
        if done.send_blocking((want, image, false)).is_err() {
            return;
        }
    }
}

/// The small picture inside a photo, unless the real one is there already or as quickly made.
fn glance(want: &Want) -> Option<Image> {
    const QUICK: u64 = 700_000;
    want.path.metadata().ok().filter(|m| m.len() > QUICK)?;
    let folder = SIZES.iter().find(|s| s.0 == want.px)?.1;
    if want.path.to_string_lossy().contains("/gvfs/") || glib::user_cache_dir().join("thumbnails").join(folder).join(name(&want.path)?).exists() {
        return None;
    }
    raw(&draw::small_one(raster::preview::of(&want.path, 160)?, Some(want.px))?)
}

/// What its picture is called in the shared cache.
fn name(path: &Path) -> Option<String> {
    Some(format!("{}.png", glib::compute_checksum_for_string(glib::ChecksumType::Md5, gio::File::for_path(path).uri())?))
}

fn make(want: &Want) -> Option<Image> {
    // Pulling whole files over the network helps nobody.
    if want.path.to_string_lossy().contains("/gvfs/") {
        return None;
    }
    raw(&match want.what {
        What::File => file(&want.path, want.modified, want.px)?,
        What::Text { dark } => draw::page(&want.path, want.px, dark)?,
        What::Folder => draw::folder(&inside(&want.path), want.px)?,
    })
}

/// The first pictures in a folder, in the order it shows them.
fn inside(dir: &Path) -> Vec<Pixbuf> {
    // shortcut: a folder with more files than this shows some four, not the first four.
    const LOOK_AT: usize = 3000;
    let Ok(all) = std::fs::read_dir(dir) else { return vec![] };
    let mut names: Vec<_> = all.take(LOOK_AT).flatten().map(|e| e.file_name()).filter(|n| !n.as_encoded_bytes().starts_with(b".") && has_picture(n)).collect();
    names.sort_by(|a, b| sort::natural(a.as_encoded_bytes(), b.as_encoded_bytes()));
    let picture = |name| {
        let path = dir.join(name);
        let about = path.metadata().ok().filter(|m| m.is_file() && m.len() > 0)?;
        file(&path, std::os::unix::fs::MetadataExt::mtime(&about), 256)
    };
    names.iter().take(8).filter_map(picture).take(4).collect()
}

fn has_picture(name: &std::ffi::OsStr) -> bool {
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let (kind, _) = gio::content_type_guess(Some(name), None::<&[u8]>);
    kind.starts_with("image/") || kind.starts_with("video/") || raster::knows(&ext) || matches!(pages::Kind::of(&name.to_string_lossy(), &kind), Some(pages::Kind::Pdf | pages::Kind::Comic)) || covers::may_have(&ext) || office::has_page(&ext) || model::ENDS.contains(&ext.as_str())
}

/// The largest picture of a file that is there already.
pub fn known(path: &Path, modified: i64) -> Option<Pixbuf> {
    let name = name(path)?;
    let stamp = modified.to_string();
    SIZES.iter().rev().find_map(|(_, folder)| Pixbuf::from_file(glib::user_cache_dir().join("thumbnails").join(folder).join(&name)).ok().filter(|p| p.option("tEXt::Thumb::MTime").is_some_and(|m| m == stamp)))
}

/// The thumbnail of one file, from the shared cache or made now and put there.
fn file(path: &Path, modified: i64, px: i32) -> Option<Pixbuf> {
    let root = glib::user_cache_dir().join("thumbnails");
    // No pictures of thumbnails.
    if path.starts_with(&root) {
        return Pixbuf::from_file(path).ok();
    }
    let uri = gio::File::for_path(path).uri();
    let name = name(path)?;
    let stamp = modified.to_string();
    let fresh = |file: &Path| Pixbuf::from_file(file).ok().filter(|p| p.option("tEXt::Thumb::MTime").is_some_and(|m| m == stamp));
    let folder = SIZES.iter().find(|s| s.0 == px)?.1;
    let saved = root.join(folder).join(&name);
    if let Some(known) = fresh(&saved) {
        return Some(known);
    }
    // By version, so that a new one tries again what an old one could not do.
    let failed = root.join(concat!("fail/obsidra-", env!("CARGO_PKG_VERSION"))).join(&name);
    if fresh(&failed).is_some() {
        return None;
    }
    let size = path.metadata().ok()?.len().to_string();
    let keys = [("tEXt::Thumb::URI", uri.as_str()), ("tEXt::Thumb::MTime", stamp.as_str()), ("tEXt::Thumb::Size", size.as_str()), ("tEXt::Software", "Obsidra")];
    match picture(path, px) {
        Made::Picture(p) => {
            save(&p, &saved, &keys);
            Some(p)
        }
        Made::Refused => {
            if let Some(dot) = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, 1, 1) {
                dot.fill(0);
                save(&dot, &failed, &keys);
            }
            None
        }
        Made::NoTool => None,
    }
}

impl Image {
    pub fn texture(&self) -> gdk::Texture {
        let format = if self.alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
        gdk::MemoryTexture::new(self.width, self.height, format, &self.bytes, self.stride).upcast()
    }

    pub fn weight(&self) -> usize {
        self.bytes.len()
    }
}

pub fn raw(p: &Pixbuf) -> Option<Image> {
    Some(Image { width: p.width(), height: p.height(), stride: p.rowstride() as usize, alpha: p.has_alpha(), bytes: p.read_pixel_bytes() })
}

/// A thumbnail that can't be saved is only slower next time.
fn save(p: &Pixbuf, file: &Path, keys: &[(&str, &str)]) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    // A little larger, and written four times as fast.
    let keys: Vec<_> = keys.iter().copied().chain([("compression", "1")]).collect();
    let Ok(png) = p.save_to_bufferv("png", &keys) else { return };
    let dir = file.parent().expect("inside the cache");
    let tmp = file.with_extension(format!("{}-{:?}.tmp", std::process::id(), std::thread::current().id()));
    let write = || -> std::io::Result<()> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let mut out = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        std::io::Write::write_all(&mut out, &png)?;
        std::fs::rename(&tmp, file)
    };
    if write().is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

enum Made {
    Picture(Pixbuf),
    /// Something tried and could not: not worth trying again until the file changes.
    Refused,
    /// Nothing here can draw it, which another installed package may change.
    NoTool,
}

impl From<Option<Pixbuf>> for Made {
    fn from(p: Option<Pixbuf>) -> Self {
        p.map_or(Made::Refused, Made::Picture)
    }
}

fn picture(path: &Path, px: i32) -> Made {
    let Some(desk) = Desk::new() else { return Made::NoTool };
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if office::has_page(&ext)
        && let Some(p) = own("office", path, px, &desk)
    {
        return Made::Picture(p);
    }
    if raster::knows(&ext)
        && let Some(p) = own("picture", path, px, &desk)
    {
        return Made::Picture(p);
    }
    if model::ENDS.contains(&ext.as_str()) {
        return own("model", path, px, &desk).into();
    }
    if covers::may_have(&ext)
        && let Some(cover) = covers::cover(path)
    {
        let file = desk.at("cover");
        if std::fs::write(&file, cover).is_err() {
            return Made::NoTool;
        }
        if let Some(p) = decode(&file, px, &desk) {
            return Made::Picture(p);
        }
    }
    if ext == "desktop" {
        let dirs: Vec<PathBuf> = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs()).collect();
        // An icon that is installed later should then be seen.
        return covers::launcher_icon(path, &dirs).and_then(|icon| decode(&icon, px, &desk)).map_or(Made::NoTool, Made::Picture);
    }
    let mut head = vec![];
    if std::fs::File::open(path).and_then(|f| f.take(4096).read_to_end(&mut head)).is_err() {
        return Made::NoTool;
    }
    let kind = gio::content_type_guess(Some(path), Some(&head[..])).0;
    if let Some(pages) = pages::Kind::of(&path.file_name().unwrap_or_default().to_string_lossy(), &kind) {
        match first_page(path, pages.look_at(path), px, &desk) {
            // A thumbnailer of the system, or a loader for pictures, may still know it.
            Made::NoTool => {}
            made => return made,
        }
    }
    if kind.starts_with("font/") || kind.contains("opentype") || kind.contains("x-font") || ["ttf", "otf", "ttc", "woff", "woff2"].contains(&ext.as_str()) {
        return own("font", path, px, &desk).into();
    }
    let film = kind.starts_with("video/");
    if kind.starts_with("image/")
        && let Some(p) = decode(path, px, &desk)
    {
        return Made::Picture(p);
    }
    let by_system = if film && (FFMPEGTHUMBNAILER.is_some() || FFMPEG.is_some()) { None } else { system::draw(&kind, path, px, &desk) };
    if let Some(Some(made)) = &by_system
        && let Some(p) = result(made, px)
    {
        return Made::Picture(p);
    }
    if !film && !kind.starts_with("image/") {
        return if by_system.is_some() || covers::may_have(&ext) || office::has_page(&ext) { Made::Refused } else { Made::NoTool };
    }
    // Films, and picture formats nothing above has a loader for.
    // This one paints clear parts of a picture black.
    if let Some(tool) = FFMPEGTHUMBNAILER.as_ref().filter(|_| film || FFMPEG.is_none()) {
        let args = ["-s".into(), px.to_string().into(), "-i".into(), path.into(), "-o".into(), desk.at("film.png").into()];
        if let Some(p) = tool_made(&desk, tool, &args, path, "film.png", px) {
            return Made::Picture(p);
        }
    }
    let Some(tool) = &*FFMPEG else { return if FFMPEGTHUMBNAILER.is_some() || by_system.is_some() { Made::Refused } else { Made::NoTool } };
    // A second in skips black openings; very short clips have nothing there.
    let frame = |at: &str| {
        let mut input = OsString::from("file:");
        input.push(path);
        let mut args: Vec<OsString> = ["-nostdin", "-loglevel", "quiet", "-y", "-threads", "1", "-protocol_whitelist", "file", "-ss", at, "-i"].map(Into::into).into();
        args.push(input);
        args.extend(["-frames:v".into(), "1".into(), "-vf".into(), format!("scale={px}:{px}:force_original_aspect_ratio=decrease").into(), desk.at("frame.png").into()]);
        tool_made(&desk, tool, &args, path, "frame.png", px)
    };
    film.then(|| frame("1")).flatten().or_else(|| frame("0")).into()
}

fn first_page(path: &Path, kind: pages::Kind, px: i32, desk: &Desk) -> Made {
    let pdf = |path: &Path| own("pdf", path, px, desk).or_else(|| {
        // What our own way can't draw. pdftoppm adds ".png" to the name itself.
        let args = ["-png".into(), "-singlefile".into(), "-f".into(), "1".into(), "-scale-to".into(), px.to_string().into(), path.into(), desk.at("pdf").into()];
        tool_made(desk, PDFTOPPM.as_ref()?, &args, path, "pdf.png", px)
    });
    match kind {
        pages::Kind::Pdf => pdf(path).into(),
        pages::Kind::Comic => own("comic", path, px, desk).into(),
        _ => match pages::first_by_tool(desk, path, kind, px) {
            Ok(Some(made)) if kind == pages::Kind::Print => pdf(&made).into(),
            Ok(Some(made)) => own("picture", &made, px, desk).into(),
            Ok(None) => Made::Refused,
            Err(()) => Made::NoTool,
        },
    }
}

/// JPEG and PNG are read here, as they are most of all pictures and their decoders the most tested.
/// Everything else goes through a process of its own.
fn decode(path: &Path, px: i32, desk: &Desk) -> Option<Pixbuf> {
    let mut head = [0; 8];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if head.starts_with(b"\xFF\xD8\xFF") || head.starts_with(b"\x89PNG") { draw::picture(path, px) } else { own("picture", path, px, desk) }
}

/// This program again, as a worker in the sandbox.
fn own(kind: &str, path: &Path, px: i32, desk: &Desk) -> Option<Pixbuf> {
    let me = crate::bundle::me()?;
    let args = ["--thumbnail-worker".into(), kind.into(), path.into(), desk.at("own.png").into(), px.to_string().into()];
    tool_made(desk, &me, &args, path, "own.png", px)
}

fn tool_made(desk: &Desk, tool: &Path, args: &[OsString], path: &Path, name: &str, px: i32) -> Option<Pixbuf> {
    desk.run(tool, args, path, &|| false).then(|| result(&desk.made(name)?, px)).flatten()
}

/// What a program wrote is no more to be trusted than what it read.
fn result(file: &Path, px: i32) -> Option<Pixbuf> {
    let mut head = [0; 4];
    std::fs::File::open(file).ok()?.read_exact(&mut head).ok()?;
    if &head == b"\x89PNG" { draw::picture(file, px) } else { None }
}

/// A picture in a format the interface has no loader for, by whatever program knows it.
pub fn large(path: &Path) -> Option<Pixbuf> {
    if let Made::Picture(p) = picture(path, 1024) { Some(p) } else { None }
}

/// A cover or first page that lies inside the file.
pub fn cover(path: &Path) -> Option<Pixbuf> {
    from_bytes(&covers::cover(path)?, 1024)
}

/// A picture that came inside another file, decoded as carefully as those on the disk.
pub fn from_bytes(bytes: &[u8], px: i32) -> Option<Pixbuf> {
    let desk = Desk::new()?;
    let file = desk.at("cover");
    std::fs::write(&file, bytes).ok()?;
    decode(&file, px, &desk)
}

/// Whether this font can be read without harm, tried out in the sandbox first.
pub fn font_is_sound(path: &Path) -> bool {
    Desk::new().is_some_and(|desk| own("font", path, 64, &desk).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_folders_only_when_large() {
        let entry = |name: &str, kind| Entry { name: name.into(), dir: Path::new("/nowhere").into(), kind, is_link: false, broken: false, size: 9, modified: 1, created: None, mode: 0o644, uid: 0, gid: 0 };
        assert!(want(&entry("a.rs", Kind::File), 48, true).is_none());
        assert_eq!(want(&entry("a.rs", Kind::File), 96, true).unwrap().what, What::Text { dark: true });
        assert_eq!(want(&entry("a.mp3", Kind::File), 24, true).unwrap().px, 128);
        assert!(has_picture("x.PNG".as_ref()) && has_picture("x.flac".as_ref()) && !has_picture("x.rs".as_ref()));
    }
}
