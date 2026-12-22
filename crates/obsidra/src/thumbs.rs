//! Pictures of files, shared with other apps through ~/.cache/thumbnails (freedesktop spec).
//! A few worker threads take whatever is nearest to the middle of the screen right now; a row that
//! scrolls away simply drops out of the next wish list.

use crate::icons::{self, Icon};
use gtk::{gdk, gdk_pixbuf::Pixbuf, gio, glib};
use gtk::prelude::*;
use obsidra_core::{Entry, Kind};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Want {
    pub path: PathBuf,
    pub modified: i64,
    /// One of `SIZES`.
    pub px: i32,
}

const SIZES: [(i32, &str); 4] = [(128, "normal"), (256, "large"), (512, "x-large"), (1024, "xx-large")];
/// Bytes of decoded pictures kept in memory.
const BUDGET: usize = 96 << 20;

struct Image {
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    bytes: glib::Bytes,
}

#[derive(Default)]
struct Queue {
    /// Per pane, best last.
    wanted: HashMap<usize, Vec<Want>>,
    working: HashSet<Want>,
}

static QUEUE: LazyLock<(Mutex<Queue>, Condvar)> = LazyLock::new(Default::default);
static FFMPEGTHUMBNAILER: LazyLock<bool> = LazyLock::new(|| glib::find_program_in_path("ffmpegthumbnailer").is_some());
static FFMPEG: LazyLock<bool> = LazyLock::new(|| glib::find_program_in_path("ffmpeg").is_some());
static PDFTOPPM: LazyLock<bool> = LazyLock::new(|| glib::find_program_in_path("pdftoppm").is_some());

#[derive(Default)]
struct Cache {
    ready: HashMap<Want, (gdk::Texture, usize, u64)>,
    failed: HashSet<Want>,
    bytes: usize,
    clock: u64,
}

type Listener = Rc<dyn Fn(&Want, &gdk::Texture) -> bool>;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
}

/// What to ask for to show `entry` at `px` real pixels; None when it has no picture.
pub fn want(entry: &Entry, px: i32) -> Option<Want> {
    if entry.kind != Kind::File || entry.broken || entry.size == 0 {
        return None;
    }
    let can = match icons::file_type(entry).icon {
        Icon::Image => true,
        Icon::Video => *FFMPEGTHUMBNAILER || *FFMPEG,
        Icon::Pdf => *PDFTOPPM && entry.extension() == "pdf",
        _ => false,
    };
    let px = SIZES.iter().map(|s| s.0).find(|&s| s >= px).unwrap_or(1024);
    can.then(|| Want { path: entry.path(), modified: entry.modified, px })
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

/// Called with each picture as it is ready, until it returns false.
pub fn on_ready(listener: impl Fn(&Want, &gdk::Texture) -> bool + 'static) {
    LISTENERS.with_borrow_mut(|l| l.push(Rc::new(listener)));
}

/// Replaces everything `owner` was waiting for. The most wanted comes last.
pub fn request(owner: usize, mut wants: Vec<Want>) {
    static START: std::sync::Once = std::sync::Once::new();
    CACHE.with_borrow(|c| wants.retain(|w| !c.failed.contains(w) && !c.ready.contains_key(w)));
    let (queue, bell) = &*QUEUE;
    let mut queue = queue.lock().unwrap();
    if wants.is_empty() {
        queue.wanted.remove(&owner);
        return;
    }
    queue.wanted.insert(owner, wants);
    drop(queue);
    bell.notify_all();
    START.call_once(|| {
        let (done, results) = async_channel::unbounded();
        let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4));
        for _ in 0..workers {
            let done = done.clone();
            std::thread::Builder::new().name("thumbnails".into()).spawn(move || work(&done)).expect("a thread");
        }
        glib::spawn_future_local(async move {
            while let Ok((want, image)) = results.recv().await {
                finished(want, image);
            }
        });
    });
}

