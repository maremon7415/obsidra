//! Puts a window over one of another program, named as the portal does: "wayland:HANDLE" or "x11:NUMBER".
//!
//! GTK has functions for this only in the parts for each display server. They are looked up by name, so neither part
//! has to be there. All of the unsafe code for it is here; it relies on the signatures in gdk/wayland/gdkwaylandtoplevel.h,
//! gdk/x11/gdkx11surface.h and X11/Xutil.h, and on GTK never being unloaded.

use gtk::gdk::prelude::*;
use gtk::glib::translate::*;
use gtk::{gdk, glib, prelude::*};
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};

fn find(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: a search through what is loaded, by a name that ends in NUL.
    let at = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!at.is_null()).then_some(at)
}

/// The window has its surface but is not shown yet. Without a parent it is a window like any other.
pub fn attach(window: &impl IsA<gtk::Native>, parent: &str) {
    let Some(surface) = window.surface() else { return };
    let done = match parent.split_once(':') {
        Some(("wayland", handle)) if surface.type_().name() == "GdkWaylandToplevel" => over_wayland(&surface, handle),
        Some(("x11", id)) if surface.type_().name() == "GdkX11Toplevel" => over_x11(&surface, id),
        _ => None,
    };
    if done.is_none() && !parent.is_empty() {
        eprintln!("obsidra: the window can't be placed over {parent:?}");
    }
}

fn over_wayland(surface: &gdk::Surface, handle: &str) -> Option<()> {
    type Set = unsafe extern "C" fn(*mut gdk::ffi::GdkSurface, *const c_char) -> glib::ffi::gboolean;
    let handle = CString::new(handle).ok()?;
    let set = find(c"gdk_wayland_toplevel_set_transient_for_exported")?;
    // SAFETY: the surface is a GdkWaylandToplevel, and the handle is copied.
    let done = unsafe { std::mem::transmute::<*mut c_void, Set>(set)(surface.to_glib_none().0, handle.as_ptr()) };
    (done != 0).then_some(())
}

fn over_x11(surface: &gdk::Surface, id: &str) -> Option<()> {
    type Xid = unsafe extern "C" fn(*mut gdk::ffi::GdkSurface) -> c_ulong;
    type Display = unsafe extern "C" fn(*mut gdk::ffi::GdkDisplay) -> *mut c_void;
    type Hint = unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong) -> c_int;
    let parent = c_ulong::from_str_radix(id.trim_start_matches("0x"), 16).ok().filter(|id| *id != 0)?;
    let (xid, display, hint) = (find(c"gdk_x11_surface_get_xid")?, find(c"gdk_x11_display_get_xdisplay")?, find(c"XSetTransientForHint")?);
    // SAFETY: the surface is a GdkX11Toplevel and so is its display. The hint only notes the number on our own window.
    unsafe {
        let display = std::mem::transmute::<*mut c_void, Display>(display)(surface.display().to_glib_none().0);
        let own = std::mem::transmute::<*mut c_void, Xid>(xid)(surface.to_glib_none().0);
        std::mem::transmute::<*mut c_void, Hint>(hint)(display, own, parent);
    }
    Some(())
}
