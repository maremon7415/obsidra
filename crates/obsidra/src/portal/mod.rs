//! `obsidra --portal`: the file window for other apps. D-Bus starts it when xdg-desktop-portal asks for a file on
//! behalf of a program, and it ends by itself when nobody asked for a while.
//!
//! The interface is org.freedesktop.impl.portal.FileChooser, as described at
//! https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.FileChooser.html

pub mod config;
mod parent;

use crate::chooser::{self, Ask, Choice, Filter, What};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

pub const NAME: &str = "org.freedesktop.impl.portal.desktop.obsidra";
const PATH: &str = "/org/freedesktop/portal/desktop";
const CHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.impl.portal.Request";
const XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.FileChooser">
  <method name="OpenFile">
    <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/><arg type="s" name="parent_window" direction="in"/>
    <arg type="s" name="title" direction="in"/><arg type="a{sv}" name="options" direction="in"/>
    <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
  </method>
  <method name="SaveFile">
    <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/><arg type="s" name="parent_window" direction="in"/>
    <arg type="s" name="title" direction="in"/><arg type="a{sv}" name="options" direction="in"/>
    <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
  </method>
  <method name="SaveFiles">
    <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/><arg type="s" name="parent_window" direction="in"/>
    <arg type="s" name="title" direction="in"/><arg type="a{sv}" name="options" direction="in"/>
    <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
  </method>
</interface><interface name="org.freedesktop.impl.portal.Request">
  <method name="Close"/><signal name="Created"/><property name="version" type="u" access="read"/>
</interface></node>"#;

/// Seconds without a window before it ends.
const IDLE: u32 = 60;
/// More filters, choices or names than this are a mistake or malice.
const MOST: usize = 200;
const MOST_NAMES: usize = 10_000;

type FilterWire = (String, Vec<(u32, String)>);
type ChoiceWire = (String, String, Vec<(String, String)>, String);

pub fn run() -> glib::ExitCode {
    // This process answers the portal, which waits for it to start. Asking the portal for anything now, as GTK and
    // libadwaita do for fonts and colours, would leave both waiting for each other.
    // SAFETY: nothing else runs yet.
    unsafe {
        let debug = std::env::var("GDK_DEBUG").unwrap_or_default();
        std::env::set_var("GDK_DEBUG", if debug.is_empty() { "no-portals".into() } else { format!("{debug},no-portals") });
        std::env::set_var("ADW_DISABLE_PORTAL", "1");
        std::env::remove_var("GTK_USE_PORTAL");
    }
    crate::load_resources();
    crate::lang::begin();
    crate::session::never_save();
    // The same id as the app, so docks show its icon, but not its place on the bus.
    let app = adw::Application::builder().application_id(crate::APP_ID).resource_base_path(crate::RESOURCES).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_startup(|app| {
        crate::load_style();
        crate::lang::turn();
        crate::actions::register(app);
        serve(app);
    });
    app.connect_activate(|_| {});
    app.run_with_args(&["obsidra"])
}

struct Service {
    app: adw::Application,
    open: Cell<usize>,
    idle: RefCell<Option<glib::SourceId>>,
}

impl Service {
    fn rest(self: &Rc<Self>) {
        if let Some(old) = self.idle.take() {
            old.remove();
        }
        if self.open.get() == 0 {
            let seconds = std::env::var("OBSIDRA_PORTAL_IDLE").ok().and_then(|s| s.parse().ok()).unwrap_or(IDLE);
            let timer = glib::timeout_add_seconds_local_once(seconds, glib::clone!(#[weak(rename_to = service)] self, move || {
                service.idle.take();
                service.app.quit();
            }));
            self.idle.replace(Some(timer));
        }
    }
}

fn serve(app: &adw::Application) {
    // Kept until the end of the process, which `rest` decides on.
    std::mem::forget(app.hold());
    let service = Rc::new(Service { app: app.clone(), open: Cell::default(), idle: RefCell::default() });
    service.rest();
    let node = gio::DBusNodeInfo::for_xml(XML).expect("valid interface XML");
    let interface = |name: &str| node.lookup_interface(name).expect("described above");
    let (files, request) = (interface(CHOOSER), interface(REQUEST));
    let gone = app.downgrade();
    let look = glib::clone!(#[strong] service, move |bus: &gio::DBusConnection| {
        // Asked for now, so that the first window has its colours in time.
        glib::spawn_future_local(follow_desktop(bus.clone()));
        let service = service.clone();
        let request = request.clone();
        bus.register_object(PATH, &files).method_call(move |bus, sender, _, _, method, args, call| {
            let (service, request, sender, method) = (service.clone(), request.clone(), sender.unwrap_or_default().to_owned(), method.to_owned());
            glib::spawn_future_local(async move {
                service.open.set(service.open.get() + 1);
                service.rest();
                let (code, results) = answer(&service, &bus, &request, &sender, &method, &args).await;
                call.return_value(Some(&glib::Variant::tuple_from_iter([code.to_variant(), results.end()])));
                service.open.set(service.open.get() - 1);
                service.rest();
            });
        }).build()
    });
    gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::NONE,
        // The name comes only after the object is there to be called.
        move |bus, _| if let Err(e) = look(&bus) {
            eprintln!("obsidra: the file window is not available: {e}");
        },
        |_, _| {},
        move |bus, _| {
            eprintln!("obsidra: {}", if bus.is_some() { "another process has the file window of other apps already" } else { "there is no session bus, so no other app can ask for a file" });
            if let Some(app) = gone.upgrade() {
                app.quit();
            }
        },
    );
}

