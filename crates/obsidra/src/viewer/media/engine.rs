//! What plays sound and films: libmpv where it is installed (see `mpv.rs`), and GTK's own player on GStreamer elsewhere.
//!
//! GTK's media stream leaves out the speed, and choosing between the sound and subtitle tracks of a film. It plays through
//! GstPlay, which can do all of it, but keeps that object to itself. It is found in the fields of GTK's own object; where
//! it is not, those choices are simply not offered.

use super::mpv;
use crate::thumbs;
use gtk::glib::{self, ffi::GList, gobject_ffi, translate::*};
use gtk::{gdk, gio, prelude::*};
use obsidra_core::film::Part;
use obsidra_core::Entry;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// What a stream can do beyond `gtk::MediaStream`.
pub enum Engine {
    Mpv(mpv::Stream),
    Gst(Gst),
}

/// GStreamer's player inside of GTK's stream.
pub struct Gst(glib::Object);

/// Opens a file with the best player there is. Call `prepare` before, on another thread. `on` is where the film will be
/// seen: without it an older GTK turns every picture into other colours on the processor.
/// It begins at `from` when the player can do that.
pub fn open(path: &Path, on: Option<&gdk::Surface>, from: i64) -> gtk::MediaStream {
    if let Some(stream) = mpv::Stream::open(path, from) {
        if let Some(on) = on {
            stream.realize(on);
        }
        return stream.upcast();
    }
    let media = gtk::MediaFile::new();
    // Drawing with OpenGL on the processor is slower still, and stops the window for seconds.
    if let Some(on) = on.filter(|_| mpv::has_card()) {
        media.realize(on);
    }
    media.set_file(Some(&gio::File::for_path(path)));
    media.upcast()
}

/// Shows the small picture of the film until its first one is there, instead of black.
pub fn wait_with(media: &gtk::MediaStream, entry: &Entry) {
    let Some(mpv) = media.downcast_ref::<mpv::Stream>() else { return };
    if let Some(poster) = thumbs::at_hand(entry) {
        return mpv.wait_with(poster);
    }
    let (path, modified) = (entry.path(), entry.modified);
    glib::spawn_future_local(glib::clone!(#[weak] mpv, async move {
        let found = gio::spawn_blocking(move || thumbs::known(&path, modified).as_ref().and_then(thumbs::raw)).await;
        if let Ok(Some(poster)) = found {
            mpv.wait_with(poster.texture());
        }
    }));
}

/// Stops it and lets go of the file. What is shown of it stays until its widget is given something else.
pub fn close(media: &gtk::MediaStream, on: Option<&gdk::Surface>) {
    media.pause();
    // Whatever `open` told where it is seen holds on to itself until it is told the opposite.
    if let Some(on) = on.filter(|_| media.is::<mpv::Stream>() || mpv::has_card()) {
        media.unrealize(on);
    }
    match media.downcast_ref::<gtk::MediaFile>() {
        Some(file) => file.clear(),
        None => if let Some(mpv) = media.downcast_ref::<mpv::Stream>() {
            mpv.command(0, &["stop"]);
        },
    }
}

/// Whether films show the subtitle files beside them by themselves. Not before `prepare`.
pub fn shows_words() -> bool {
    mpv::is_here()
}

type Get = unsafe extern "C" fn(*mut c_void) -> *mut c_void;

/// Functions of libgstplay, which is loaded already when GTK plays through it.
struct Library {
    media_info: Get,
    sounds: unsafe extern "C" fn(*mut c_void) -> *mut GList,
    words: unsafe extern "C" fn(*mut c_void) -> *mut GList,
    index: unsafe extern "C" fn(*mut c_void) -> c_int,
    sound_language: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    words_language: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    set_sound: unsafe extern "C" fn(*mut c_void, c_int) -> glib::ffi::gboolean,
    set_words: unsafe extern "C" fn(*mut c_void, c_int) -> glib::ffi::gboolean,
    show_words: unsafe extern "C" fn(*mut c_void, glib::ffi::gboolean),
}

