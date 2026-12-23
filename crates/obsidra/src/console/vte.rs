//! The dozen functions of VTE, GNOME's terminal widget, that the terminal panel needs. The library is
//! looked for when the panel first opens, so Obsidra starts and runs where it is not installed.
//!
//! All of the unsafe code for it is here. The rules it relies on: the functions have the signatures of
//! vte/vteterminal.h (stable since VTE 0.70, checked against 0.84); `Terminal` is only ever made by
//! `vte_terminal_new`, so its widget is a VteTerminal; the library is never unloaded, since its types
//! stay registered with GObject; and GTK keeps all of this on one thread.

use adw::prelude::*;
use gtk::glib::translate::*;
use gtk::{gdk, glib, pango};
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

type Raw = *mut gtk::ffi::GtkWidget;
type Spawned = unsafe extern "C" fn(Raw, c_int, *mut glib::ffi::GError, *mut c_void);
type SpawnAsync = unsafe extern "C" fn(
    Raw,
    c_int,
    *const c_char,
    *const *const c_char,
    *const *const c_char,
    c_int,
    Option<unsafe extern "C" fn(*mut c_void)>,
    *mut c_void,
    Option<unsafe extern "C" fn(*mut c_void)>,
    c_int,
    *mut c_void,
    Option<Spawned>,
    *mut c_void,
);

struct Library {
    new: unsafe extern "C" fn() -> Raw,
    set_colors: unsafe extern "C" fn(Raw, *const gdk::ffi::GdkRGBA, *const gdk::ffi::GdkRGBA, *const gdk::ffi::GdkRGBA, usize),
    set_color_cursor: unsafe extern "C" fn(Raw, *const gdk::ffi::GdkRGBA),
    spawn_async: SpawnAsync,
    feed_child: unsafe extern "C" fn(Raw, *const c_char, isize),
    copy: unsafe extern "C" fn(Raw, c_int),
    paste: unsafe extern "C" fn(Raw),
    has_selection: unsafe extern "C" fn(Raw) -> glib::ffi::gboolean,
    get_pty: unsafe extern "C" fn(Raw) -> *mut c_void,
    pty_get_fd: unsafe extern "C" fn(*mut c_void) -> c_int,
    user_shell: unsafe extern "C" fn() -> *mut c_char,
}

/// None when the library, or a function in it, is missing.
fn load() -> Option<Library> {
    #[allow(unused_mut)]
    let mut name = c"libvte-2.91-gtk4.so.0".to_owned();
    #[cfg(debug_assertions)] // To see the panel as it is without VTE.
    if let Some(other) = std::env::var_os("OBSIDRA_VTE") {
        name = CString::new(other.as_bytes()).ok()?;
    }
    // SAFETY: a plain library load; its initialisers only register GTK types.
    let lib = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };
    if lib.is_null() {
        return None;
    }
    let find = |name: &CStr| {
        // SAFETY: `lib` is open and `name` ends in NUL.
        let at = unsafe { libc::dlsym(lib, name.as_ptr()) };
        (!at.is_null()).then_some(at)
    };
    #[allow(clippy::missing_transmute_annotations)] // The fields above spell the types out.
    // SAFETY: each symbol has the type of its field, as declared in VTE's headers.
    unsafe {
        use std::mem::transmute as typed;
        Some(Library {
            new: typed::<*mut c_void, _>(find(c"vte_terminal_new")?),
            set_colors: typed::<*mut c_void, _>(find(c"vte_terminal_set_colors")?),
            set_color_cursor: typed::<*mut c_void, _>(find(c"vte_terminal_set_color_cursor")?),
            spawn_async: typed::<*mut c_void, SpawnAsync>(find(c"vte_terminal_spawn_async")?),
            feed_child: typed::<*mut c_void, _>(find(c"vte_terminal_feed_child")?),
            copy: typed::<*mut c_void, _>(find(c"vte_terminal_copy_clipboard_format")?),
            paste: typed::<*mut c_void, _>(find(c"vte_terminal_paste_clipboard")?),
            has_selection: typed::<*mut c_void, _>(find(c"vte_terminal_get_has_selection")?),
            get_pty: typed::<*mut c_void, _>(find(c"vte_terminal_get_pty")?),
            pty_get_fd: typed::<*mut c_void, _>(find(c"vte_pty_get_fd")?),
            user_shell: typed::<*mut c_void, _>(find(c"vte_get_user_shell")?),
        })
    }
}

