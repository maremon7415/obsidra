//! "Send to…": devices nearby through LocalSend and KDE Connect, Bluetooth and e-mail.

use obsidra_core::{lang::tr, mark, t, tn};
use super::{job, nearby, picked_files};
use crate::settings;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::localsend::{self, Device, Me, Refusal};
use obsidra_core::{Cancel, format};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

pub fn what(files: &[PathBuf]) -> String {
    match files {
        [one] => format!("“{}”", one.file_name().unwrap_or_default().to_string_lossy()),
        many => tn!("{n} item", "{n} items", n = many.len()),
    }
}

/// A row that sends when it is picked. The name may come from another device, so it is never markup.
fn row(icon: &str, name: &str, about: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().use_markup(false).activatable(true).build();
    row.set_title(name);
    row.set_subtitle(about);
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    row.add_suffix(&gtk::Image::builder().icon_name("document-send-symbolic").tooltip_text(t!("Send this way")).css_classes(["soft"]).build());
    row
}

fn list() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build()
}

pub fn open(window: &Window) {
    let files = picked_files(window);
    if files.is_empty() {
        return;
    }
    let folders = window.pane().selected().iter().any(|e| e.is_dir());
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(24).margin_end(24).margin_bottom(24).build();
    let dialog = adw::Dialog::builder().title(t!("Send")).content_width(460).build();

    let head = gtk::Box::builder().spacing(8).build();
    let title = super::compress::heading(t!("Nearby"));
    title.set_hexpand(true);
    head.append(&title);
    // An endless spinner would say that nothing works yet, while the list below is ready to use.
    let looking = gtk::Label::builder().label(t!("Looking…")).css_classes(["soft", "caption"]).valign(gtk::Align::End).margin_bottom(8).build();
    head.append(&looking);
    body.append(&head);
    let devices = list();
    let empty = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).css_classes(["send-empty"]).build();
    empty.append(&gtk::Image::builder().icon_name("network-wireless-symbolic").pixel_size(28).margin_bottom(6).css_classes(["soft"]).build());
    let nobody = gtk::Label::builder().label(t!("No device yet")).css_classes(["heading"]).build();
    let hint = gtk::Label::builder().label(t!("Open LocalSend on a phone or computer in the same network, and it shows up here.")).wrap(true).justify(gtk::Justification::Center).css_classes(["soft", "caption"]).build();
    empty.append(&nobody);
    empty.append(&hint);
    devices.set_placeholder(Some(&empty));
    body.append(&devices);

    body.append(&super::compress::heading(t!("Other ways")));
    let others = list();
    for way in &WAYS {
        let found = way.programs.iter().find(|p| glib::find_program_in_path(p.0).is_some());
        let about = match found {
            None => tr(way.missing),
            Some(_) if folders => t!("Only for files. Compress the folder first."),
            Some(_) => tr(way.about),
        };
        let row = row(way.icon, tr(way.name), about);
        row.set_sensitive(found.is_some() && !folders);
        if let Some((program, option)) = found {
            row.connect_activated(glib::clone!(#[weak] window, #[weak] dialog, #[strong] files, move |_| {
                dialog.close();
                let mut command = vec![OsString::from(program)];
                for file in &files {
                    command.extend((!option.is_empty()).then(|| option.into()));
                    command.push(file.into());
                }
                let command: Vec<&OsStr> = command.iter().map(OsString::as_os_str).collect();
                if let Err(e) = crate::lang::launcher(gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE).spawn(&command) {
                    window.toast(&t!("{program} did not start: {e}", program, e));
                }
            }));
        }
        others.append(&row);
    }
    body.append(&others);

    let receive = adw::SwitchRow::builder().title(t!("Let nearby devices send files here")).use_markup(false).active(settings::get().receive).build();
    receive.set_subtitle(&t!("Seen as “{name}”. You are always asked first.", name = nearby::own_name()));
    receive.connect_active_notify(|r| settings::update(|s| s.receive = r.is_active()));
    let this = list();
    this.set_margin_top(20);
    this.append(&receive);
    body.append(&this);

    let page = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Send"), &what(&files))).build());
    dialog.set_child(Some(&page));
    dialog.present(Some(window));

    if !folders {
        glib::spawn_future_local(glib::clone!(#[weak] window, #[weak] dialog, #[weak] devices, #[strong] files, async move {
            for phone in connected().await {
                let row = row(icon(&phone.kind), &phone.name, "KDE Connect");
                row.connect_activated(glib::clone!(#[weak] window, #[weak] dialog, #[strong] files, move |_| {
                    dialog.close();
                    glib::spawn_future_local(share(window.downgrade(), phone.clone(), files.clone()));
                }));
                devices.append(&row);
            }
        }));
    }
    glib::spawn_future_local(glib::clone!(#[weak] window, #[weak] dialog, #[weak] devices, #[weak] looking, #[weak] nobody, #[weak] hint, async move {
        let closed = Rc::new(Cell::new(false));
        dialog.connect_closed(glib::clone!(#[strong] closed, move |_| closed.set(true)));
        let station = match nearby::station().await {
            Ok(station) => station,
            Err(e) => {
                looking.set_visible(false);
                nobody.set_label(t!("LocalSend can't be used now"));
                return hint.set_label(&format!("{e:#}."));
            }
        };
        if closed.get() {
            return;
        }
        let rows: RefCell<BTreeMap<String, (Device, adw::ActionRow)>> = RefCell::default();
        let me = station.me().clone();
        nearby::on_found(glib::clone!(#[weak] window, #[weak] dialog, #[weak] devices, #[strong] closed, #[upgrade_or] false, move |device| {
            if closed.get() {
                return false;
            }
            let mut rows = rows.borrow_mut();
            if rows.get(&device.fingerprint).is_some_and(|(known, _)| known == device) {
                return true;
            }
            let about = [device.model.as_str(), &device.at.ip().to_string()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
            let row = row(icon(&device.kind), &device.name, &t!("LocalSend, {about}", about));
            row.connect_activated(glib::clone!(#[weak] window, #[weak] dialog, #[strong] files, #[strong] me, #[strong] device, move |_| {
                dialog.close();
                deliver(&window, me.clone(), device.clone(), files.clone(), None);
            }));
            // The same device with a new name or address takes its old place.
            let place = rows.remove(&device.fingerprint).map_or(-1, |(_, old)| {
                let at = old.index();
                devices.remove(&old);
                at
            });
            devices.insert(&row, place);
            rows.insert(device.fingerprint.clone(), (device.clone(), row));
            true
        }));
        station.set_looking(true);
        // Holds the connection for as long as the dialog is open.
        let held = RefCell::new(Some(station));
        dialog.connect_closed(move |_| if let Some(station) = held.take() { station.set_looking(false) });
    }));
}

