//! Servers that announce themselves on the local network, as they come in. Looked for only while the dialog is open.

use obsidra_core::{lang::tr, mark, t};
use crate::settings::{self, Server};
use crate::sidebar;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

const AVAHI: &str = "org.freedesktop.Avahi";
/// "Any" for interfaces and for IPv4 and IPv6.
const ANY: i32 = -1;
/// Set by avahi on what this computer itself offers.
const OWN: u32 = 8 | 16;

/// How a service announces itself, what a folder address of it starts with, its usual port, and its name for people.
const SERVICES: [(&str, &str, u16, &str); 6] = [
    ("_smb._tcp", "smb", 445, mark!("Windows share")),
    ("_sftp-ssh._tcp", "sftp", 22, "SSH (sftp)"),
    ("_nfs._tcp", "nfs", 2049, "NFS"),
    ("_webdavs._tcp", "davs", 443, "WebDAV"),
    ("_webdav._tcp", "dav", 80, mark!("WebDAV without encryption")),
    ("_ftp._tcp", "ftp", 21, "FTP"),
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Found {
    /// Interface, protocol, name, type and domain: what avahi needs to say where it is.
    Announced(i32, i32, String, String, String),
    /// An address that gvfs knows.
    Address(String),
}

enum News {
    New(String, usize, Found),
    Gone(String, usize),
    /// One of the ways to look has said all it knew.
    Settled,
}

/// The browsers that avahi keeps for us, until they are given back.
struct Search {
    bus: gio::DBusConnection,
    browsers: RefCell<Vec<String>>,
    _heard: gio::SignalSubscription,
}

impl Drop for Search {
    fn drop(&mut self) {
        for browser in self.browsers.take() {
            self.bus.call(Some(AVAHI), &browser, &format!("{AVAHI}.ServiceBrowser"), "Free", None, None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, |_| {});
        }
    }
}

async fn ask_avahi(bus: &gio::DBusConnection, method: &str, args: glib::Variant) -> Result<glib::Variant, glib::Error> {
    bus.call_future(Some(AVAHI), "/", &format!("{AVAHI}.Server"), method, Some(&args), None, gio::DBusCallFlags::NONE, 8000).await
}

/// None when there is no avahi.
async fn announced(tell: async_channel::Sender<News>) -> Option<Rc<Search>> {
    let bus = gio::bus_get_future(gio::BusType::System).await.ok()?;
    // Before the first question, so that no answer is missed. Avahi answers only those who asked.
    let heard = bus.subscribe_to_signal(Some(AVAHI), Some(&format!("{AVAHI}.ServiceBrowser")), None, None, None, gio::DBusSignalFlags::NONE, move |signal| {
        let args = signal.parameters;
        let news = match signal.signal_name {
            "ItemNew" => args.get::<(i32, i32, String, String, String, u32)>().filter(|a| a.5 & OWN == 0).and_then(|(card, protocol, name, kind, domain, _)| {
                let service = SERVICES.iter().position(|s| s.0 == kind)?;
                Some(News::New(name.clone(), service, Found::Announced(card, protocol, name, kind, domain)))
            }),
            "ItemRemove" => args.get::<(i32, i32, String, String, String, u32)>().and_then(|a| Some(News::Gone(a.2, SERVICES.iter().position(|s| s.0 == a.3)?))),
            "AllForNow" | "Failure" => Some(News::Settled),
            _ => None,
        };
        if let Some(news) = news {
            _ = tell.try_send(news);
        }
    });
    let search = Rc::new(Search { bus: bus.clone(), browsers: RefCell::default(), _heard: heard });
    for (kind, ..) in SERVICES {
        let browser = ask_avahi(&bus, "ServiceBrowserNew", (ANY, ANY, kind, "", 0u32).to_variant()).await.ok()?;
        search.browsers.borrow_mut().extend(browser.try_child_value(0).and_then(|p| p.str().map(str::to_owned)));
    }
    Some(search)
}

/// What gvfs finds by other means, which is Windows computers. None when it can't look at all.
async fn from_gvfs(tell: async_channel::Sender<News>) -> Option<()> {
    let all = gio::File::for_uri("network:///");
    let look = async {
        let list = all.enumerate_children_future("standard::name,standard::display-name,standard::target-uri", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await.ok()?;
        while let Some(info) = list.next_files_future(20, glib::Priority::DEFAULT).await.ok().filter(|f| !f.is_empty()) {
            for file in info {
                let Some(uri) = file.attribute_string("standard::target-uri").filter(|u| is_computer(u)) else { continue };
                _ = tell.try_send(News::New(file.display_name().into(), 0, Found::Address(uri.into())));
            }
        }
        Some(())
    };
    glib::future_with_timeout(Duration::from_secs(12), look).await.ok()?
}

/// "smb://HOST/", but not the list of all of them, nor what avahi says itself.
fn is_computer(uri: &str) -> bool {
    uri.strip_prefix("smb://").is_some_and(|host| !host.trim_matches('/').is_empty())
}

/// The folder a service says it is about: "path=/files" among its notes.
fn noted(notes: &[Vec<u8>], key: &str) -> String {
    let found = notes.iter().filter_map(|n| std::str::from_utf8(n).ok()).find_map(|n| n.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case(key)));
    found.map(|(_, v)| v.chars().filter(|c| !c.is_control()).take(500).collect()).unwrap_or_default()
}

/// Asks where it is, and gives the address of its folder.
async fn locate(found: &Found, service: usize) -> Result<String, String> {
    let (card, protocol, name, kind, domain) = match found {
        Found::Address(uri) => return Ok(uri.clone()),
        Found::Announced(card, protocol, name, kind, domain) => (card, protocol, name, kind, domain),
    };
    let gone = || t!("{name} does not answer any more.", name);
    let bus = gio::bus_get_future(gio::BusType::System).await.map_err(|_| gone())?;
    let reply = ask_avahi(&bus, "ResolveService", (*card, *protocol, name, kind, domain, ANY, 0u32).to_variant()).await.map_err(|_| gone())?;
    let at = |i: usize| reply.try_child_value(i);
    let text = |i: usize| at(i).and_then(|v| v.str().map(str::to_owned));
    let (host, address) = (text(5).ok_or_else(gone)?, text(7).ok_or_else(gone)?);
    let port = at(8).and_then(|v| v.get::<u16>()).ok_or_else(gone)?;
    let notes = at(9).and_then(|v| v.get::<Vec<Vec<u8>>>()).unwrap_or_default();
    // Names in .local only work where the system knows how to look them up.
    let known = glib::future_with_timeout(Duration::from_secs(2), gio::Resolver::default().lookup_by_name_future(&host)).await;
    let host = if matches!(known, Ok(Ok(_))) { host } else { address };
    let (_, scheme, usual, _) = SERVICES[service];
    Ok(crate::connect::uri(scheme, &host, &noted(&notes, "u"), (port != usual).then_some(port), &noted(&notes, "path")))
}

/// The shares of a Windows computer. Which ones there are is asked first, since only a share can be a folder.
async fn shares(window: &Window, uri: &str) -> Result<Vec<(String, String)>, String> {
    let computer = gio::File::for_uri(uri);
    let ask = gtk::MountOperation::new(Some(window));
    match computer.mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&ask)).await {
        Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => return Err(t!("Windows shares need the package gvfs-smb, which is not installed.").into()),
        Err(e) if !e.matches(gio::IOErrorEnum::AlreadyMounted) => return Err(e.message().into()),
        _ => {}
    }
    let list = computer.enumerate_children_future("standard::name,standard::display-name,standard::target-uri", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await.map_err(|e| e.message().to_owned())?;
    let mut all = vec![];
    while let Some(files) = list.next_files_future(50, glib::Priority::DEFAULT).await.ok().filter(|f| !f.is_empty()) {
        for file in files {
            let at = file.attribute_string("standard::target-uri").map_or_else(|| computer.child(file.name()).uri().into(), String::from);
            all.push((file.display_name().to_string(), at));
        }
    }
    // C$ and the like are for administrators.
    all.retain(|(name, _)| !name.ends_with('$'));
    all.sort_by_key(|(name, _)| name.to_lowercase());
    Ok(all)
}

