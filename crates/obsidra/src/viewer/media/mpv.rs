//! Films and sound through libmpv, where it is installed: it decodes on the graphics card without any plug-in, draws in the
//! size that is on the screen, and reads what GStreamer needs a dozen packages for. The library is found while the app
//! runs, so Obsidra neither needs it nor is built with it. To the rest of the app this is one more `gtk::MediaStream`.

use super::engine::{Chapter, Track};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const SECOND: f64 = 1_000_000.0;
/// How often the position is told while a film plays. The bar moves less than a pixel in that time.
const TELL: Duration = Duration::from_millis(100);

// ---- the library

const STRING: c_int = 1;

const END_FILE: c_int = 7;
const FILE_LOADED: c_int = 8;
const COMMAND_REPLY: c_int = 5;
const VIDEO_CHANGED: c_int = 17;
const RESTARTED: c_int = 21;
const PROPERTY: c_int = 22;
const FAILED: c_int = 4;

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    asked: u64,
    data: *mut c_void,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct GlStart {
    find: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    with: *mut c_void,
}

#[repr(C)]
struct Target {
    fbo: c_int,
    w: c_int,
    h: c_int,
    format: c_int,
}

type Handle = *mut c_void;
type Callback = unsafe extern "C" fn(*mut c_void);

struct Library {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    destroy: unsafe extern "C" fn(Handle),
    set_option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set: unsafe extern "C" fn(Handle, u64, *const c_char, c_int, *mut c_void) -> c_int,
    get: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    command: unsafe extern "C" fn(Handle, u64, *const *const c_char) -> c_int,
    observe: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    event: unsafe extern "C" fn(Handle, f64) -> *mut Event,
    on_event: unsafe extern "C" fn(Handle, Option<Callback>, *mut c_void),
    free: unsafe extern "C" fn(*mut c_void),
    error: unsafe extern "C" fn(c_int) -> *const c_char,
    draw_create: unsafe extern "C" fn(*mut *mut c_void, Handle, *mut Param) -> c_int,
    draw_on: unsafe extern "C" fn(*mut c_void, Option<Callback>, *mut c_void),
    draw_update: unsafe extern "C" fn(*mut c_void) -> u64,
    draw: unsafe extern "C" fn(*mut c_void, *mut Param) -> c_int,
    draw_free: unsafe extern "C" fn(*mut c_void),
}