struct Way {
    name: &'static str,
    icon: &'static str,
    about: &'static str,
    missing: &'static str,
    /// Any of these, with the option that goes before every file.
    programs: &'static [(&'static str, &'static str)],
}

const WAYS: [Way; 2] = [
    Way { name: "Bluetooth", icon: "bluetooth-symbolic", about: mark!("Pick the device in the next step"), missing: mark!("Install bluedevil or gnome-bluetooth to use it"), programs: &[("bluedevil-sendfile", "-f"), ("bluetooth-sendto", "")] },
    Way { name: mark!("E-mail"), icon: "mail-unread-symbolic", about: mark!("Attached to a new message"), missing: mark!("Install xdg-utils to use it"), programs: &[("xdg-email", "--attach")] },
];

fn icon(kind: &str) -> &'static str {
    match kind {
        "mobile" | "phone" | "smartphone" => "phone-symbolic",
        "tablet" => "tablet-symbolic",
        "tv" => "tv-symbolic",
        "headless" | "server" => "network-server-symbolic",
        _ => "computer-symbolic",
    }
}

fn deliver(window: &Window, me: Arc<Me>, to: Device, files: Vec<PathBuf>, pin: Option<String>) {
    let title = t!("Sending {what} to {name}", what = what(&files), name = to.name);
    let again = (me.clone(), to.clone(), files.clone(), pin.is_some());
    let work = move |cancel: &Cancel, tell: obsidra_core::archive::OnProgress| localsend::send(&me, &to, &files, pin.as_deref(), cancel, tell);
    job::start(window, title, t!("Through LocalSend").into(), work, move |window, done| {
        let (me, to, files, tried) = again;
        match done {
            Ok(count) => window.toast(&tn!("Sent {n} file to {name}", "Sent {n} files to {name}", n = count, name = to.name)),
            Err(e) if e.downcast_ref() == Some(&Refusal::Pin) => {
                glib::spawn_future_local(glib::clone!(#[weak] window, async move {
                    let title = if tried { t!("That was not the PIN of {name}", name = to.name) } else { t!("PIN of {name}", name = to.name) };
                    if let Some(pin) = ui::ask_text(&window, &title, "", t!("Send")).await {
                        deliver(&window, me, to, files, Some(pin));
                    }
                }));
            }
            Err(e) => job::failed(window, &t!("Not sent to {name}", name = to.name), &e),
        }
    });
}