fn symbol(library: &CStr, name: &CStr) -> Option<*mut c_void> {
    // SAFETY: both names end in NUL, and RTLD_NOLOAD only finds what is loaded already.
    let at = unsafe {
        let lib = libc::dlopen(library.as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
        if lib.is_null() {
            return None;
        }
        libc::dlsym(lib, name.as_ptr())
    };
    (!at.is_null()).then_some(at)
}

static LIBRARY: LazyLock<Option<Library>> = LazyLock::new(|| {
    let find = |name| symbol(c"libgstplay-1.0.so.0", name);
    #[allow(clippy::missing_transmute_annotations)] // The fields above spell the types out.
    // SAFETY: each symbol has the type of its field, as declared in the headers of GstPlay.
    unsafe {
        use std::mem::transmute as typed;
        Some(Library {
            media_info: typed::<*mut c_void, _>(find(c"gst_play_get_media_info")?),
            sounds: typed::<*mut c_void, _>(find(c"gst_play_media_info_get_audio_streams")?),
            words: typed::<*mut c_void, _>(find(c"gst_play_media_info_get_subtitle_streams")?),
            index: typed::<*mut c_void, _>(find(c"gst_play_stream_info_get_index")?),
            sound_language: typed::<*mut c_void, _>(find(c"gst_play_audio_info_get_language")?),
            words_language: typed::<*mut c_void, _>(find(c"gst_play_subtitle_info_get_language")?),
            set_sound: typed::<*mut c_void, _>(find(c"gst_play_set_audio_track")?),
            set_words: typed::<*mut c_void, _>(find(c"gst_play_set_subtitle_track")?),
            show_words: typed::<*mut c_void, _>(find(c"gst_play_set_subtitle_track_enabled")?),
        })
    }
});

static READY: AtomicBool = AtomicBool::new(false);

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

/// Loads what plays. GStreamer lists all its plug-ins when it starts for the first time, and again after each update of them. That takes
/// seconds, so it is done before GTK would do it on the main thread.
pub fn prepare() {
    if ready() {
        return;
    }
    if mpv::is_here() {
        return READY.store(true, Ordering::Release);
    }
    type Init = unsafe extern "C" fn(*mut c_int, *mut c_void, *mut *mut glib::ffi::GError) -> glib::ffi::gboolean;
    // SAFETY: loads the library GTK is about to use, and calls a function that may be called from any thread, any number of times.
    unsafe {
        let lib = libc::dlopen(c"libgstreamer-1.0.so.0".as_ptr(), libc::RTLD_NOW);
        if !lib.is_null() {
            let init = libc::dlsym(lib, c"gst_init_check".as_ptr());
            if !init.is_null() {
                std::mem::transmute::<*mut c_void, Init>(init)(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            }
        }
    }
    READY.store(true, Ordering::Release);
}

/// Ends the program at once when something was played: threads of the players may still draw while the exit handlers of
/// the graphics driver tidy up below them, and that ended in a crash. Everything of ours is saved by now.
pub fn end(code: glib::ExitCode) -> glib::ExitCode {
    if ready() {
        // SAFETY: nothing runs after it.
        unsafe { libc::_exit(code.get().into()) };
    }
    code
}

/// Reads one word of our own memory. None when nothing is mapped there, where following the address would crash.
fn peek(at: usize) -> Option<usize> {
    let mut word = 0usize;
    let size = std::mem::size_of::<usize>();
    let to = libc::iovec { iov_base: (&raw mut word).cast(), iov_len: size };
    let from = libc::iovec { iov_base: at as *mut c_void, iov_len: size };
    // SAFETY: `to` is ours and as large as it says; the kernel checks `from`.
    let read = unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &from, 1, 0) };
    (at != 0 && at.is_multiple_of(size) && read == size as isize).then_some(word)
}

pub struct Track {
    pub index: i32,
    pub language: Option<String>,
    pub title: Option<String>,
    pub chosen: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chapter {
    /// Microseconds from the start.
    pub at: i64,
    pub title: String,
}

impl Engine {
    pub fn of(media: &gtk::MediaStream) -> Option<Self> {
        match media.downcast_ref::<mpv::Stream>() {
            Some(mpv) => Some(Engine::Mpv(mpv.clone())),
            None => Gst::of(media).map(Engine::Gst),
        }
    }

    pub fn mpv(&self) -> Option<&mpv::Stream> {
        if let Engine::Mpv(mpv) = self { Some(mpv) } else { None }
    }

    /// Voices keep their pitch at another speed. mpv does that by itself.
    pub fn keep_pitch(&self) {
        if let Engine::Gst(gst) = self {
            gst.keep_pitch();
        }
    }

    pub fn set_speed(&self, speed: f64) {
        match self {
            Engine::Mpv(mpv) => mpv.set("speed", &speed.to_string()),
            Engine::Gst(gst) => gst.0.set_property("rate", speed),
        }
    }

    /// The sound tracks, and the subtitles: those inside the film, and with mpv those beside it too.
    pub fn tracks(&self) -> (Vec<Track>, Vec<Track>) {
        match self {
            Engine::Mpv(mpv) => (mpv.tracks("audio"), mpv.tracks("sub")),
            Engine::Gst(gst) => gst.tracks(),
        }
    }

    pub fn set_sound(&self, index: i32) {
        match self {
            Engine::Mpv(mpv) => mpv.set("aid", &index.to_string()),
            Engine::Gst(gst) => gst.set_sound(index),
        }
    }

