//! Cloud drives in the sidebar and in "Connect to server". rclone does the work and keeps the accounts.
//!
//! In a debug build only drives from the file that `RCLONE_CONFIG` names are used, so that no test touches real ones.

use obsidra_core::{lang::tr, mark, t, tn};
use crate::places::Drive;
use crate::settings;
use crate::tools;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::cloud::{self, Drives, EXPIRED, Held, Remote, SIGN_IN};
use obsidra_core::ops::Control;
use obsidra_core::{Cancel, Location};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const MISSING: &str = mark!("Install the package rclone to open Google Drive, OneDrive, Dropbox and many others as folders.");

thread_local! {
    static KNOWN: RefCell<Vec<Remote>> = const { RefCell::new(vec![]) };
    static OPENING: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    static DRIVES: Option<Drives> = std::env::var_os("XDG_RUNTIME_DIR").map(|dir| Drives::new(Path::new(&dir)));
}

fn usable() -> bool {
    glib::find_program_in_path("rclone").is_some() && (!cfg!(debug_assertions) || std::env::var_os("RCLONE_CONFIG").is_some())
}

fn drives() -> Option<Drives> {
    DRIVES.with(Clone::clone)
}

/// Those that were set up when rclone was last asked.
pub fn known() -> Vec<Remote> {
    KNOWN.with_borrow(Clone::clone)
}

/// The name of the drive that is mounted at `path`.
pub fn name_at(path: &Path) -> Option<String> {
    DRIVES.with(|d| d.as_ref()?.name_of(path))
}

fn mounted() -> Vec<String> {
    DRIVES.with(|d| d.as_ref().map(Drives::mounted).unwrap_or_default())
}

pub fn windows() -> impl Iterator<Item = Window> {
    let app = gio::Application::default().and_downcast::<gtk::Application>();
    app.into_iter().flat_map(|a| a.windows()).filter_map(|w| w.downcast().ok())
}

fn show_change() {
    windows().for_each(|w| w.sidebar().drives_changed());
}

/// Asks once, after the first window is up.
pub fn begin() {
    thread_local!(static ASKED: Cell<bool> = const { Cell::new(false) });
    if usable() && !ASKED.replace(true) {
        glib::spawn_future_local(refresh());
    }
}