const CONNECT: &str = "org.kde.kdeconnect";

#[derive(Clone)]
struct Phone {
    id: String,
    name: String,
    kind: String,
}

/// Only asks a KDE Connect that runs already, and does not wait long for it.
async fn call(object: &str, interface: &str, method: &str, args: &glib::Variant, patience: i32) -> Result<glib::Variant, glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
    bus.call_future(Some(CONNECT), object, interface, method, Some(args), None, gio::DBusCallFlags::NO_AUTO_START, patience).await
}

/// Paired devices that can be reached now.
async fn connected() -> Vec<Phone> {
    let reply = call("/modules/kdeconnect", "org.kde.kdeconnect.daemon", "deviceNames", &(true, true).to_variant(), 3000).await;
    let names = reply.ok().and_then(|r| r.try_child_value(0)).and_then(|n| n.get::<BTreeMap<String, String>>()).unwrap_or_default();
    let mut out = vec![];
    for (id, name) in names {
        // It becomes part of an object path, and those take little.
        let object = format!("/modules/kdeconnect/devices/{id}");
        if !glib::Variant::is_object_path(&object) {
            continue;
        }
        let kind = call(&object, "org.freedesktop.DBus.Properties", "Get", &("org.kde.kdeconnect.device", "type").to_variant(), 1000).await;
        let kind = kind.ok().and_then(|k| k.try_child_value(0)).and_then(|v| v.as_variant()).and_then(|v| v.get()).unwrap_or_default();
        out.push(Phone { id, name, kind });
    }
    out
}

async fn share(window: glib::WeakRef<Window>, phone: Phone, files: Vec<PathBuf>) {
    let uris: Vec<String> = files.iter().map(|f| gio::File::for_path(f).uri().into()).collect();
    let object = format!("/modules/kdeconnect/devices/{}/share", phone.id);
    let done = call(&object, "org.kde.kdeconnect.device.share", "shareUrls", &(uris,).to_variant(), 5000).await;
    let Some(window) = window.upgrade() else { return };
    match done {
        Ok(_) => window.toast(&t!("KDE Connect is sending {what} to {name}", what = what(&files), name = phone.name)),
        Err(e) => {
            let mut e = e;
            gio::DBusError::strip_remote_error(&mut e);
            job::failed(&window, &t!("Not sent to {name}", name = phone.name), &anyhow::anyhow!(t!("KDE Connect could not take the files: {why}", why = e.message())));
        }
    }
}
