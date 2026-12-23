//! "Share by link…": a page for phones and computers nearby, served for as long as this dialog is open.

use obsidra_core::{lang::tr, mark, t, tn};
use super::{job, nearby, picked_files, send, short};
use crate::thumbs;
use crate::ui::{self, Meter};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::format;
use obsidra_core::share::{Event, Offer, Options, Share, Visit};
use std::cell::RefCell;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const LIMITS: [(&str, u32); 4] = [(mark!("When I close this"), 0), (mark!("After 10 minutes"), 10), (mark!("After an hour"), 60), (mark!("After 8 hours"), 480)];

/// What is selected, or else the folder on screen.
pub fn wanted(window: &Window) -> Vec<PathBuf> {
    let picked = picked_files(window);
    if picked.is_empty() { window.pane().location().folder().map(Path::to_owned).into_iter().collect() } else { picked }
}

/// A debug build is only seen by this computer, unless `OBSIDRA_SHARE` names another address of it.
fn address() -> Option<Ipv4Addr> {
    let set = std::env::var("OBSIDRA_SHARE").ok().and_then(|a| a.parse().ok());
    set.or(cfg!(debug_assertions).then_some(Ipv4Addr::LOCALHOST))
}

/// Black on white, whatever the theme is: a camera has to read it.
fn code(link: &str) -> Option<gdk::Texture> {
    const DOT: usize = 6;
    // The empty edge that the standard asks for.
    const EDGE: usize = 4;
    let code = qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Medium).ok()?;
    let wide = (code.size() as usize + 2 * EDGE) * DOT;
    let at = |i: usize| (i / DOT) as i32 - EDGE as i32;
    let bytes: Vec<u8> = (0..wide * wide).map(|i| if code.get_module(at(i % wide), at(i / wide)) { 0 } else { 255 }).collect();
    Some(gdk::MemoryTexture::new(wide as i32, wide as i32, gdk::MemoryFormat::G8, &glib::Bytes::from_owned(bytes), wide).upcast())
}

pub fn open(window: &Window) {
    let files = wanted(window);
    if !files.is_empty() {
        present(window, files);
    }
}