fn finished(want: Want, image: Option<Image>) {
    let Some(i) = image else {
        CACHE.with_borrow_mut(|c| c.failed.insert(want));
        return;
    };
    let format = if i.alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    let texture: gdk::Texture = gdk::MemoryTexture::new(i.width, i.height, format, &i.bytes, i.stride).upcast();
    CACHE.with_borrow_mut(|c| {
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
    let mut listeners = LISTENERS.take();
    listeners.retain(|l| l(&want, &texture));
    LISTENERS.with_borrow_mut(|added| {
        listeners.append(added);
        *added = listeners;
    });
}

fn work(done: &async_channel::Sender<(Want, Option<Image>)>) {
    let (queue, bell) = &*QUEUE;
    loop {
        let want = {
            let mut q = queue.lock().unwrap();
            loop {
                let next = q.wanted.values_mut().find_map(|w| w.pop());
                match next {
                    Some(w) if q.working.insert(w.clone()) => break w,
                    Some(_) => {}
                    None => q = bell.wait(q).unwrap(),
                }
            }
        };
        let image = make(&want);
        queue.lock().unwrap().working.remove(&want);
        if done.send_blocking((want, image)).is_err() {
            return;
        }
    }
}

fn make(want: &Want) -> Option<Image> {
    let root = glib::user_cache_dir().join("thumbnails");
    // Pictures of thumbnails, and pulling whole files over the network, help nobody.
    if want.path.starts_with(&root) || want.path.to_string_lossy().contains("/gvfs/") {
        return raw(&Pixbuf::from_file(&want.path).ok().filter(|_| want.path.starts_with(&root))?);
    }
    let uri = gio::File::for_path(&want.path).uri();
    let name = format!("{}.png", glib::compute_checksum_for_string(glib::ChecksumType::Md5, &uri)?);
    let stamp = want.modified.to_string();
    let fresh = |file: &Path| Pixbuf::from_file(file).ok().filter(|p| p.option("tEXt::Thumb::MTime").is_some_and(|m| m == stamp));
    let folder = SIZES.iter().find(|s| s.0 == want.px)?.1;
    let file = root.join(folder).join(&name);
    if let Some(known) = fresh(&file) {
        return raw(&known);
    }
    let failed = root.join("fail/obsidra").join(&name);
    if fresh(&failed).is_some() {
        return None;
    }
    let keys = [("tEXt::Thumb::URI", uri.as_str()), ("tEXt::Thumb::MTime", stamp.as_str()), ("tEXt::Software", "Obsidra")];
    match picture(want, &root) {
        Some(p) => {
            save(&p, &file, &keys);
            raw(&p)
        }
        None => {
            // Without ffmpeg the file may only be waiting for a tool to be installed.
            let final_say = *FFMPEG || *FFMPEGTHUMBNAILER || want.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
            if let Some(dot) = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, 1, 1).filter(|_| final_say) {
                dot.fill(0);
                save(&dot, &failed, &keys);
            }
            None
        }
    }
}

fn raw(p: &Pixbuf) -> Option<Image> {
    Some(Image { width: p.width(), height: p.height(), stride: p.rowstride() as usize, alpha: p.has_alpha(), bytes: p.read_pixel_bytes() })
}

/// A thumbnail that can't be saved is only slower next time.
fn save(p: &Pixbuf, file: &Path, keys: &[(&str, &str)]) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let Ok(png) = p.save_to_bufferv("png", keys) else { return };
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

fn picture(want: &Want, root: &Path) -> Option<Pixbuf> {
    let ext = want.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let (path, px) = (&want.path, want.px);
    if ext == "pdf" {
        return through(root, |out| {
            // pdftoppm adds ".png" to the name itself.
            let mut c = Command::new("pdftoppm");
            c.args(["-png", "-singlefile", "-f", "1", "-scale-to", &px.to_string()]).arg(path).arg(out.with_extension(""));
            c
        });
    }
    if let Some((format, w, h)) = Pixbuf::file_info(path) {
        // Everything but JPEG is decoded at full size first: a small file can unpack to gigabytes.
        let safe = format.name().is_some_and(|n| n == "jpeg" || n == "svg") || w as i64 * h as i64 <= 64_000_000;
        if !safe {
            return None;
        }
        let size = if w > 0 && w <= px && h <= px && format.name().is_none_or(|n| n != "svg") { Pixbuf::from_file(path) } else { Pixbuf::from_file_at_scale(path, px, px, true) };
        if let Ok(p) = size {
            return p.apply_embedded_orientation().or(Some(p));
        }
    }
    // Films, and picture formats gdk-pixbuf has no loader for here (webp, avif).
    if *FFMPEGTHUMBNAILER {
        let made = through(root, |out| {
            let mut c = Command::new("ffmpegthumbnailer");
            c.args(["-s", &px.to_string(), "-i"]).arg(path).arg("-o").arg(out);
            c
        });
        if made.is_some() {
            return made;
        }
    }
    if !*FFMPEG {
        return None;
    }
    // A second in skips black openings; very short clips have nothing there.
    ["1", "0"].iter().find_map(|at| {
        through(root, |out| {
            let mut input = std::ffi::OsString::from("file:");
            input.push(path);
            let mut c = Command::new("ffmpeg");
            c.args(["-nostdin", "-loglevel", "quiet", "-y", "-threads", "1", "-protocol_whitelist", "file", "-ss", at, "-i"]).arg(input);
            c.args(["-frames:v", "1", "-vf", &format!("scale={px}:{px}:force_original_aspect_ratio=decrease")]).arg(out);
            c
        })
    })
}

/// Runs a tool that writes a PNG, for at most 15 seconds.
fn through(root: &Path, command: impl Fn(&Path) -> Command) -> Option<Pixbuf> {
    std::fs::create_dir_all(root).ok()?;
    let out = root.join(format!(".obsidra-{}-{:?}.png", std::process::id(), std::thread::current().id()));
    let mut child = command(&out).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
    let started = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if started.elapsed() < Duration::from_secs(15) => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let made = ok.then(|| Pixbuf::from_file(&out).ok()).flatten();
    let _ = std::fs::remove_file(&out);
    made
}