/// The page of the dialog, and what stops looking.
pub fn page(window: &Window, pages: &adw::NavigationView, leave: Rc<dyn Fn()>) -> (gtk::Widget, impl Fn() + 'static) {
    let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let head = gtk::Box::builder().spacing(8).build();
    head.append(&gtk::Label::builder().label(t!("In this network")).xalign(0.0).hexpand(true).css_classes(["heading"]).build());
    let looking = gtk::Label::builder().label(t!("Looking…")).css_classes(["soft", "caption"]).valign(gtk::Align::End).build();
    head.append(&looking);
    head.set_margin_bottom(8);
    all.append(&head);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let empty = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).css_classes(["send-empty"]).build();
    empty.append(&gtk::Image::builder().icon_name("network-server-symbolic").pixel_size(28).margin_bottom(6).css_classes(["soft"]).build());
    let nobody = gtk::Label::builder().label(t!("No server yet")).css_classes(["heading"]).build();
    let hint = gtk::Label::builder().label(t!("Servers and computers that share files in the same network show up here.")).wrap(true).justify(gtk::Justification::Center).css_classes(["soft", "caption"]).build();
    empty.append(&nobody);
    empty.append(&hint);
    list.set_placeholder(Some(&empty));
    all.append(&list);

    let (tell, news) = async_channel::unbounded();
    let search: Rc<RefCell<Option<Rc<Search>>>> = Rc::default();
    let over = Rc::new(Cell::new(false));
    glib::spawn_future_local(glib::clone!(#[weak] looking, #[weak] nobody, #[weak] hint, #[strong] search, #[strong] over, #[strong] tell, async move {
        let found = announced(tell.clone()).await;
        let by_avahi = found.is_some();
        if over.get() {
            return;
        }
        search.replace(found);
        // It has its say through the channel; without it there is only gvfs to wait for.
        if !by_avahi {
            for _ in SERVICES {
                _ = tell.try_send(News::Settled);
            }
        }
        let by_gvfs = from_gvfs(tell.clone()).await.is_some();
        _ = tell.try_send(News::Settled);
        if !by_avahi && !by_gvfs {
            looking.set_visible(false);
            nobody.set_label(t!("Can't look for servers"));
            hint.set_label(t!("Start the service avahi, or install gvfs, to see servers here. You can always type an address."));
        }
    }));
    glib::spawn_future_local(glib::clone!(#[weak] window, #[weak] pages, #[weak] list, #[weak] looking, async move {
        // By name for people and kind of service, so that one with two network cards is there once.
        let mut rows: BTreeMap<(String, usize), adw::ActionRow> = BTreeMap::new();
        let mut waiting = SERVICES.len() + 1;
        while let Ok(news) = news.recv().await {
            match news {
                News::New(name, service, found) => {
                    let key = (name.clone(), service);
                    if rows.contains_key(&key) || rows.len() >= 500 {
                        continue;
                    }
                    let row = adw::ActionRow::builder().use_markup(false).activatable(true).build();
                    // The name comes from the network, and is never markup.
                    row.set_title(&name.replace(char::is_control, " "));
                    row.set_subtitle(tr(SERVICES[service].3));
                    row.add_prefix(&gtk::Image::from_icon_name(if service == 0 { "computer-symbolic" } else { "network-server-symbolic" }));
                    row.add_suffix(&gtk::Image::builder().icon_name("go-next-symbolic").css_classes(["soft"]).tooltip_text(t!("Connect")).build());
                    row.connect_activated(glib::clone!(#[weak] window, #[weak] pages, #[strong] leave, move |row| {
                        glib::spawn_future_local(choose(window, pages, row.clone(), name.clone(), service, found.clone(), leave.clone()));
                    }));
                    rows.insert(key.clone(), row.clone());
                    let place = rows.keys().position(|k| *k == key).unwrap_or(0);
                    list.insert(&row, place as i32);
                }
                News::Gone(name, service) => if let Some(row) = rows.remove(&(name, service)) { list.remove(&row) },
                News::Settled => waiting = waiting.saturating_sub(1),
            }
            if waiting == 0 {
                looking.set_visible(false);
            }
        }
    }));
    let stop = move || {
        over.set(true);
        search.take();
        tell.close();
    };
    (all.upcast(), stop)
}