/// Asks rclone which drives are set up. The sidebars follow by themselves.
pub async fn refresh() -> Result<Vec<Remote>, String> {
    if !usable() {
        return Err(tr(MISSING).into());
    }
    let found = gio::spawn_blocking(cloud::remotes).await.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem.")))).map_err(|e| format!("{e:#}"))?;
    if KNOWN.replace(found.clone()) != found {
        show_change();
    }
    Ok(found)
}

/// Mounts the drive and goes there.
pub fn open(window: &Window, name: &str, new_tab: bool) {
    let Some(drives) = drives() else { return window.toast(t!("Cloud drives need a private folder for this session (XDG_RUNTIME_DIR), and there is none.")) };
    if OPENING.with_borrow(|o| o.iter().any(|n| n == name)) {
        return;
    }
    OPENING.with_borrow_mut(|o| o.push(name.into()));
    let (window, name, stop) = (window.clone(), name.to_owned(), Cancel::default());
    let toast = waiting(&window, &t!("Opening {name}…", name), glib::clone!(#[strong] stop, move || stop.cancel()));
    glib::spawn_future_local(async move {
        let wanted = name.clone();
        let work = move || drives.mount(&wanted, &stop, || glib::MainContext::default().invoke(show_change));
        let done = gio::spawn_blocking(work).await.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem."))));
        OPENING.with_borrow_mut(|o| o.retain(|n| *n != name));
        toast.dismiss();
        show_change();
        // The path bar calls the folder by the name that the sidebar finds.
        glib::timeout_future(Duration::from_millis(150)).await;
        match done {
            Ok(path) if new_tab => window.open_tab(&Location::Path(path)),
            Ok(path) => window.go(&Location::Path(path)),
            Err(e) if e.to_string() == t!("Cancelled") => {}
            Err(e) if e.to_string() == tr(EXPIRED) => {
                let dialog = adw::AlertDialog::new(Some(t!("Sign in again?")), Some(&t!("The sign-in to {name} is no longer valid.", name)));
                dialog.add_responses(&[("no", t!("Cancel")), ("yes", t!("Sign in"))]);
                dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some("yes"));
                if dialog.choose_future(Some(&window)).await == "yes" {
                    Adding::show(&window).sign_in(name, None);
                }
            }
            Err(e) => {
                let dialog = adw::AlertDialog::new(Some(&t!("{name} could not be opened", name)), Some(&format!("{e:#}")));
                dialog.add_response("close", t!("Close"));
                dialog.present(Some(&window));
            }
        }
    });
}

/// News of something that takes a while, with a button to stop it.
pub fn waiting(window: &Window, text: &str, stop: impl Fn() + 'static) -> adw::Toast {
    let toast = adw::Toast::builder().title(text).use_markup(false).button_label(t!("Cancel")).timeout(0).build();
    toast.connect_button_clicked(move |_| stop());
    window.show_toast(toast.clone());
    toast
}

async fn unmount(name: &str, anyway: bool) -> Result<(), Held> {
    let (Some(drives), name) = (drives(), name.to_owned()) else { return Ok(()) };
    gio::spawn_blocking(move || drives.unmount(&name, anyway)).await.unwrap_or_else(|_| Err(Held::Failed(t!("Obsidra ran into an unexpected problem.").into())))
}

/// A program that just closed a file may take a moment longer.
async fn unmount_soon(name: &str) -> Result<(), Held> {
    for _ in 0..8 {
        match unmount(name, false).await {
            Err(Held::InUse) => glib::timeout_future(Duration::from_millis(250)).await,
            done => return done,
        }
    }
    Err(Held::InUse)
}

/// Unmounts it, once everything that was put there is uploaded.
pub async fn eject(window: &Window, drive: &Drive) {
    let Some(name) = drive.cloud.clone() else { return };
    // Nobody wants to look at a folder that is gone.
    if let Some(path) = &drive.path {
        windows().flat_map(|w| w.panes()).filter(|p| p.location().folder().is_some_and(|f| f.starts_with(path))).for_each(|p| p.navigate(&Location::Home));
    }
    match unmount_soon(&name).await {
        Ok(()) => window.toast(&t!("Disconnected from {name}", name)),
        Err(Held::Uploading(_)) => {
            let (Some(drives), wanted) = (drives(), name.clone()) else { return };
            let work = move |control: &Control| {
                let (mut most, mut done) = (0, 0);
                while let Some(left @ 1..) = drives.uploading(&wanted) {
                    control.add_total(left.saturating_sub(most), 0);
                    most = most.max(left);
                    control.advance((most - left).saturating_sub(done), 0);
                    done = done.max(most - left);
                    std::thread::sleep(Duration::from_millis(500));
                    control.check()?;
                }
                Ok(())
            };
            tools::start_job(window, t!("Uploading the last files to {name}", name), t!("Then it is disconnected").into(), work, move |window, _| {
                let window = window.clone();
                glib::spawn_future_local(async move {
                    match unmount_soon(&name).await {
                        Ok(()) => window.toast(&t!("Disconnected from {name}", name)),
                        _ => window.toast(&t!("{name} is uploaded, but still in use", name)),
                    }
                });
            });
        }
        Err(Held::InUse) => window.toast(&t!("{name} is still in use. Close the files and programs that use it, then try again.", name)),
        Err(Held::Failed(why)) => window.toast(&t!("{name} was not disconnected: {why}", name, why)),
    }
}

/// Whether drives of ours have to go before the app does.
pub fn is_open() -> bool {
    !mounted().is_empty()
}

/// Takes all drives away. When files are still on their way up it says so and waits; false when the user stays.
pub async fn may_quit(window: &Window) -> bool {
    let mut held = vec![];
    for name in mounted() {
        if let Err(why) = unmount(&name, false).await {
            held.push((name, why));
        }
    }
    if held.is_empty() {
        return true;
    }
    let dialog = adw::AlertDialog::builder().default_response("stay").close_response("stay").build();
    dialog.add_responses(&[("stay", t!("Keep open")), ("now", t!("Quit now"))]);
    let bar = gtk::ProgressBar::new();
    dialog.set_extra_child(Some(&bar));
    let say = glib::clone!(#[weak] dialog, move |held: &[(String, Held)]| {
        let files = held.iter().map(|(_, h)| if let Held::Uploading(n) = h { *n } else { 0 }).sum::<u64>();
        let names = held.iter().map(|h| h.0.as_str()).collect::<Vec<_>>().join(", ");
        if files > 0 {
            dialog.set_heading(Some(t!("Files are still being uploaded")));
            dialog.set_body(&tn!("{n} file is on the way to {names}. Obsidra closes when that is done. If you quit now, the rest is uploaded the next time you open the drive.", "{n} files are on the way to {names}. Obsidra closes when that is done. If you quit now, the rest is uploaded the next time you open the drive.", n = files, names));
        } else {
            dialog.set_heading(Some(t!("A cloud drive is still in use")));
            dialog.set_body(&t!("Another program has something open on {names}. Obsidra closes when that is done.", names));
        }
    });
    say(&held);
    let done = Rc::new(Cell::new(false));
    glib::spawn_future_local(glib::clone!(#[weak] dialog, #[strong] done, async move {
        while !held.is_empty() {
            bar.pulse();
            glib::timeout_future(Duration::from_millis(500)).await;
            if !dialog.is_mapped() {
                return;
            }
            let mut left = vec![];
            for (name, _) in held {
                if let Err(why) = unmount(&name, false).await {
                    left.push((name, why));
                }
            }
            held = left;
            say(&held);
        }
        done.set(true);
        dialog.force_close();
    }));
    let answer = dialog.choose_future(Some(window)).await;
    if answer == "now" {
        for name in mounted() {
            _ = unmount(&name, true).await;
        }
    }
    done.get() || answer == "now"
}