    pub fn set_words(&self, index: Option<i32>) {
        match self {
            Engine::Mpv(mpv) => mpv.set("sid", &index.map_or("no".into(), |i| i.to_string())),
            Engine::Gst(gst) => gst.set_words(index),
        }
    }

    /// The chosen part plays again and again. False when the player can't do that by itself.
    pub fn repeat(&self, part: Option<Part>) -> bool {
        let Engine::Mpv(mpv) = self else { return false };
        let at = |time: Option<i64>| time.map_or("no".into(), |t| format!("{:.6}", t as f64 / 1e6));
        mpv.set("ab-loop-a", &at(part.map(|p| p.from)));
        mpv.set("ab-loop-b", &at(part.map(|p| p.to)));
        true
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        self.mpv().map(|m| m.chapters()).unwrap_or_default()
    }

    /// While a slider is dragged only whole pictures of the film are shown, which is quick however long it is.
    pub fn glance(&self, to: i64) -> bool {
        let Engine::Mpv(mpv) = self else { return false };
        mpv.jump(to, false);
        true
    }
}

impl Gst {
    fn of(media: &gtk::MediaStream) -> Option<Self> {
        let player = glib::Type::from_name("GstPlay")?;
        let kind = media.type_();
        let size = |t: glib::Type| {
            let mut query = std::mem::MaybeUninit::<gobject_ffi::GTypeQuery>::zeroed();
            // SAFETY: fills in the struct it is given; all zero is a valid one.
            unsafe {
                gobject_ffi::g_type_query(t.into_glib(), query.as_mut_ptr());
                query.assume_init().instance_size as usize
            }
        };
        let word = std::mem::size_of::<usize>();
        // The fields that this kind of object has more than what it is derived from.
        let fields = (size(kind.parent()?).next_multiple_of(word)..size(kind)).step_by(word);
        let start = media.as_ptr() as usize;
        fields.filter_map(|at| peek(start + at)).find_map(|object| {
            // An object begins with the address of its class, and a class with its type.
            let class = peek(object)?;
            // SAFETY: the memory was just read; it is an object of exactly this type, and the media stream keeps it alive.
            (peek(class)? == player.into_glib()).then(|| Gst(unsafe { from_glib_none(object as *mut gobject_ffi::GObject) }))
        })
    }

    fn raw(&self) -> *mut c_void {
        self.0.as_ptr().cast()
    }

    /// When GStreamer has the part for that.
    fn keep_pitch(&self) {
        type Make = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut gobject_ffi::GObject;
        let Some(make) = symbol(c"libgstreamer-1.0.so.0", c"gst_element_factory_make") else { return };
        // SAFETY: the type is that of the function's declaration; it gives back an object without an owner, or NULL.
        let element: Option<glib::Object> = unsafe {
            let made = std::mem::transmute::<*mut c_void, Make>(make)(c"scaletempo".as_ptr(), std::ptr::null());
            if made.is_null() { None } else { Some(from_glib_none(made)) }
        };
        if let (Some(element), Some(pipeline)) = (element, self.0.property::<Option<glib::Object>>("pipeline"))
            && pipeline.find_property("audio-filter").is_some()
        {
            pipeline.set_property("audio-filter", &element);
        }
    }

    fn tracks(&self) -> (Vec<Track>, Vec<Track>) {
        let Some(lib) = &*LIBRARY else { return (vec![], vec![]) };
        // SAFETY: called with the kinds of object they are declared for. The lists and names belong to `info`, which is let go of last.
        unsafe {
            let info = (lib.media_info)(self.raw());
            if info.is_null() {
                return (vec![], vec![]);
            }
            let read = |list: *mut GList, language: unsafe extern "C" fn(*mut c_void) -> *const c_char| {
                let (mut out, mut at) = (vec![], list);
                while !at.is_null() && out.len() < 64 {
                    let stream = (*at).data;
                    let name = language(stream);
                    let name = (!name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned());
                    out.push(Track { index: (lib.index)(stream), language: name, title: None, chosen: out.is_empty() });
                    at = (*at).next;
                }
                out
            };
            let tracks = (read((lib.sounds)(info), lib.sound_language), read((lib.words)(info), lib.words_language));
            gobject_ffi::g_object_unref(info.cast());
            tracks
        }
    }

    fn set_sound(&self, index: i32) {
        if let Some(lib) = &*LIBRARY {
            // SAFETY: the object is a GstPlay, and an index it does not know changes nothing.
            unsafe { (lib.set_sound)(self.raw(), index) };
        }
    }

    fn set_words(&self, index: Option<i32>) {
        if let Some(lib) = &*LIBRARY {
            // SAFETY: as above.
            unsafe {
                if let Some(index) = index {
                    (lib.set_words)(self.raw(), index);
                }
                (lib.show_words)(self.raw(), index.is_some().into_glib());
            }
        }
    }
}