thread_local!(static LIBRARY: Option<&'static Library> = load().map(|l| &*Box::leak(Box::new(l))));

/// A VteTerminal. Clones are the same terminal.
#[derive(Clone)]
pub struct Terminal {
    pub widget: gtk::Widget,
    lib: &'static Library,
}

impl Terminal {
    /// None where VTE is not installed.
    pub fn new() -> Option<Self> {
        let lib = LIBRARY.with(|l| *l)?;
        // SAFETY: returns a new floating widget, which from_glib_none sinks.
        let widget: gtk::Widget = unsafe { from_glib_none((lib.new)()) };
        Some(Terminal { widget, lib })
    }

    fn raw(&self) -> Raw {
        self.widget.as_ptr()
    }

    pub fn set_font(&self, font: Option<&str>) {
        self.widget.set_property("font-desc", font.map(pango::FontDescription::from_string));
    }

    pub fn set_colors(&self, text: &gdk::RGBA, ground: &gdk::RGBA, palette: &[gdk::RGBA; 16], cursor: &gdk::RGBA) {
        // SAFETY: RGBA is a transparent wrapper of GdkRGBA, and VTE copies all of them before it returns.
        unsafe {
            (self.lib.set_colors)(self.raw(), text.to_glib_none().0, ground.to_glib_none().0, palette.as_ptr().cast(), palette.len());
            (self.lib.set_color_cursor)(self.raw(), cursor.to_glib_none().0);
        }
    }

    /// Starts `program` in `dir`; `done` gets its process id, or why it did not start.
    pub fn spawn(&self, program: &OsStr, dir: &Path, done: impl FnOnce(Result<i32, String>) + 'static) {
        type Done = Box<dyn FnOnce(Result<i32, String>)>;
        unsafe extern "C" fn spawned(_: Raw, pid: c_int, error: *mut glib::ffi::GError, data: *mut c_void) {
            // SAFETY: `data` is the box handed over below, and VTE calls this exactly once.
            let done = unsafe { Box::from_raw(data.cast::<Done>()) };
            // SAFETY: the error stays VTE's; from_glib_none copies it.
            let result = if error.is_null() { Ok(pid) } else { Err(unsafe { glib::Error::from_glib_none(error) }.message().to_owned()) };
            done(result);
        }
        let (Ok(program), Ok(dir)) = (CString::new(program.as_bytes()), CString::new(dir.as_os_str().as_bytes())) else { return };
        let argv = [program.as_ptr(), std::ptr::null()];
        let done: Box<Done> = Box::new(Box::new(done));
        // The environment is ours, to which VTE adds TERM and its own version; only the language is the desktop's again.
        let set: Option<Vec<CString>> = crate::lang::outside().map(|(name, value)| {
            let others = std::env::vars_os().filter(|v| v.0 != name).chain([(name.into(), value.into())]);
            others.filter_map(|(k, v)| CString::new([k.as_bytes(), b"=", v.as_bytes()].concat()).ok()).collect()
        });
        let mut set: Option<Vec<*const c_char>> = set.as_ref().map(|s| s.iter().map(|v| v.as_ptr()).chain([std::ptr::null()]).collect());
        let set = set.as_mut().map_or(std::ptr::null_mut(), |s| s.as_mut_ptr());
        // SAFETY: argv and the environment end in NULL and are copied before the call returns; no child setup is given.
        unsafe {
            (self.lib.spawn_async)(self.raw(), 0, dir.as_ptr(), argv.as_ptr(), set.cast(), 0, None, std::ptr::null_mut(), None, -1, std::ptr::null_mut(), Some(spawned), Box::into_raw(done).cast());
        }
    }

    /// Types into the terminal, as if from the keyboard.
    pub fn feed(&self, text: &[u8]) {
        // SAFETY: pointer and length belong together, and VTE copies the bytes.
        unsafe { (self.lib.feed_child)(self.raw(), text.as_ptr().cast(), text.len() as isize) }
    }

    pub fn copy(&self) {
        // SAFETY: 1 is VTE_FORMAT_TEXT.
        unsafe { (self.lib.copy)(self.raw(), 1) }
    }

    pub fn paste(&self) {
        // SAFETY: takes nothing but the terminal.
        unsafe { (self.lib.paste)(self.raw()) }
    }

    pub fn has_selection(&self) -> bool {
        // SAFETY: a plain getter.
        unsafe { (self.lib.has_selection)(self.raw()) != 0 }
    }

    /// The process group that has the keyboard, and whether it reads key by key, as a shell does at its prompt.
    pub fn foreground(&self) -> Option<(i32, bool)> {
        // SAFETY: the pty and its descriptor belong to the terminal, which is alive; `modes` is filled in on success.
        unsafe {
            let pty = (self.lib.get_pty)(self.raw());
            if pty.is_null() {
                return None;
            }
            let fd = (self.lib.pty_get_fd)(pty);
            let group = libc::tcgetpgrp(fd);
            let mut modes = std::mem::zeroed::<libc::termios>();
            (group > 0 && libc::tcgetattr(fd, &mut modes) == 0).then_some((group, modes.c_lflag & libc::ICANON == 0))
        }
    }

    /// The shell from the user's account, for when $SHELL says nothing.
    pub fn user_shell(&self) -> Option<std::ffi::OsString> {
        // SAFETY: returns a new string, or NULL.
        let shell: Option<glib::GString> = unsafe { from_glib_full((self.lib.user_shell)()) };
        shell.map(|s| s.as_str().into())
    }
}
