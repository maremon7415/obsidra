//! The application object: starts GTK without the two things that take a third of the time to the first window.

use crate::{APP_ID, RESOURCES};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct App;

    #[glib::object_subclass]
    impl ObjectSubclass for App {
        const NAME: &'static str = "ObsidraApp";
        type Type = super::App;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for App {}

    impl ApplicationImpl for App {
        fn startup(&self) {
            draw_everything();
            skip_the_theme();
            load_the_driver();
            self.parent_startup();
        }
    }

    impl GtkApplicationImpl for App {}
    impl AdwApplicationImpl for App {}
}

glib::wrapper! {
    pub struct App(ObjectSubclass<imp::App>) @extends adw::Application, gtk::Application, gio::Application, @implements gio::ActionGroup, gio::ActionMap;
}

pub fn app(flags: gio::ApplicationFlags) -> adw::Application {
    glib::Object::builder::<App>().property("application-id", APP_ID).property("resource-base-path", RESOURCES).property("flags", flags).build().upcast()
}

/// GTK 4.18 (Debian 13) leaves out what an opaque picture covers, and sometimes the picture too: it was black.
fn draw_everything() {
    const NAME: &str = "GSK_GPU_DISABLE";
    if gtk::minor_version() == 18 && std::env::var_os(NAME).is_none() {
        // SAFETY: as in `skip_the_theme`. It stays, as GTK reads it with the first window; other programs only draw a little more.
        unsafe { std::env::set_var(NAME, "occlusion") };
    }
}

/// GTK reads the whole theme of the desktop when its settings are first used, and libadwaita throws it away a moment
/// later. So GTK gets its own empty one until then. Whoever chose a theme by hand keeps it.
fn skip_the_theme() {
    const NAME: &str = "GTK_THEME";
    if std::env::var_os(NAME).is_some() {
        return;
    }
    // SAFETY: before the first window. The only other thread is the one of D-Bus, which reads no variables by now.
    unsafe { std::env::set_var(NAME, "Empty") };
    // Without a display this fails, and the real start says so.
    if gtk::init().is_ok() {
        gtk::Settings::default();
    }
    // SAFETY: as above. It has to go: libadwaita and the programs we start would follow it.
    unsafe { std::env::remove_var(NAME) };
}

/// GTK draws with Vulkan on Wayland. Finding and loading the driver can happen while the styles are read.
fn load_the_driver() {
    let chosen = std::env::var_os("GSK_RENDERER");
    let vulkan = chosen.is_none_or(|r| r == "vulkan") && gtk::minor_version() >= 16 && gdk::Display::default().is_some_and(|d| d.type_().name() == "GdkWaylandDisplay");
    if !vulkan {
        return;
    }
    // Only one library can be loaded at a time, and libadwaita needs this one right away.
    gio::SettingsBackend::default();
    // If it can't start, GTK loads the driver itself, as it always did.
    _ = std::thread::Builder::new().name("driver".into()).spawn(|| {
        type Enumerate = unsafe extern "C" fn(*const libc::c_char, *mut u32, *mut libc::c_void) -> i32;
        // SAFETY: the function has this shape since Vulkan 1.0, and with no list to fill it only counts. The library
        // is never closed, so what it loaded stays for GTK.
        unsafe {
            let lib = libc::dlopen(c"libvulkan.so.1".as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return;
            }
            let found = libc::dlsym(lib, c"vkEnumerateInstanceExtensionProperties".as_ptr());
            if !found.is_null() {
                let count = std::mem::transmute::<*mut libc::c_void, Enumerate>(found);
                count(std::ptr::null(), &mut 0, std::ptr::null_mut());
            }
        }
    });
}
