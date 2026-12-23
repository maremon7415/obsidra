//! The link to LocalSend devices on the same network, and receiving from them.

use obsidra_core::{t, tn};
use super::{job, short};
use crate::icons;
use crate::settings;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::format;
use obsidra_core::localsend::{Device, Event, Identity, Me, Net, Offer, Station};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

type Listener = Box<dyn Fn(&Device) -> bool>;

thread_local! {
    /// The one in use, by a dialog or for receiving.
    static LIVE: RefCell<Weak<Station>> = const { RefCell::new(Weak::new()) };
    /// Kept while receiving is on.
    static RECEIVING: RefCell<Option<Rc<Station>>> = const { RefCell::new(None) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
}

pub fn own_name() -> String {
    Some(settings::get().share_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| glib::host_name().into())
}

fn downloads() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(glib::home_dir)
}

/// Joins the network, unless that is done already. The connection ends with the last one who holds it.
pub async fn station() -> anyhow::Result<Rc<Station>> {
    let name = own_name();
    let live = |name: &str| LIVE.with_borrow(Weak::upgrade).filter(|s| s.me().name == name);
    if let Some(station) = live(&name) {
        return Ok(station);
    }
    let (tx, rx) = async_channel::unbounded();
    let (wanted, file, into) = (name.clone(), settings::config_dir().join("localsend-identity"), downloads());
    let started = gio::spawn_blocking(move || {
        let me = Arc::new(Me { name: wanted, identity: Identity::load(&file)? });
        Station::start(me, Net::from_env(), into, move |event| _ = tx.send_blocking(event))
    });
    let station = Rc::new(started.await.map_err(|_| anyhow::anyhow!(t!("Obsidra ran into an unexpected problem.")))??);
    if let Some(other) = live(&name) {
        return Ok(other);
    }
    LIVE.set(Rc::downgrade(&station));
    glib::spawn_future_local(async move {
        while let Ok(event) = rx.recv().await {
            match event {
                Event::Found(device) => {
                    let mut all = LISTENERS.take();
                    all.retain(|l| l(&device));
                    LISTENERS.with_borrow_mut(|l| l.append(&mut all));
                }
                Event::Offered(offer) => _ = glib::spawn_future_local(ask(offer)),
            }
        }
    });
    Ok(station)
}

/// Called for every device that shows up, until it returns false.
pub fn on_found(listener: impl Fn(&Device) -> bool + 'static) {
    LISTENERS.with_borrow_mut(|l| l.push(Box::new(listener)));
}

/// Follows the setting from the start of the app on.
pub fn begin(_: &adw::Application) {
    let last = RefCell::new((false, String::new()));
    let follow = move |s: &settings::Settings| {
        let now = (s.receive, s.share_name.clone());
        if last.replace(now.clone()) != now {
            glib::spawn_future_local(receive(now.0));
        }
        true
    };
    follow(&settings::get());
    settings::on_change(follow);
}

async fn receive(on: bool) {
    if let Some(old) = RECEIVING.take() {
        old.set_receiving(false);
    }
    if !on {
        return;
    }
    match station().await {
        // It may have been turned off again meanwhile.
        Ok(station) if settings::get().receive => {
            station.set_receiving(true);
            RECEIVING.set(Some(station));
        }
        Ok(_) => {}
        Err(e) => {
            // Not at the start without a network: nobody asked for anything then.
            if let Some(window) = front().filter(|w| w.visible_dialog().is_some()) {
                window.toast(&t!("Receiving is not possible now: {e}", e = format_args!("{e:#}")));
            } else {
                eprintln!("obsidra: receiving is not possible now: {e:#}");
            }
        }
    }
}

fn front() -> Option<Window> {
    let app = gio::Application::default().and_downcast::<gtk::Application>()?;
    app.active_window().and_downcast::<Window>().filter(|w| w.chooser().is_none()).or_else(|| crate::window::all(&app).into_iter().next())
}

async fn ask(offer: Offer) {
    // Without a window there is no one to ask, and dropping the offer says no.
    let Some(window) = front() else { return };
    let from = offer.from.clone();
    let what = tn!("{n} file", "{n} files", n = offer.files.len());
    let heading = t!("{from} wants to send you {what}", from, what);
    let folder = downloads();
    let body = t!("{size} in all, from {address}. Saved in {folder}.", size = format::size(offer.total()), address = offer.address, folder = short(&folder));
    let dialog = question(&heading, &body, &offer.files);
    let app = window.application();
    if !window.is_active() && let Some(app) = &app {
        let note = gio::Notification::new(&heading);
        note.set_body(Some(t!("Open Obsidra to accept or refuse.")));
        app.send_notification(Some("offer"), &note);
    }
    let offer = Rc::new(RefCell::new(Some(offer)));
    glib::spawn_future_local(glib::clone!(#[weak] dialog, #[strong] offer, async move {
        while offer.borrow().as_ref().is_some_and(|o| !o.withdrawn()) {
            glib::timeout_future(Duration::from_millis(500)).await;
        }
        // Still there means that nobody answered in time.
        if offer.take().is_some() {
            dialog.force_close();
        }
    }));
    let answer = dialog.choose_future(Some(&window)).await;
    let offer = offer.take();
    if let Some(app) = &app {
        app.withdraw_notification("offer");
    }
    let Some(offer) = offer else { return window.toast(&t!("{from} took the offer back", from)) };
    if answer != "yes" {
        return;
    }
    let title = t!("Receiving {what} from {from}", what, from);
    job::start(&window, title, t!("To {folder}", folder = short(&folder)), move |cancel, tell| offer.accept(cancel, tell), move |window, done| match done {
        Ok(got) if got.files == 0 => job::failed(window, t!("Nothing arrived"), &anyhow::anyhow!(t!("{from} stopped sending.", from))),
        Ok(got) => {
            let files = tn!("{n} file", "{n} files", n = got.files);
            window.toast(&t!("Received {files} from {from}", files, from));
            job::made(window, t!("Receive").into(), &got.items);
            if got.files < got.expected {
                let missing = t!("{files} of {expected} files arrived whole and were kept. Ask {from} to send the others again.", files = got.files, expected = got.expected, from);
                job::failed(window, t!("Some files did not arrive"), &anyhow::anyhow!(missing));
            }
        }
        Err(e) => job::failed(window, t!("The files were not received"), &e),
    });
}

/// Lists the files that someone wants to put here.
pub fn question(heading: &str, body: &str, files: &[(PathBuf, u64)]) -> adw::AlertDialog {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    const SHOWN: usize = 4;
    for (path, size) in files.iter().take(SHOWN) {
        let row = gtk::Box::builder().spacing(10).css_classes(["sum-row"]).build();
        row.append(&icons::image(icons::named(&path.to_string_lossy()), 20));
        row.append(&gtk::Label::builder().label(path.to_string_lossy()).tooltip_text(path.to_string_lossy()).ellipsize(pango::EllipsizeMode::Middle).xalign(0.0).hexpand(true).build());
        row.append(&gtk::Label::builder().label(format::size(*size)).css_classes(["soft", "caption"]).build());
        list.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).build());
    }
    if files.len() > SHOWN {
        let more = t!("and {files} more", files = files.len() - SHOWN);
        list.append(&gtk::ListBoxRow::builder().child(&gtk::Label::builder().label(more).css_classes(["soft", "caption", "sum-row"]).build()).activatable(false).build());
    }
    let dialog = adw::AlertDialog::builder().heading(heading).body(body).extra_child(&list).default_response("no").close_response("no").build();
    dialog.add_responses(&[("no", t!("Refuse")), ("yes", t!("Accept"))]);
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    dialog
}
