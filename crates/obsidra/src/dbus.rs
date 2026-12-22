//! org.freedesktop.FileManager1: how browsers and other apps ask to "show in folder".

use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::Location;
use std::path::PathBuf;

const NAME: &str = "org.freedesktop.FileManager1";
const XML: &str = r#"<node><interface name="org.freedesktop.FileManager1">
  <method name="ShowFolders"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  <method name="ShowItems"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  <method name="ShowItemProperties"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
</interface></node>"#;

/// Offers the service. Another file manager that already holds the name keeps it until it quits.
pub fn serve(app: &adw::Application) {
    let app = app.downgrade();
    gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
        move |bus, _| {
            let interface = gio::DBusNodeInfo::for_xml(XML).ok().and_then(|n| n.lookup_interface(NAME)).expect("valid interface XML");
            let app = app.clone();
            let done = bus.register_object("/org/freedesktop/FileManager1", &interface).method_call(move |_, _, _, _, method, args, call| {
                let uris = args.get::<(Vec<String>, String)>().map(|a| a.0).unwrap_or_default();
                let paths: Vec<PathBuf> = uris.iter().filter_map(|u| gio::File::for_uri(u).path()).collect();
                call.return_value(None);
                if let Some(app) = app.upgrade() {
                    show(&app, method, paths);
                }
            }).build();
            if let Err(e) = done {
                eprintln!("obsidra: FileManager1 is not available: {e}");
            }
        },
        |_, _| {},
        |_, _| {},
    );
}

pub fn show(app: &adw::Application, method: &str, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let window = crate::front_window(app);
    if method == "ShowFolders" {
        paths.into_iter().for_each(|p| window.open_tab(&Location::Path(p)));
    } else {
        reveal(&window, paths);
        if method == "ShowItemProperties" {
            // The pane's own command shows the properties of what is selected, once there is a selection.
            let once = std::cell::Cell::new(false);
            window.pane().connect("selection-changed", move |pane| if !pane.selected().is_empty() && !once.replace(true) {
                let pane = pane.clone();
                glib::idle_add_local_once(move || _ = pane.activate_action("win.properties", None));
            });
        }
    }
    window.present();
}

/// One tab for each folder, with the files of it that were asked for selected.
pub fn reveal(window: &Window, paths: Vec<PathBuf>) {
    let mut folders: Vec<(PathBuf, Vec<std::ffi::OsString>)> = vec![];
    for path in paths {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { continue };
        match folders.iter_mut().find(|(f, _)| f == folder) {
            Some((_, names)) => names.push(name.into()),
            None => folders.push((folder.into(), vec![name.into()])),
        }
    }
    for (folder, names) in folders {
        window.open_tab(&Location::Path(folder));
        window.select_when_loaded(names);
    }
}