fn present(window: &Window, files: Vec<PathBuf>) {
    let page = adw::Bin::new();
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Share by link"), &send::what(&files))).build());
    let dialog = adw::Dialog::builder().title(t!("Share by link")).content_width(440).child(&view).build();
    // Sharing ends when this is emptied.
    let share: Rc<RefCell<Option<Share>>> = Rc::default();
    dialog.connect_closed(glib::clone!(#[strong] share, move |_| _ = share.take()));
    dialog.connect_unrealize(glib::clone!(#[strong] share, move |_| _ = share.take()));
    glib::spawn_future_local(begin(window.clone(), dialog, page, files, share));
}

async fn begin(window: Window, dialog: adw::Dialog, page: adw::Bin, files: Vec<PathBuf>, share: Rc<RefCell<Option<Share>>>) {
    let (tell, events) = async_channel::unbounded();
    let wanted = files.clone();
    let how = Options { at: address(), into: None, thumb: Box::new(|path| thumbs::png(path, 128)) };
    let started = gio::spawn_blocking(move || Share::start(&wanted, how, move |event| _ = tell.send_blocking(event))).await;
    let started = match started.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem.")))) {
        Ok(started) => started,
        Err(e) => return job::failed(&window, t!("This can't be shared now"), &e),
    };
    // Closed before it began: dropping it is all there is to do.
    if !window.is_visible() {
        return;
    }
    let link = started.link().to_owned();
    let port = started.port();
    share.replace(Some(started));

    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(24).margin_end(24).margin_top(6).margin_bottom(24).build();
    let picture = gtk::Picture::builder().paintable(&code(&link).expect("a link is short")).width_request(196).height_request(196).can_shrink(true).alternative_text(t!("The link as a QR code")).build();
    body.append(&adw::Clamp::builder().maximum_size(196).child(&picture).css_classes(["qr"]).halign(gtk::Align::Center).overflow(gtk::Overflow::Hidden).build());
    body.append(&gtk::Label::builder().label(t!("Point a camera at this, or open the link. It works in this network.")).wrap(true).justify(gtk::Justification::Center).css_classes(["soft", "caption"]).margin_top(10).margin_bottom(10).build());
    let line = gtk::Box::builder().spacing(6).css_classes(["link-line"]).build();
    line.append(&gtk::Label::builder().label(&link).selectable(true).can_focus(false).ellipsize(gtk::pango::EllipsizeMode::End).xalign(0.0).hexpand(true).tooltip_text(&link).build());
    let copy = ui::icon_button("edit-copy-symbolic", t!("Copy the link"));
    copy.connect_clicked(glib::clone!(#[weak] window, #[strong] link, move |b| {
        b.clipboard().set_text(&link);
        window.toast(t!("The link is copied"));
    }));
    line.append(&copy);
    body.append(&line);

    let people = adw::PreferencesGroup::builder().title(t!("Who is here")).margin_top(20).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let nobody = gtk::Label::builder().label(t!("Nobody has opened the link yet. If it does not open on the other device, a firewall here may block port {port}.", port)).wrap(true).justify(gtk::Justification::Center).css_classes(["soft", "caption", "send-empty"]).build();
    list.set_placeholder(Some(&nobody));
    people.add(&list);
    body.append(&people);

    let choices = adw::PreferencesGroup::builder().margin_top(20).build();
    let limit = adw::ComboRow::builder().title(t!("Stop sharing")).model(&gtk::StringList::new(&LIMITS.map(|l| tr(l.0)))).build();
    choices.add(&limit);
    let into = window.pane().location().folder().map(Path::to_owned).or_else(|| glib::user_special_dir(glib::UserDirectory::Downloads)).unwrap_or_else(glib::home_dir);
    let take = adw::SwitchRow::builder().title(t!("Let others send files here")).use_markup(false).subtitle(t!("Saved in {folder}. You are asked each time.", folder = short(&into))).build();
    take.connect_active_notify(glib::clone!(#[strong] share, move |t| if let Some(share) = &*share.borrow() { share.set_into(t.is_active().then(|| into.clone())) }));
    choices.add(&take);
    body.append(&choices);
    page.set_child(Some(&gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()));
    adw::prelude::AdwDialogExt::set_focus(&dialog, Some(&copy));
    // Shown with everything in it, so that it has its size from the start.
    dialog.present(Some(&window));

    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let stop_timer = glib::clone!(#[strong] timer, move || if let Some(old) = timer.take() { old.remove() });
    dialog.connect_closed(glib::clone!(#[strong] stop_timer, move |_| stop_timer()));
    limit.connect_selected_notify(glib::clone!(#[weak] window, #[weak] dialog, #[weak] page, #[strong] share, #[strong] timer, move |l| {
        stop_timer();
        let minutes = LIMITS[l.selected() as usize].1;
        if minutes == 0 {
            return;
        }
        let end = glib::clone!(#[weak] window, #[weak] dialog, #[weak] page, #[strong] share, #[strong] timer, #[strong] files, move || {
            timer.take();
            share.take();
            let again = gtk::Button::builder().label(t!("Share again")).css_classes(["pill"]).halign(gtk::Align::Center).build();
            again.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, #[strong] files, move |_| {
                dialog.close();
                present(&window, files.clone());
            }));
            page.set_child(Some(&adw::StatusPage::builder().icon_name("obsidra-share-link-symbolic").title(t!("Sharing has ended")).description(t!("The time was up. The link does not work any more.")).child(&again).css_classes(["compact"]).build()));
        });
        timer.replace(Some(glib::timeout_add_seconds_local_once(minutes * 60, end)));
    }));

    let app = window.application();
    let awake = app.as_ref().map(|a| a.inhibit(Some(&window), gtk::ApplicationInhibitFlags::SUSPEND, Some(t!("Sharing files"))));
    let weak = window.downgrade();
    drop(window);
    let rows = RefCell::new(vec![]);
    // Ends with the share, which owns the other side.
    while let Ok(event) = events.recv().await {
        let Some(window) = weak.upgrade() else { break };
        match event {
            Event::Moved => if let Some(share) = &*share.borrow() { show(&list, &rows, share.visits()) },
            Event::Offered(offer) => _ = glib::spawn_future_local(ask(window, offer)),
            Event::Arrived(path) => {
                window.toast(&t!("{name} has arrived", name = path.file_name().unwrap_or_default().to_string_lossy()));
                job::made(&window, t!("Receive").into(), &[path]);
            }
        }
    }
    if let (Some(app), Some(cookie @ 1..)) = (app, awake) {
        app.uninhibit(cookie);
    }
}

type Rows = RefCell<Vec<(std::net::IpAddr, adw::ActionRow, Meter)>>;

fn show(list: &gtk::ListBox, rows: &Rows, visits: Vec<Visit>) {
    let mut rows = rows.borrow_mut();
    for visit in visits {
        let at = rows.iter().position(|(address, ..)| *address == visit.address).unwrap_or_else(|| {
            let row = adw::ActionRow::builder().use_markup(false).title(tr(&visit.device)).build();
            let icon = match visit.device.as_str() {
                "iPhone" | "Android device" => "phone-symbolic",
                "iPad" => "tablet-symbolic",
                _ => "computer-symbolic",
            };
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            let meter = Meter::new(64);
            row.add_suffix(&meter);
            row.set_tooltip_text(Some(&visit.address.to_string()));
            list.append(&row);
            rows.push((visit.address, row, meter));
            rows.len() - 1
        });
        let (_, row, meter) = &rows[at];
        let sent = format::size(visit.sent);
        let text = match (&visit.file, visit.running > 0, visit.incoming) {
            (None, ..) => t!("Is looking at the list").into(),
            (Some(file), true, false) => match visit.total {
                Some(total) => t!("Downloading {file}, {size}", file, size = format::size(total)),
                None => t!("Downloading {file}, {sent} so far", file, sent),
            },
            (Some(file), false, false) => t!("Downloaded {file}", file),
            (Some(file), true, true) => t!("Sending {file}", file),
            (Some(file), false, true) => t!("Sent {file}", file),
        };
        row.set_subtitle(&text);
        meter.set_visible(visit.running > 0 && visit.total.is_some());
        meter.set((visit.sent as f64 / visit.total.unwrap_or(1).max(1) as f64).min(1.0));
    }
}

async fn ask(window: Window, offer: Offer) {
    let what = tn!("{n} file", "{n} files", n = offer.files.len());
    let total = offer.files.iter().map(|f| f.1).fold(0, u64::saturating_add);
    let files: Vec<(PathBuf, u64)> = offer.files.iter().map(|(name, size)| (name.into(), *size)).collect();
    let dialog = nearby::question(&t!("{device} wants to send you {what}", device = offer.device, what), &t!("{size} in all, from {address}.", size = format::size(total), address = offer.address), &files);
    // The other side does not wait longer than this.
    match glib::future_with_timeout(Duration::from_secs(118), dialog.clone().choose_future(Some(&window))).await {
        Ok(answer) if answer == "yes" => offer.accept(),
        Ok(_) => {}
        Err(_) => dialog.force_close(),
    }
}