async fn choose(window: Window, pages: adw::NavigationView, row: adw::ActionRow, name: String, service: usize, found: Found, leave: Rc<dyn Fn()>) {
    row.set_sensitive(false);
    let about = row.subtitle();
    row.set_subtitle(t!("Asking where it is…"));
    let at = locate(&found, service).await;
    let list = match &at {
        Ok(uri) if service == 0 => {
            row.set_subtitle(t!("Asking what it shares…"));
            Some(shares(&window, uri).await)
        }
        _ => None,
    };
    row.set_sensitive(true);
    row.set_subtitle(about.as_deref().unwrap_or_default());
    // The dialog may be closed by now.
    if !pages.is_mapped() {
        return;
    }
    match (at, list) {
        (Err(why), _) | (_, Some(Err(why))) => row.set_subtitle(&why),
        (Ok(uri), None) => {
            leave();
            open(&window, &name, uri);
        }
        (_, Some(Ok(list))) => {
            let group = adw::PreferencesGroup::new();
            if list.is_empty() {
                group.set_description(Some(t!("This computer shares no folders.")));
            }
            for (share, uri) in list {
                let row = adw::ActionRow::builder().use_markup(false).title(&share).activatable(true).build();
                row.add_prefix(&gtk::Image::from_icon_name("folder-remote-symbolic"));
                row.add_suffix(&gtk::Image::builder().icon_name("go-next-symbolic").css_classes(["soft"]).tooltip_text(t!("Open")).build());
                let title = format!("{share}, {name}");
                row.connect_activated(glib::clone!(#[weak] window, #[strong] leave, move |_| {
                    leave();
                    open(&window, &title, uri.clone());
                }));
                group.add(&row);
            }
            pages.push(&crate::ui::sheet(&name, &crate::ui::column(&group)));
        }
    }
}

/// Goes there, and keeps it in the sidebar.
fn open(window: &Window, name: &str, uri: String) {
    let server = Server { name: name.into(), uri: uri.clone() };
    settings::update(|s| if !s.servers.iter().any(|known| known.uri == server.uri) { s.servers.push(server) });
    sidebar::connect(window, uri, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_and_addresses() {
        let notes = [b"path=/files/me".to_vec(), b"U=ada\n".to_vec(), vec![0xff], b"flag".to_vec()];
        assert_eq!((noted(&notes, "path").as_str(), noted(&notes, "u").as_str(), noted(&notes, "p").as_str()), ("/files/me", "ada", ""));
        assert!(is_computer("smb://NAS/") && !is_computer("smb:///") && !is_computer("dns-sd://x._smb._tcp"));
    }
}