// ---- the page in "Connect to server"

/// What can be opened, and the way to add more. `leave` closes the dialog it is in.
pub fn page(window: &Window, leave: Rc<dyn Fn()>) -> gtk::Widget {
    let have = adw::PreferencesGroup::builder().title(t!("Your cloud drives")).build();
    let more = adw::PreferencesGroup::new();
    let add = adw::ActionRow::builder().title(t!("Add a cloud drive")).subtitle(t!("Google Drive, OneDrive, Dropbox, Nextcloud and more")).activatable(true).build();
    add.add_prefix(&gtk::Image::from_icon_name("obsidra-cloud-add-symbolic"));
    add.add_suffix(&gtk::Image::builder().icon_name("go-next-symbolic").css_classes(["soft"]).tooltip_text(t!("Next")).build());
    more.add(&add);
    let all = gtk::Box::new(gtk::Orientation::Vertical, 24);
    all.append(&have);
    all.append(&more);
    if !usable() {
        return adw::StatusPage::builder().icon_name("obsidra-cloud-symbolic").title(t!("Cloud drives")).description(tr(MISSING)).css_classes(["compact"]).build().upcast();
    }
    have.set_visible(false);
    add.connect_activated(glib::clone!(#[weak] window, #[strong] leave, move |_| {
        leave();
        Adding::show(&window);
    }));
    let fill = glib::clone!(#[weak] window, #[weak] have, #[strong] leave, move |remotes: Vec<Remote>| {
        let open = mounted();
        have.set_visible(!remotes.is_empty());
        for remote in remotes {
            let state = if open.contains(&remote.name) { t!("{service}, open", service = remote.service()) } else { remote.service().to_owned() };
            let row = adw::ActionRow::builder().use_markup(false).title(&remote.name).subtitle(state).activatable(true).build();
            row.add_prefix(&gtk::Image::from_icon_name("obsidra-cloud-symbolic"));
            row.add_suffix(&gtk::Image::builder().icon_name("go-next-symbolic").css_classes(["soft"]).tooltip_text(t!("Open")).build());
            row.connect_activated(glib::clone!(#[weak] window, #[strong] leave, move |_| {
                leave();
                self::open(&window, &remote.name, false);
            }));
            have.add(&row);
        }
    });
    glib::spawn_future_local(glib::clone!(#[weak] add, async move {
        match refresh().await {
            Ok(remotes) => fill(remotes),
            Err(why) => add.set_subtitle(&why),
        }
    }));
    all.upcast()
}

// ---- adding one

/// The kinds that are offered by name: what it is called, rclone's word for it, and what to know about it.
const OFFERED: [(&str, &str, &str); 3] = [
    ("Google Drive", SIGN_IN[0], mark!("Sign in with your Google account")),
    ("OneDrive", SIGN_IN[1], mark!("Sign in with your Microsoft account")),
    ("Dropbox", SIGN_IN[2], mark!("Sign in with your Dropbox account")),
];

/// The dialog that sets up a drive, one page after the other.
struct Adding {
    window: glib::WeakRef<Window>,
    dialog: adw::Dialog,
    pages: adw::NavigationView,
    /// Stops what runs now when the dialog goes.
    stop: RefCell<Cancel>,
    watch: OnceCell<gio::FileMonitor>,
}