/// Dark or light, from the portal: it knows for every desktop. It has a second to answer, and the first window
/// waits a moment for it.
async fn follow_desktop(bus: gio::DBusConnection) {
    let ask = ("org.freedesktop.appearance", "color-scheme").to_variant();
    let flags = gio::DBusCallFlags::NO_AUTO_START;
    if let Ok(found) = bus.call_future(Some("org.freedesktop.portal.Desktop"), PATH, "org.freedesktop.portal.Settings", "Read", Some(&ask), None, flags, 1000).await {
        // A variant in a variant, by an old mistake.
        let mut value = found.child_value(0);
        while let Some(inner) = value.as_variant() {
            value = inner;
        }
        crate::set_desktop_scheme(value.get::<u32>().unwrap_or_default());
    }
}

/// 0 and the files, 1 when the person said no, 2 when it ended some other way.
async fn answer(service: &Service, bus: &gio::DBusConnection, request: &gio::DBusInterfaceInfo, sender: &str, method: &str, args: &glib::Variant) -> (u32, glib::VariantDict) {
    let results = glib::VariantDict::new(None);
    let text = |i: usize| args.child_value(i).get::<String>().unwrap_or_default();
    let handle = args.child_value(0).str().unwrap_or_default().to_owned();
    let stop = gio::Cancellable::new();
    let (closing, from) = (stop.clone(), sender.to_owned());
    let object = bus
        .register_object(&handle, request)
        .method_call(move |_, sender, _, _, _, _, call| {
            if sender == Some(&from) {
                closing.cancel();
                call.return_value(None);
            } else {
                call.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Only who asked can close this window");
            }
        })
        .property(|_, _, _, _, _| 2u32.to_variant())
        .build();
    let object = match object {
        Ok(object) => object,
        Err(e) => {
            eprintln!("obsidra: a question for a file has a bad handle: {e}");
            return (2, results);
        }
    };
    let _ = bus.emit_signal(Some(sender), &handle, REQUEST, "Created", None);
    // Nobody is left to take the answer.
    let vanished = stop.clone();
    let watch = gio::bus_watch_name_on_connection(bus, sender, gio::BusNameWatcherFlags::NONE, |_, _, _| {}, move |_, _| vanished.cancel());

    // A running service may be older than the desktop's change from light to dark.
    let _ = glib::future_with_timeout(Duration::from_millis(120), follow_desktop(bus.clone())).await;
    let options = glib::VariantDict::new(Some(&args.child_value(4)));
    let question = read(method, text(1), text(3), &options);
    let (unconditional, parent, many) = (question.filter.is_some(), text(2), question.filters.len());
    let writing = matches!(question.what, What::Save | What::SaveAll);
    let chosen = chooser::open(&service.app, question, &stop, |window| parent::attach(window, &parent)).await;

    gio::bus_unwatch_name(watch);
    let _ = bus.unregister_object(object);
    let Some(chosen) = chosen else { return (if stop.is_cancelled() { 2 } else { 1 }, results) };
    // Never by way of GIO, which would turn a mounted server's folder into "sftp:".
    let uris: Vec<String> = chosen.paths.iter().filter_map(|p| glib::filename_to_uri(p, None).ok()).map(Into::into).collect();
    if uris.is_empty() || uris.len() != chosen.paths.len() {
        return (2, results);
    }
    results.insert("uris", uris);
    if !writing {
        let paths = chosen.paths.clone();
        results.insert("writable", gio::spawn_blocking(move || chooser::all_writable(&paths)).await.unwrap_or_default());
    }
    if !chosen.choices.is_empty() {
        results.insert("choices", chosen.choices);
    }
    if let Some(filter) = chosen.filter.filter(|_| unconditional || many > 0) {
        results.insert("current_filter", (filter.name, filter.rules));
    }
    (0, results)
}