static LIBRARY: LazyLock<Option<Library>> = LazyLock::new(|| {
    // The AppImage brings older libraries of the same names, and the two don't mix.
    if crate::bundle::image().is_some() || std::env::var_os("OBSIDRA_PLAYER").is_some_and(|p| p == "gstreamer") {
        return None;
    }
    // SAFETY: a library with that name is mpv's, whose functions have the shapes above since its version 2.0.
    unsafe {
        let lib = libc::dlopen(c"libmpv.so.2".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if lib.is_null() {
            return None;
        }
        let find = |name: &CStr| Some(libc::dlsym(lib, name.as_ptr())).filter(|f| !f.is_null());
        use std::mem::transmute as typed;
        #[allow(clippy::missing_transmute_annotations)] // The fields spell the types out.
        Some(Library {
            create: typed::<*mut c_void, _>(find(c"mpv_create")?),
            initialize: typed::<*mut c_void, _>(find(c"mpv_initialize")?),
            destroy: typed::<*mut c_void, _>(find(c"mpv_terminate_destroy")?),
            set_option: typed::<*mut c_void, _>(find(c"mpv_set_option_string")?),
            set: typed::<*mut c_void, _>(find(c"mpv_set_property_async")?),
            get: typed::<*mut c_void, _>(find(c"mpv_get_property_string")?),
            command: typed::<*mut c_void, _>(find(c"mpv_command_async")?),
            observe: typed::<*mut c_void, _>(find(c"mpv_observe_property")?),
            event: typed::<*mut c_void, _>(find(c"mpv_wait_event")?),
            on_event: typed::<*mut c_void, _>(find(c"mpv_set_wakeup_callback")?),
            free: typed::<*mut c_void, _>(find(c"mpv_free")?),
            error: typed::<*mut c_void, _>(find(c"mpv_error_string")?),
            draw_create: typed::<*mut c_void, _>(find(c"mpv_render_context_create")?),
            draw_on: typed::<*mut c_void, _>(find(c"mpv_render_context_set_update_callback")?),
            draw_update: typed::<*mut c_void, _>(find(c"mpv_render_context_update")?),
            draw: typed::<*mut c_void, _>(find(c"mpv_render_context_render")?),
            draw_free: typed::<*mut c_void, _>(find(c"mpv_render_context_free")?),
        })
    }
});

/// Whether films play through this. Loads a hundred libraries the first time, so that belongs on another thread.
pub fn is_here() -> bool {
    LIBRARY.is_some()
}

// ---- drawing

const TEXTURE_2D: u32 = 0x0DE1;
const FRAMEBUFFER: u32 = 0x8D40;
const RGBA8: c_int = 0x8058;

struct Functions {
    gen_textures: unsafe extern "C" fn(c_int, *mut u32),
    bind_texture: unsafe extern "C" fn(u32, u32),
    tex_image: unsafe extern "C" fn(u32, c_int, c_int, c_int, c_int, c_int, u32, u32, *const c_void),
    tex_parameter: unsafe extern "C" fn(u32, u32, c_int),
    delete_textures: unsafe extern "C" fn(c_int, *const u32),
    gen_framebuffers: unsafe extern "C" fn(c_int, *mut u32),
    bind_framebuffer: unsafe extern "C" fn(u32, u32),
    framebuffer_texture: unsafe extern "C" fn(u32, u32, u32, u32, c_int),
    framebuffer_status: unsafe extern "C" fn(u32) -> u32,
    delete_framebuffers: unsafe extern "C" fn(c_int, *const u32),
    fence: unsafe extern "C" fn(u32, u32) -> *const c_void,
    delete_sync: unsafe extern "C" fn(*const c_void),
    flush: unsafe extern "C" fn(),
}

type Find = unsafe extern "C" fn(*const c_char) -> *mut c_void;

/// One for all films, made with the first: everything here happens on the interface thread.
struct Painter {
    context: gdk::GLContext,
    find: Find,
    gl: Functions,
    /// What GTK is done with. For all films, because it keeps the last picture of one a little longer than the film lives.
    back: Back,
}

unsafe extern "C" fn find_function(with: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: `with` is the function that `Painter::new` gives to mpv.
    unsafe { std::mem::transmute::<*mut c_void, Find>(with)(name) }
}

impl Painter {
    fn new() -> Option<Self> {
        let context = gdk::Display::default()?.create_gl_context().ok()?;
        context.realize().ok()?;
        context.make_current();
        let (library, name) = if context.type_().name().contains("GLX") { (c"libGL.so.1", c"glXGetProcAddressARB") } else { (c"libEGL.so.1", c"eglGetProcAddress") };
        // SAFETY: GTK has loaded the library to make the context, both functions have the shape of `Find`, and the names
        // below are those of OpenGL 3.2 and OpenGL ES 3.0, one of which every context of GTK is.
        unsafe {
            let find = libc::dlsym(libc::dlopen(library.as_ptr(), libc::RTLD_NOW), name.as_ptr());
            if find.is_null() {
                return None;
            }
            let find = std::mem::transmute::<*mut c_void, Find>(find);
            let of = |name: &CStr| Some(find(name.as_ptr())).filter(|f| !f.is_null());
            use std::mem::transmute as typed;
            #[allow(clippy::missing_transmute_annotations)]
            let gl = Functions {
                gen_textures: typed::<*mut c_void, _>(of(c"glGenTextures")?),
                bind_texture: typed::<*mut c_void, _>(of(c"glBindTexture")?),
                tex_image: typed::<*mut c_void, _>(of(c"glTexImage2D")?),
                tex_parameter: typed::<*mut c_void, _>(of(c"glTexParameteri")?),
                delete_textures: typed::<*mut c_void, _>(of(c"glDeleteTextures")?),
                gen_framebuffers: typed::<*mut c_void, _>(of(c"glGenFramebuffers")?),
                bind_framebuffer: typed::<*mut c_void, _>(of(c"glBindFramebuffer")?),
                framebuffer_texture: typed::<*mut c_void, _>(of(c"glFramebufferTexture2D")?),
                framebuffer_status: typed::<*mut c_void, _>(of(c"glCheckFramebufferStatus")?),
                delete_framebuffers: typed::<*mut c_void, _>(of(c"glDeleteFramebuffers")?),
                fence: typed::<*mut c_void, _>(of(c"glFenceSync")?),
                delete_sync: typed::<*mut c_void, _>(of(c"glDeleteSync")?),
                flush: typed::<*mut c_void, _>(of(c"glFlush")?),
            };
            Some(Painter { context, find, gl, back: Back::default() })
        }
    }

    fn get() -> Option<Rc<Self>> {
        thread_local! {
            static ONE: OnceCell<Option<Rc<Painter>>> = const { OnceCell::new() };
        }
        ONE.with(|one| one.get_or_init(|| Self::new().map(Rc::new)).clone())
    }

    fn canvas(&self, w: i32, h: i32) -> Option<Canvas> {
        let mut canvas = Canvas { texture: 0, fbo: 0, w, h };
        // SAFETY: our context is current, and the texture is described completely.
        unsafe {
            let gl = &self.gl;
            (gl.gen_textures)(1, &mut canvas.texture);
            (gl.bind_texture)(TEXTURE_2D, canvas.texture);
            // RGBA, bytes, no pixels yet.
            (gl.tex_image)(TEXTURE_2D, 0, RGBA8, w, h, 0, 0x1908, 0x1401, null());
            // Linear when smaller and larger, clamped to the edge.
            for (name, value) in [(0x2801, 0x2601), (0x2800, 0x2601), (0x2802, 0x812F), (0x2803, 0x812F)] {
                (gl.tex_parameter)(TEXTURE_2D, name, value);
            }
            (gl.bind_texture)(TEXTURE_2D, 0);
            (gl.gen_framebuffers)(1, &mut canvas.fbo);
            (gl.bind_framebuffer)(FRAMEBUFFER, canvas.fbo);
            (gl.framebuffer_texture)(FRAMEBUFFER, 0x8CE0, TEXTURE_2D, canvas.texture, 0);
            let whole = (gl.framebuffer_status)(FRAMEBUFFER) == 0x8CD5;
            (gl.bind_framebuffer)(FRAMEBUFFER, 0);
            if !whole {
                self.drop_canvas(canvas);
                return None;
            }
        }
        Some(canvas)
    }

    /// Lets go of the fences of the pictures that came back, and says which can be drawn into again. The context has to be
    /// current.
    fn sweep(&self) -> Vec<Canvas> {
        let back = std::mem::take(&mut *self.back.lock().unwrap_or_else(|e| e.into_inner()));
        // SAFETY: each fence was made by `Stream::draw` and is let go of once.
        back.into_iter().inspect(|(_, fence)| unsafe { (self.gl.delete_sync)(*fence as *const c_void) }).map(|(c, _)| c).collect()
    }

    /// The context has to be current.
    fn drop_canvas(&self, canvas: Canvas) {
        // SAFETY: both were made by `canvas` and nobody uses them any more.
        unsafe {
            (self.gl.delete_framebuffers)(1, &canvas.fbo);
            (self.gl.delete_textures)(1, &canvas.texture);
        }
    }
}

/// A picture on the graphics card that mpv draws into and GTK shows. A few of them take turns.
struct Canvas {
    texture: u32,
    fbo: u32,
    w: i32,
    h: i32,
}

/// What GTK is done with, and the fence of it as an address. It says so from whatever thread it likes.
type Back = Arc<Mutex<Vec<(Canvas, usize)>>>;

// ---- the stream

/// What mpv's threads ring to be heard on ours.
struct Bell {
    stream: glib::SendWeakRef<Stream>,
    events: AtomicBool,
    frame: AtomicBool,
}

impl Bell {
    fn ring(&self, which: fn(&Bell) -> &AtomicBool, answer: fn(&Stream)) {
        if which(self).swap(true, Ordering::AcqRel) {
            return;
        }
        // Never at once, even on our own thread: mpv must not be called from within its call.
        let stream = self.stream.clone();
        glib::idle_add_full(glib::Priority::DEFAULT, move || {
            if let Some(stream) = stream.upgrade() {
                if let Some(bell) = stream.imp().bell.get() {
                    which(bell).store(false, Ordering::Release);
                }
                answer(&stream);
            }
            glib::ControlFlow::Break
        });
    }
}

unsafe extern "C" fn on_event(bell: *mut c_void) {
    // SAFETY: the bell outlives the player, see `dispose`.
    unsafe { &*bell.cast::<Bell>() }.ring(|b| &b.events, Stream::hear);
}

unsafe extern "C" fn on_frame(bell: *mut c_void) {
    // SAFETY: as above.
    unsafe { &*bell.cast::<Bell>() }.ring(|b| &b.frame, Stream::next);
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Stream {
        pub(super) mpv: Cell<Option<Handle>>,
        pub(super) drawing: Cell<Option<*mut c_void>>,
        pub(super) bell: OnceCell<Arc<Bell>>,
        pub(super) idle: RefCell<Vec<Canvas>>,
        pub(super) image: RefCell<Option<gdk::Texture>>,
        /// The small picture of the film, until its first one is there.
        pub(super) poster: RefCell<Option<gdk::Texture>>,
        /// The size the film wants to be shown in, and the one it is shown in, in pixels of the screen.
        pub(super) size: Cell<(i32, i32)>,
        pub(super) shown: Cell<(i32, i32)>,
        pub(super) surface: glib::WeakRef<gdk::Surface>,
        pub(super) again: Cell<bool>,
        /// How often its size was asked for.
        pub(super) measured: Cell<u32>,
        /// Whether mpv has had a picture. What it draws before that is black.
        pub(super) begun: Cell<bool>,
        pub(super) told: Cell<Option<Instant>>,
        pub(super) over: Cell<bool>,
        pub(super) tracks: RefCell<Vec<serde_json::Value>>,
        pub(super) chapters: RefCell<Vec<Chapter>>,
        pub(super) heard: RefCell<Option<Box<dyn Fn()>>>,
        /// Who waits for the answer to a command, by its number.
        pub(super) asked: RefCell<HashMap<u64, async_channel::Sender<bool>>>,
        pub(super) count: Cell<u64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Stream {
        const NAME: &'static str = "ObsidraMpv";
        type Type = super::Stream;
        type ParentType = gtk::MediaStream;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for Stream {
        fn dispose(&self) {
            self.image.take();
            self.obj().command(0, &["stop"]);
            let Some(mpv) = self.mpv.take().map(|m| m as usize) else { return };
            let (drawing, bell, idle) = (self.drawing.take().map(|d| d as usize), self.bell.get().cloned(), self.idle.take());
            // mpv lets go of its last picture and of the sound device in its own time, up to a fifth of a second.
            let over = std::thread::Builder::new().name("film over".into());
            _ = over.spawn(move || {
                let says = |name: &str| read(mpv as Handle, name).is_some_and(|s| s == "yes");
                let since = Instant::now();
                while (!says("idle-active") || says("vo-configured")) && since.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                // The rest has to happen where the pictures were made.
                glib::idle_add_once(move || {
                    let (Some(lib), painter) = (&*LIBRARY, Painter::get()) else { return };
                    if let Some(painter) = &painter {
                        painter.context.make_current();
                    }
                    if let Some(drawing) = drawing {
                        // SAFETY: it is let go of once, before the player, and with the context it was made in.
                        unsafe { (lib.draw_free)(drawing as *mut c_void) };
                    }
                    if let Some(painter) = painter {
                        idle.into_iter().chain(painter.sweep()).for_each(|c| painter.drop_canvas(c));
                    }
                    _ = std::thread::Builder::new().name("film over".into()).spawn(move || {
                        // SAFETY: nobody else has this address any more. The bell goes after the last who may ring it.
                        unsafe { (lib.destroy)(mpv as Handle) };
                        drop(bell);
                        // Decoders fill many small places of the memory, which stay with the program otherwise.
                        // SAFETY: may be called at any time.
                        #[cfg(target_env = "gnu")]
                        unsafe { libc::malloc_trim(0) };
                    });
                });
            });
        }
    }

    impl MediaStreamImpl for Stream {
        fn play(&self) -> bool {
            let me = self.obj();
            if self.over.replace(false) {
                me.command(0, &["seek", "0", "absolute"]);
            }
            me.set("pause", "no");
            true
        }

        fn pause(&self) {
            self.obj().set("pause", "yes");
        }

        fn seek(&self, to: i64) {
            self.obj().jump(to, true);
        }

        fn update_audio(&self, muted: bool, volume: f64) {
            // mpv takes the third power itself.
            self.obj().set("volume", &format!("{:.2}", volume.max(0.0).cbrt() * 100.0));
            self.obj().set("mute", if muted { "yes" } else { "no" });
        }

        fn realize(&self, surface: gdk::Surface) {
            self.surface.set(Some(&surface));
        }

        fn unrealize(&self, _: gdk::Surface) {
            self.surface.set(None);
        }
    }

    impl PaintableImpl for Stream {
        fn intrinsic_width(&self) -> i32 {
            self.size.get().0
        }

        fn intrinsic_height(&self) -> i32 {
            self.size.get().1
        }

        fn intrinsic_aspect_ratio(&self) -> f64 {
            let (w, h) = self.size.get();
            if h > 0 { f64::from(w) / f64::from(h) } else { 0.0 }
        }

        fn current_image(&self) -> gdk::Paintable {
            self.image.borrow().clone().map_or_else(|| gdk::Paintable::new_empty(0, 0), |i| i.upcast())
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            let scale = self.surface.upgrade().map_or(1.0, |s| s.scale());
            let wanted = ((width * scale).round() as i32, (height * scale).round() as i32);
            if wanted != self.shown.get() && wanted.0 > 0 && wanted.1 > 0 {
                self.shown.set(wanted);
                self.obj().draw_again();
            }
            if let Some(image) = &*self.image.borrow() {
                image.snapshot(snapshot, width, height);
            } else if let Some(poster) = &*self.poster.borrow() {
                let (w, h) = (f64::from(poster.width()), f64::from(poster.height()));
                let by = (width / w).min(height / h);
                let (w, h) = (w * by, h * by);
                snapshot.save();
                snapshot.translate(&graphene::Point::new(((width - w) / 2.0) as f32, ((height - h) / 2.0) as f32));
                poster.snapshot(snapshot, w, h);
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct Stream(ObjectSubclass<imp::Stream>) @extends gtk::MediaStream, @implements gdk::Paintable;
}

/// `mpv` has to be a player that lives on until this is back. Any thread may ask.
fn read(mpv: Handle, name: &str) -> Option<String> {
    let lib = LIBRARY.as_ref()?;
    let name = CString::new(name).ok()?;
    // SAFETY: the answer is a string of mpv's or NULL, and is given back.
    unsafe {
        let said = (lib.get)(mpv, name.as_ptr());
        if said.is_null() {
            return None;
        }
        let text = CStr::from_ptr(said).to_string_lossy().into_owned();
        (lib.free)(said.cast());
        Some(text)
    }
}

impl Stream {
    /// `from` is where it begins. None when this system can't: then GStreamer plays it.
    pub fn open(path: &Path, from: i64) -> Option<Self> {
        let (lib, painter) = (LIBRARY.as_ref()?, Painter::get()?);
        // mpv refuses to start when numbers are written with a comma. Only C's own functions look at it, not Rust's or Pango's.
        // SAFETY: the name ends in NUL. GTK set the others when it started and nothing reads them at this moment.
        unsafe { libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr()) };
        let stream: Stream = glib::Object::new();
        let imp = stream.imp();
        // SAFETY: called in the order of the documentation, with strings that end in NUL and live long enough.
        unsafe {
            let mpv = (lib.create)();
            if mpv.is_null() {
                return None;
            }
            imp.mpv.set(Some(mpv));
            for (name, value) in OPTIONS {
                // One that this version does not know is no reason to stop.
                (lib.set_option)(mpv, name.as_ptr(), value.as_ptr());
            }
            if !has_card() || crate::settings::get().films_without_card {
                (lib.set_option)(mpv, c"hwdec".as_ptr(), c"no".as_ptr());
            }
            // Straight to where it was left, without the first picture on the way.
            if let (true, Ok(from)) = (from > 0, CString::new(format!("{:.3}", from as f64 / SECOND))) {
                (lib.set_option)(mpv, c"start".as_ptr(), from.as_ptr());
            }
            if (lib.initialize)(mpv) < 0 {
                return None;
            }
            let weak: glib::SendWeakRef<Stream> = stream.downgrade().into();
            let bell = Arc::new(Bell { stream: weak, events: AtomicBool::new(false), frame: AtomicBool::new(false) });
            let ring = Arc::as_ptr(&bell).cast_mut().cast::<c_void>();
            _ = imp.bell.set(bell);

            painter.context.make_current();
            let mut start = GlStart { find: find_function, with: painter.find as *mut c_void };
            let display = display_of(&gdk::Display::default()?);
            let mut params = [
                Param { kind: 1, data: c"opengl".as_ptr().cast_mut().cast() },
                Param { kind: 2, data: (&raw mut start).cast() },
                Param { kind: display.0, data: display.1 },
                Param { kind: 0, data: null_mut() },
            ];
            let mut drawing = null_mut();
            if (lib.draw_create)(&mut drawing, mpv, params.as_mut_ptr()) < 0 {
                return None;
            }
            imp.drawing.set(Some(drawing));
            (lib.draw_on)(drawing, Some(on_frame), ring);
            (lib.on_event)(mpv, Some(on_event), ring);
            for name in [c"time-pos", c"eof-reached", c"track-list", c"chapter-list"] {
                (lib.observe)(mpv, 0, name.as_ptr(), STRING);
            }
        }
        stream.connect_loop_notify(|s| s.set("loop-file", if s.is_loop() { "inf" } else { "no" }));
        stream.load(path);
        Some(stream)
    }

    fn load(&self, path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        // A relative name could look like an address or an option.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
        if let Ok(path) = CString::new(path.as_os_str().as_bytes()) {
            self.command_raw(0, &[c"loadfile", &path]);
        }
    }

    // ---- talking to mpv: nothing here waits for it

    fn command_raw(&self, ask: u64, words: &[&CStr]) {
        let (Some(lib), Some(mpv)) = (&*LIBRARY, self.imp().mpv.get()) else { return };
        let words: Vec<*const c_char> = words.iter().map(|w| w.as_ptr()).chain([null()]).collect();
        // SAFETY: a list of strings that ends in NULL, which mpv copies before it answers.
        unsafe { (lib.command)(mpv, ask, words.as_ptr()) };
    }

    pub fn command(&self, ask: u64, words: &[&str]) {
        let Ok(words) = words.iter().map(|w| CString::new(*w)).collect::<Result<Vec<_>, _>>() else { return };
        self.command_raw(ask, &words.iter().map(CString::as_c_str).collect::<Vec<_>>());
    }

    pub fn set(&self, name: &str, value: &str) {
        let (Some(lib), Some(mpv)) = (&*LIBRARY, self.imp().mpv.get()) else { return };
        let (Ok(name), Ok(value)) = (CString::new(name), CString::new(value)) else { return };
        let mut value = value.as_ptr();
        // SAFETY: for this format the value is the address of a string's address. mpv copies it.
        unsafe { (lib.set)(mpv, 0, name.as_ptr(), STRING, (&raw mut value).cast()) };
    }

    /// Runs a command and says whether it worked, once it is done.
    pub async fn order(&self, words: &[&str]) -> bool {
        let imp = self.imp();
        let ask = imp.count.get().max(SEEK) + 1;
        imp.count.set(ask);
        let (tell, told) = async_channel::bounded(1);
        imp.asked.borrow_mut().insert(ask, tell);
        self.command(ask, words);
        told.recv().await.unwrap_or(false)
    }

    /// What mpv says about all of these. It answers when it has time: not while it opens a film or the loudspeakers,
    /// which can take a third of a second. So nothing on this thread may wait for it.
    pub async fn ask(&self, names: &'static [&'static str]) -> Vec<Option<String>> {
        // Holds on to the player until the answers are there.
        let me = self.clone();
        let Some(mpv) = self.imp().mpv.get().map(|m| m as usize) else { return vec![None; names.len()] };
        let said = gio::spawn_blocking(move || names.iter().map(|name| read(mpv as Handle, name)).collect()).await;
        drop(me);
        said.unwrap_or_else(|_| vec![None; names.len()])
    }

    // ---- listening to it

    fn hear(&self) {
        let (Some(lib), imp) = (&*LIBRARY, self.imp()) else { return };
        while let Some(mpv) = imp.mpv.get() {
            // SAFETY: only this thread asks, and the event is read before the next question makes it invalid.
            let event = unsafe { &*(lib.event)(mpv, 0.0) };
            match event.id {
                0 => break,
                FILE_LOADED => self.loaded(),
                VIDEO_CHANGED => self.measure(),
                RESTARTED if self.is_seeking() => {
                    self.seek_success();
                    imp.told.set(None);
                }
                COMMAND_REPLY if event.asked == SEEK => if event.error < 0 && self.is_seeking() {
                    self.seek_failed();
                },
                COMMAND_REPLY => if let Some(tell) = imp.asked.borrow_mut().remove(&event.asked) {
                    _ = tell.try_send(event.error >= 0);
                },
                END_FILE => {
                    // SAFETY: the data of this event begins with why it ended, and the number of the error.
                    let [why, error] = unsafe { *event.data.cast::<[c_int; 2]>() };
                    if why == FAILED {
                        // SAFETY: a constant text for any number.
                        let text = unsafe { CStr::from_ptr((lib.error)(error)) }.to_string_lossy();
                        self.set_error(glib::Error::new(gio::IOErrorEnum::Failed, &text));
                    }
                }
                PROPERTY => {
                    // SAFETY: the data of this event is a property, whose value is a string's address when its format says so.
                    let (name, value) = unsafe {
                        let property = &*event.data.cast::<Property>();
                        let value = (property.format == STRING).then(|| CStr::from_ptr(*property.data.cast::<*const c_char>()).to_string_lossy());
                        (CStr::from_ptr(property.name), value)
                    };
                    self.changed(name.to_bytes(), value.as_deref());
                }
                _ => {}
            }
        }
    }

    fn changed(&self, name: &[u8], value: Option<&str>) {
        let imp = self.imp();
        match (name, value) {
            (b"time-pos", Some(at)) => if self.is_prepared() && (!self.is_playing() || imp.told.get().is_none_or(|t| t.elapsed() >= TELL)) {
                imp.told.set(Some(Instant::now()));
                self.update((at.parse().unwrap_or(0.0) * SECOND) as i64);
            },
            (b"eof-reached", Some("yes")) => if !self.is_loop() && self.is_prepared() {
                imp.over.set(true);
                self.stream_ended();
            },
            (b"eof-reached", _) => imp.over.set(false),
            (b"track-list", Some(list)) => {
                imp.tracks.replace(serde_json::from_str(list).unwrap_or_default());
                self.tell();
            }
            (b"chapter-list", Some(list)) => {
                let list: Vec<serde_json::Value> = serde_json::from_str(list).unwrap_or_default();
                imp.chapters.replace(list.iter().filter_map(|c| Some(Chapter { at: (c["time"].as_f64()? * SECOND) as i64, title: c["title"].as_str().unwrap_or_default().to_owned() })).collect());
                self.tell();
            }
            _ => {}
        }
    }

    /// Shows `poster` until the film's first picture is there.
    pub fn wait_with(&self, poster: gdk::Texture) {
        if self.imp().image.borrow().is_none() {
            self.imp().poster.replace(Some(poster));
            self.invalidate_contents();
        }
    }

    /// Calls `f` when tracks, chapters or the size have changed.
    pub fn on_news(&self, f: impl Fn() + 'static) {
        self.imp().heard.replace(Some(Box::new(f)));
    }

    fn tell(&self) {
        if let Some(f) = &*self.imp().heard.borrow() {
            f();
        }
    }

    fn loaded(&self) {
        let me = self.clone();
        glib::spawn_future_local(async move {
            let said = me.ask(&["track-list", "duration", "seekable"]).await;
            let [list, long, seekable] = &said[..] else { return };
            if me.is_prepared() || me.error().is_some() {
                return;
            }
            // The list comes as news of its own as well, which may still be on its way.
            if let Some(list) = list.as_ref().and_then(|l| serde_json::from_str(l).ok()) {
                me.imp().tracks.replace(list);
            }
            let has = |kind: &str| me.imp().tracks.borrow().iter().any(|t| t["type"] == kind && t["albumart"] != true);
            let (sound, film) = (has("audio"), has("video"));
            let long = long.as_ref().and_then(|d| d.parse::<f64>().ok()).unwrap_or(0.0);
            me.stream_prepared(sound, film, seekable.as_deref() == Some("yes"), (long * SECOND) as i64);
        });
    }

    fn measure(&self) {
        let me = self.clone();
        let turn = self.imp().measured.get().wrapping_add(1);
        self.imp().measured.set(turn);
        glib::spawn_future_local(async move {
            let said = me.ask(&["video-params/rotate", "dwidth", "dheight"]).await;
            let side = |at: usize| said[at].as_ref().and_then(|n| n.parse::<i32>().ok()).unwrap_or(0);
            // Films of phones lie on their side and say so. mpv turns them, but tells the size from before.
            let size = if side(0) % 180 == 90 { (side(2), side(1)) } else { (side(1), side(2)) };
            let imp = me.imp();
            if imp.measured.get() == turn && size.0 > 0 && size.1 > 0 && imp.size.replace(size) != size {
                me.invalidate_size();
                me.tell();
                // The first picture may have come before its size.
                if imp.image.borrow().is_none() {
                    me.draw_again();
                }
            }
        });
    }

    // ---- drawing it

    /// mpv has something for us to draw, most often the next picture.
    fn next(&self) {
        let (Some(lib), Some(drawing)) = (&*LIBRARY, self.imp().drawing.get()) else { return };
        // SAFETY: the address is valid until `dispose`.
        if unsafe { (lib.draw_update)(drawing) } & 1 != 0 {
            self.imp().begun.set(true);
            self.draw();
        }
    }

    /// The same picture in another size, once GTK has finished the one it draws now.
    fn draw_again(&self) {
        if !self.imp().again.replace(true) {
            glib::idle_add_local_full(glib::Priority::DEFAULT, glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] glib::ControlFlow::Break, move || {
                if me.imp().again.replace(false) {
                    me.draw();
                }
                glib::ControlFlow::Break
            }));
        }
    }

    fn draw(&self) {
        let imp = self.imp();
        let (Some(lib), Some(drawing), Some(painter)) = (&*LIBRARY, imp.drawing.get(), Painter::get()) else { return };
        let (w, h) = Some(imp.shown.get()).filter(|s| s.0 > 0).unwrap_or(imp.size.get());
        if w <= 0 || h <= 0 || !imp.begun.get() {
            return;
        }
        painter.context.make_current();
        let mut idle = imp.idle.borrow_mut();
        idle.extend(painter.sweep());
        let (fits, old): (Vec<_>, Vec<_>) = idle.drain(..).partition(|c| (c.w, c.h) == (w, h));
        *idle = fits;
        old.into_iter().for_each(|c| painter.drop_canvas(c));
        let Some(canvas) = idle.pop().or_else(|| painter.canvas(w, h)) else { return };
        let mut target = Target { fbo: canvas.fbo as c_int, w, h, format: RGBA8 };
        // Not flipped: GTK reads a texture from the top. And without waiting: it is shown with the next frame of the window.
        let (mut flip, mut wait) = (0 as c_int, 0 as c_int);
        let mut params = [
            Param { kind: 3, data: (&raw mut target).cast() },
            Param { kind: 4, data: (&raw mut flip).cast() },
            Param { kind: 12, data: (&raw mut wait).cast() },
            Param { kind: 0, data: null_mut() },
        ];
        let back = Arc::clone(&painter.back);
        // SAFETY: the context is current and the parameters are of the kinds their numbers stand for. The texture stays
        // untouched until GTK gives it back.
        let image = unsafe {
            (lib.draw)(drawing, params.as_mut_ptr());
            // Signalled when the graphics card is done with everything until here.
            let fence = (painter.gl.fence)(0x9117, 0);
            (painter.gl.flush)();
            let made = gdk::GLTexture::builder().set_context(Some(&painter.context)).set_id(canvas.texture).set_width(w).set_height(h).set_format(gdk::MemoryFormat::R8g8b8x8).set_sync(Some(fence.cast()));
            let fence = fence as usize;
            made.build_with_release_func(move || back.lock().unwrap_or_else(|e| e.into_inner()).push((canvas, fence)))
        };
        drop(idle);
        imp.image.replace(Some(image));
        imp.poster.take();
        self.invalidate_contents();
    }

    // ---- what a player can ask for

    pub fn jump(&self, to: i64, exact: bool) {
        self.command(SEEK, &["seek", &format!("{:.6}", to as f64 / SECOND), if exact { "absolute+exact" } else { "absolute+keyframes" }]);
    }

    pub fn turn(&self, degrees: i32) {
        self.set("video-rotate", &degrees.to_string());
        self.measure();
    }

    pub fn tracks(&self, kind: &str) -> Vec<Track> {
        let word = |t: &serde_json::Value, name: &str| t[name].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let list = self.imp().tracks.borrow();
        list.iter().filter(|t| t["type"] == kind && t["albumart"] != true).filter_map(|t| {
            let index = t["id"].as_i64()? as i32;
            Some(Track { index, language: word(t, "lang"), title: word(t, "title"), chosen: t["selected"] == true })
        }).collect()
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        self.imp().chapters.borrow().clone()
    }
}

/// The number that comes back with the answer to a jump.
const SEEK: u64 = 1;

/// How mpv is set up. It reads no settings of its own here, and runs no scripts.
const OPTIONS: &[(&CStr, &CStr)] = &[
    (c"config", c"no"),
    (c"load-scripts", c"no"),
    (c"ytdl", c"no"),
    // A file that calls itself a film can be a list of addresses. Looking at it must tell nobody.
    (c"access-references", c"no"),
    (c"terminal", c"no"),
    (c"vo", c"libmpv"),
    (c"hwdec", c"auto-safe"),
    (c"pause", c"yes"),
    // The last picture stays, and playing on from there works.
    (c"keep-open", c"yes"),
    (c"keep-open-pause", c"no"),
    (c"osd-level", c"0"),
    (c"input-default-bindings", c"no"),
    (c"input-vo-keyboard", c"no"),
    (c"audio-client-name", c"Obsidra"),
    // Without loudspeakers a film is still worth seeing.
    (c"audio-fallback-to-null", c"yes"),
    // Covers are shown by ourselves.
    (c"audio-display", c"no"),
    // Subtitles beside the film, with whatever stands behind its name.
    (c"sub-auto", c"fuzzy"),
    (c"volume-max", c"100"),
    // One plain step from the decoded picture to the screen. mpv's finer ways of scaling keep a small graphics card busy
    // to nine tenths, and then it misses frames.
    (c"scale", c"bilinear"),
    (c"cscale", c"bilinear"),
    (c"dscale", c"bilinear"),
    (c"correct-downscaling", c"no"),
    (c"linear-downscaling", c"no"),
    (c"sigmoid-upscaling", c"no"),
    (c"dither-depth", c"no"),
    (c"hdr-compute-peak", c"no"),
    // Drawn for the next frame of the window and not before.
    (c"video-timing-offset", c"0"),
    (c"screenshot-format", c"png"),
    (c"screenshot-high-bit-depth", c"no"),
    // Size matters less than being done at once.
    (c"screenshot-png-compression", c"3"),
];

/// Without a graphics card, as in most virtual machines, asking its library for one ends the program.
pub fn has_card() -> bool {
    static CARD: LazyLock<bool> = LazyLock::new(|| std::fs::read_dir("/dev/dri").is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.file_name().as_encoded_bytes().starts_with(b"render")))));
    *CARD
}

/// The connection to the desktop, through which the graphics card hands over decoded pictures without copying them.
fn display_of(display: &gdk::Display) -> (c_int, *mut c_void) {
    let (kind, name) = match display.type_().name() {
        _ if !has_card() => return (0, null_mut()),
        "GdkWaylandDisplay" => (9, c"gdk_wayland_display_get_wl_display"),
        "GdkX11Display" => (8, c"gdk_x11_display_get_xdisplay"),
        _ => return (0, null_mut()),
    };
    // SAFETY: a function of GTK, which is loaded, with the kind of display it is for.
    unsafe {
        let get = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
        if get.is_null() { (0, null_mut()) } else { (kind, std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> *mut c_void>(get)(display.as_ptr().cast())) }
    }
}