impl Adding {
    fn show(window: &Window) -> Rc<Self> {
        let pages = adw::NavigationView::new();
        let dialog = adw::Dialog::builder().title(t!("Add a cloud drive")).content_width(460).child(&pages).build();
        let adding = Rc::new(Adding { window: window.downgrade(), dialog, pages, stop: RefCell::default(), watch: OnceCell::new() });
        let body = gtk::Box::new(gtk::Orientation::Vertical, 20);
        let accounts = adw::PreferencesGroup::builder().description(t!("You sign in on the page of the service, in your browser. Obsidra never sees your password.")).build();
        let row = |title: &str, about: &str, icon: &str| {
            let row = adw::ActionRow::builder().title(title).subtitle(about).activatable(true).build();
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            row.add_suffix(&gtk::Image::builder().icon_name("go-next-symbolic").css_classes(["soft"]).tooltip_text(t!("Next")).build());
            row
        };
        for (title, kind, about) in OFFERED {
            let row = row(title, tr(about), "obsidra-cloud-symbolic");
            row.connect_activated(glib::clone!(#[weak] adding, move |_| adding.ask_name(title, kind)));
            accounts.add(&row);
        }
        body.append(&accounts);
        let others = adw::PreferencesGroup::builder().title(t!("With an address or keys")).build();
        for (title, about) in [(t!("Nextcloud or WebDAV"), t!("The address of your server, a user name and a password")), (t!("S3 storage"), t!("Amazon S3, MinIO, Cloudflare R2 and others")), (t!("Something else"), t!("Everything rclone knows, about 70 services"))] {
            let row = row(title, about, "network-server-symbolic");
            row.connect_activated(glib::clone!(#[weak] adding, move |_| adding.on_page()));
            others.add(&row);
        }
        body.append(&others);
        adding.pages.add(&ui::sheet(t!("Add a cloud drive"), &ui::column(&body)));
        // It holds itself until it is closed.
        let held = RefCell::new(Some(adding.clone()));
        adding.dialog.connect_closed(move |_| if let Some(adding) = held.take() { adding.stop.borrow().cancel() });
        adding.dialog.present(Some(window));
        adding
    }

    fn begin(&self) -> Cancel {
        let stop = Cancel::default();
        self.stop.replace(stop.clone()).cancel();
        stop
    }

    fn ask_name(self: &Rc<Self>, title: &str, kind: &'static str) {
        let known = known();
        let taken = |n: &str| known.iter().any(|r| r.name.eq_ignore_ascii_case(n));
        let free = std::iter::once(title.to_owned()).chain((2..).map(|n| format!("{title} {n}"))).find(|n| !taken(n)).unwrap_or_default();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let name = adw::EntryRow::builder().title(t!("Name in Obsidra")).text(free).activates_default(true).build();
        let group = adw::PreferencesGroup::builder().description(t!("Your browser opens the page where you sign in. Come back here when you are done.")).build();
        group.add(&name);
        body.append(&group);
        let go = gtk::Button::builder().label(t!("Open the sign-in page")).css_classes(["suggested-action", "pill"]).halign(gtk::Align::Center).build();
        body.append(&go);
        name.connect_changed(glib::clone!(#[weak] go, move |n| go.set_sensitive(cloud::good_name(n.text().trim()) && !known.iter().any(|r| r.name.eq_ignore_ascii_case(n.text().trim())))));
        go.connect_clicked(glib::clone!(#[weak(rename_to = adding)] self, move |_| adding.sign_in(name.text().trim().into(), Some(kind))));
        self.dialog.set_default_widget(Some(&go));
        self.pages.push(&ui::sheet(title, &ui::column(&body)));
    }

    /// What is shown while the user is in the browser.
    fn wait(self: &Rc<Self>, title: &str, about: &str) -> (adw::StatusPage, gtk::Button) {
        let again = gtk::Button::builder().label(t!("Open the page again")).css_classes(["pill"]).halign(gtk::Align::Center).visible(false).build();
        let page = adw::StatusPage::builder().icon_name("obsidra-cloud-symbolic").title(title).description(about).child(&again).css_classes(["compact"]).build();
        let sheet = ui::sheet(t!("Add a cloud drive"), &page);
        sheet.connect_hidden(glib::clone!(#[weak(rename_to = adding)] self, move |_| adding.stop.borrow().cancel()));
        self.pages.push(&sheet);
        (page, again)
    }

    fn failed(&self, page: &adw::StatusPage, why: &str) {
        page.set_icon_name(Some("dialog-warning-symbolic"));
        page.set_title(t!("The drive was not added"));
        page.set_description(Some(&glib::markup_escape_text(why)));
        page.set_child(gtk::Widget::NONE);
    }

    /// `kind`: a new drive of this kind. None: the drive is there, only its key has run out.
    fn sign_in(self: &Rc<Self>, name: String, kind: Option<&'static str>) {
        let stop = self.begin();
        let (page, again) = self.wait(t!("Finish in your browser"), t!("Sign in there and allow rclone to use your files. This page goes on by itself."));
        let (tx, links) = async_channel::unbounded::<String>();
        let last = Rc::new(RefCell::new(String::new()));
        again.connect_clicked(glib::clone!(#[weak(rename_to = adding)] self, #[strong] last, move |_| {
            let link = last.borrow().clone();
            if let Some(window) = adding.window.upgrade() {
                glib::spawn_future_local(async move { crate::lang::browse(&window, &link).await });
            }
        }));
        glib::spawn_future_local(glib::clone!(#[weak] again, async move {
            while let Ok(link) = links.recv().await {
                last.replace(link);
                again.set_visible(true);
            }
        }));
        glib::spawn_future_local(glib::clone!(#[strong(rename_to = adding)] self, async move {
            let (wanted, cancel) = (name.clone(), stop.clone());
            let work = move || {
                let link = |l: &str| _ = tx.send_blocking(l.into());
                match kind {
                    Some(kind) => cloud::create(&wanted, kind, &cancel, link),
                    None => cloud::renew(&wanted, &cancel, link),
                }
            };
            let done = gio::spawn_blocking(work).await.unwrap_or_else(|_| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem."))));
            _ = refresh().await;
            match done {
                _ if stop.is_cancelled() => {}
                Ok(()) => adding.added(&name),
                Err(e) => adding.failed(&page, &format!("{e:#}")),
            }
        }));
    }

    fn added(&self, name: &str) {
        self.dialog.close();
        if let Some(window) = self.window.upgrade() {
            open(&window, name, false);
        }
    }

    /// Keys and passwords are typed on rclone's own page.
    fn on_page(self: &Rc<Self>) {
        let stop = self.begin();
        let (page, _) = self.wait(t!("Opening rclone…"), t!("Its own page in your browser asks for the address and the password, so Obsidra never sees them."));
        glib::spawn_future_local(glib::clone!(#[strong(rename_to = adding)] self, async move {
            let file = gio::spawn_blocking(cloud::settings_file).await.ok().flatten();
            let before = refresh().await.unwrap_or_default();
            if let Some(watch) = file.and_then(|f| gio::File::for_path(f).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE).ok()) {
                watch.connect_changed(glib::clone!(#[weak] adding, #[strong] stop, move |_, _, _, _| {
                    let before = before.clone();
                    glib::spawn_future_local(glib::clone!(#[strong] stop, async move {
                        let now = refresh().await.unwrap_or_default();
                        if let Some(new) = now.iter().find(|r| !before.contains(r)).filter(|_| !stop.is_cancelled()) {
                            adding.added(&new.name);
                        }
                    }));
                }));
                let _ = adding.watch.set(watch);
            }
            if !gio::spawn_blocking(cloud::has_page).await.unwrap_or(false) {
                page.set_title(t!("Set it up in a terminal"));
                return page.set_description(Some(t!("This version of rclone has no page of its own. Run “rclone config” in a terminal and follow its questions. The drive shows up here when you are done.")));
            }
            page.set_title(t!("Finish in your browser"));
            page.set_description(Some(t!("Add the drive on the page of rclone that opens now. Obsidra never sees the password, and opens the drive when you are done.")));
            let cancel = stop.clone();
            let done = gio::spawn_blocking(move || cloud::page(&cancel)).await;
            if let (Ok(Err(e)), false) = (done, stop.is_cancelled()) {
                adding.failed(&page, &format!("{e:#}"));
            }
        }));
    }
}

/// After asking. What is in the cloud stays there.
pub async fn forget(window: &Window, remote: &Remote) {
    let body = t!("Obsidra and rclone forget the sign-in to {service}. The files stay where they are.", service = remote.service());
    if !ui::confirm(window, &t!("Remove {name}?", name = remote.name), &body, t!("Remove")).await {
        return;
    }
    let name = remote.name.clone();
    let done = gio::spawn_blocking(move || cloud::remove(&name)).await;
    if let Ok(Err(e)) = done {
        window.toast(&format!("{e:#}"));
    }
    settings::update(|s| _ = s.hidden_places.remove(&format!("cloud:{}", remote.name)));
    _ = refresh().await;
}