/// Bytes that end in NUL, as paths are sent.
fn name(mut bytes: Vec<u8>) -> OsString {
    if let Some(end) = bytes.iter().position(|b| *b == 0) {
        bytes.truncate(end);
    }
    OsString::from_vec(bytes)
}

/// The program proposes a name, never a place: "../../.bashrc" is ".bashrc".
fn plain(name: &OsStr) -> Option<OsString> {
    std::path::Path::new(name).file_name().map(Into::into)
}

/// Another program wrote this. What has the wrong type or makes no sense counts as not said.
fn read(method: &str, app: String, title: String, options: &glib::VariantDict) -> Ask {
    fn get<T: glib::variant::FromVariant>(options: &glib::VariantDict, key: &str) -> Option<T> {
        options.lookup_value(key, None)?.get()
    }
    let on = |key: &str| get::<bool>(options, key).unwrap_or_default();
    let path = |key: &str| get::<Vec<u8>>(options, key).map(|b| PathBuf::from(name(b))).filter(|p| p.is_absolute());
    let filter = |(name, rules): FilterWire| Filter { name, rules };
    let what = match method {
        "SaveFile" => What::Save,
        "SaveFiles" => What::SaveAll,
        _ => match (on("directory"), on("multiple")) {
            (true, true) => What::Folders,
            (true, false) => What::Folder,
            (false, true) => What::Files,
            (false, false) => What::File,
        },
    };
    let file = path("current_file").filter(|_| what == What::Save);
    let told = get::<String>(options, "current_name").and_then(|n| plain(OsStr::new(&n))).filter(|_| what == What::Save);
    let takes_filters = matches!(what, What::File | What::Files | What::Save);
    Ask {
        what,
        title: title.chars().take(300).collect(),
        accept: get::<String>(options, "accept_label").unwrap_or_default().chars().take(100).collect(),
        folder: file.as_ref().and_then(|f| f.parent()).map(Into::into).or_else(|| path("current_folder")),
        name: told.or_else(|| file.as_ref()?.file_name().map(Into::into)),
        names: get::<Vec<Vec<u8>>>(options, "files").unwrap_or_default().into_iter().filter(|n| !n.is_empty()).take(MOST_NAMES).map(|n| plain(&name(n)).unwrap_or_else(|| "file".into())).collect(),
        filters: get::<Vec<FilterWire>>(options, "filters").filter(|_| takes_filters).unwrap_or_default().into_iter().take(MOST).map(filter).collect(),
        filter: get::<FilterWire>(options, "current_filter").filter(|_| takes_filters).map(filter),
        choices: get::<Vec<ChoiceWire>>(options, "choices").unwrap_or_default().into_iter().take(MOST).map(|(id, label, options, now)| Choice { id, label, options, now }).collect(),
        app,
        modal: get(options, "modal").unwrap_or(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn questions_from_outside() {
        let options = glib::VariantDict::new(None);
        options.insert("current_name", "../../.bashrc");
        options.insert("current_file", b"/tmp/a\xff\0".to_vec());
        options.insert("multiple", "yes");
        options.insert("filters", vec![("Text", vec![(0u32, "*.txt")])]);
        options.insert("choices", 7i32);
        let ask = read("SaveFile", "app".into(), "t".repeat(9999), &options);
        assert_eq!((ask.what, ask.name.as_deref(), ask.folder.as_deref()), (What::Save, Some(OsStr::new(".bashrc")), Some(Path::new("/tmp"))));
        assert_eq!(ask.filters, [Filter { name: "Text".into(), rules: vec![(0, "*.txt".into())] }]);
        assert!(ask.modal && ask.choices.is_empty() && ask.title.len() == 300);
        assert_eq!(read("OpenFile", String::new(), String::new(), &options).what, What::File);

        let options = glib::VariantDict::new(None);
        options.insert("files", vec![b"a.txt\0".to_vec(), b"..\0".to_vec(), b"x/b\xfe\0".to_vec()]);
        options.insert("current_folder", b"relative\0".to_vec());
        let ask = read("SaveFiles", String::new(), String::new(), &options);
        assert_eq!(ask.names, [OsString::from("a.txt"), "file".into(), OsString::from_vec(b"b\xfe".to_vec())]);
        assert_eq!((ask.what, ask.folder), (What::SaveAll, None));
    }

    #[test]
    fn odd_bytes_in_addresses() {
        let path = PathBuf::from(OsString::from_vec(b"/a b/\xff#%?\n.txt".to_vec()));
        let uri = glib::filename_to_uri(&path, None).unwrap();
        assert_eq!(uri, "file:///a%20b/%FF%23%25%3F%0A.txt");
        assert_eq!(glib::filename_from_uri(&uri).unwrap().0, path);
    }
}
