//! `obsidra --search-service`: answers the search of the desktop, in KDE's launcher (org.kde.krunner1) and GNOME's
//! overview (org.gnome.Shell.SearchProvider2). D-Bus starts it, it needs no display, and it ends when nobody asks.
//! What is chosen is opened by Obsidra itself.

use crate::{connect, places, session, settings};
use gtk::prelude::*;
use gtk::{gio, glib};
use obsidra_core::{list, recent};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const NAME: &str = "io.github.maremon7415.Obsidra.Search";
const APP_PATH: &str = "/io/github/maremon7415/Obsidra";
const RUNNER_PATH: &str = "/runner";
const SHELL_PATH: &str = "/io/github/maremon7415/Obsidra/Search";
const XML: &str = r#"<node><interface name="org.kde.krunner1">
  <method name="Actions"><arg name="actions" type="a(sss)" direction="out"/></method>
  <method name="Config"><arg name="config" type="a{sv}" direction="out"/></method>
  <method name="Match"><arg name="query" type="s" direction="in"/><arg name="matches" type="a(sssida{sv})" direction="out"/></method>
  <method name="Run"><arg name="matchId" type="s" direction="in"/><arg name="actionId" type="s" direction="in"/></method>
  <method name="SetActivationToken"><arg name="token" type="s" direction="in"/></method>
  <method name="Teardown"/>
</interface><interface name="org.gnome.Shell.SearchProvider2">
  <method name="GetInitialResultSet"><arg type="as" name="terms" direction="in"/><arg type="as" name="results" direction="out"/></method>
  <method name="GetSubsearchResultSet"><arg type="as" name="previous_results" direction="in"/><arg type="as" name="terms" direction="in"/><arg type="as" name="results" direction="out"/></method>
  <method name="GetResultMetas"><arg type="as" name="identifiers" direction="in"/><arg type="aa{sv}" name="metas" direction="out"/></method>
  <method name="ActivateResult"><arg type="s" name="identifier" direction="in"/><arg type="as" name="terms" direction="in"/><arg type="u" name="timestamp" direction="in"/></method>
  <method name="LaunchSearch"><arg type="as" name="terms" direction="in"/><arg type="u" name="timestamp" direction="in"/></method>
</interface></node>"#;

const IDLE: u32 = 30;
const HITS: usize = 12;
/// Recent files looked at.
const RECENT: usize = 300;
/// Longer than anyone types, and long enough for a paste to be ignored.
const LETTERS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
struct Hit {
    uri: String,
    name: String,
    /// The folder it is in, or the address.
    about: String,
    folder: bool,
    /// 0 to 1.
    fits: f64,
}

/// How well a name fits what was typed: every word has to be in it.
fn fits(name: &str, words: &[String]) -> Option<f64> {
    let name = name.to_lowercase();
    let one = |word: &String| {
        let at = name.find(word.as_str())?;
        let begins = name[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        Some(if name == *word { 1.0 } else if at == 0 { 0.9 } else if begins { 0.75 } else { 0.5 })
    };
    let all: Option<Vec<f64>> = words.iter().map(one).collect();
    all.filter(|a| !a.is_empty()).map(|a| a.iter().sum::<f64>() / a.len() as f64)
}

/// Everything the desktop's search can find. Runs on a worker.
///
/// shortcut: knows recent files, pinned and visited folders and servers only. The search index belongs here: add its
/// hits for `words` to `found`, best first, and nothing else has to change.
fn find(query: &str, pins: Vec<PathBuf>, visited: Vec<PathBuf>, servers: Vec<settings::Server>) -> Vec<Hit> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(Into::into).collect();
    let mut found: Vec<Hit> = vec![];
    let mut add = |path: &Path, folder: bool, bonus: f64| {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        if let (Some(fits), Ok(uri)) = (fits(&name, &words), glib::filename_to_uri(path, None)) {
            let about = path.parent().map(places::short).unwrap_or_default();
            found.push(Hit { uri: uri.into(), name: name.into_owned(), about, folder, fits: (fits + bonus).min(1.0) });
        }
    };
    for (folders, bonus) in [(pins, 0.05), (visited, 0.0)] {
        // Only what fits is looked at on the disk: a pin may be on a drive that is asleep.
        for path in folders.iter().filter(|p| p.file_name().is_some_and(|n| fits(&n.to_string_lossy(), &words).is_some())) {
            if path.is_dir() {
                add(path, true, bonus);
            }
        }
    }
    recent::files(RECENT).iter().for_each(|(e, _)| add(&e.path(), false, 0.0));
    for server in servers {
        if let Some(fits) = fits(&server.name, &words) {
            found.push(Hit { uri: server.uri.clone(), name: server.name, about: server.uri, folder: true, fits });
        }
    }
    // The sort is stable, so newer comes first among equals.
    found.sort_by(|a, b| b.fits.total_cmp(&a.fits));
    let mut seen = std::collections::HashSet::new();
    found.retain(|h| seen.insert(h.uri.clone()));
    found.truncate(HITS);
    found
}

struct Service {
    lines: glib::MainLoop,
    idle: RefCell<Option<glib::SourceId>>,
    /// A search still waits for a disk. Until it comes back there are no others.
    busy: Rc<Cell<bool>>,
    /// Lets the window come to the front on Wayland. KDE sends it right before `Run`.
    token: RefCell<Option<String>>,
}

pub fn run() -> glib::ExitCode {
    let lines = glib::MainLoop::new(None, false);
    let service = Rc::new(Service { lines: lines.clone(), idle: RefCell::default(), busy: Rc::default(), token: RefCell::default() });
    service.rest();
    let node = gio::DBusNodeInfo::for_xml(XML).expect("valid interface XML");
    let owned = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::NONE,
        move |bus, _| {
            for (path, name) in [(RUNNER_PATH, "org.kde.krunner1"), (SHELL_PATH, "org.gnome.Shell.SearchProvider2")] {
                let interface = node.lookup_interface(name).expect("described above");
                let service = service.clone();
                let done = bus.register_object(path, &interface).method_call(move |bus, _, _, _, method, args, call| {
                    service.rest();
                    let (service, method) = (service.clone(), method.to_owned());
                    glib::spawn_future_local(async move {
                        let answer = service.answer(&bus, &method, &args).await;
                        call.return_value(answer.as_ref());
                    });
                }).build();
                if let Err(e) = done {
                    eprintln!("obsidra: the desktop's search can't ask us: {e}");
                }
            }
        },
        |_, _| {},
        glib::clone!(#[strong] lines, move |_, _| {
            eprintln!("obsidra: the search service needs a session bus, and there can only be one");
            lines.quit();
        }),
    );
    lines.run();
    gio::bus_unown_name(owned);
    glib::ExitCode::SUCCESS
}

impl Service {
    fn rest(self: &Rc<Self>) {
        let timer = glib::timeout_add_seconds_local_once(IDLE, glib::clone!(#[weak(rename_to = service)] self, move || {
            service.idle.take();
            service.lines.quit();
        }));
        if let Some(old) = self.idle.replace(Some(timer)) {
            old.remove();
        }
    }

    async fn search(&self, query: &str) -> Vec<Hit> {
        if query.trim().is_empty() || query.len() > LETTERS || self.busy.replace(true) {
            return vec![];
        }
        settings::refresh();
        let (now, query, busy) = (settings::get(), query.to_owned(), self.busy.clone());
        let work = gio::spawn_blocking(move || find(&query, now.bookmarks, session::folders_on_disk(), now.servers));
        let (send, found) = async_channel::bounded(1);
        glib::spawn_future_local(async move {
            let found = work.await;
            busy.set(false);
            let _ = send.try_send(found.unwrap_or_default());
        });
        glib::future_with_timeout(Duration::from_secs(1), found.recv()).await.ok().and_then(Result::ok).unwrap_or_default()
    }

    async fn answer(self: &Rc<Self>, bus: &gio::DBusConnection, method: &str, args: &glib::Variant) -> Option<glib::Variant> {
        let text = |i: usize| args.child_value(i).get::<String>().unwrap_or_default();
        let list = |i: usize| args.child_value(i).get::<Vec<String>>().unwrap_or_default();
        match method {
            "Actions" => Some((vec![("reveal", "Show in its folder", "document-open-folder")],).to_variant()),
            "Config" => {
                let config = glib::VariantDict::new(None);
                config.insert("MinLetterCount", 2i32);
                Some(glib::Variant::tuple_from_iter([config.end()]))
            }
            "Match" => {
                let found: Vec<glib::Variant> = self.search(&text(0)).await.iter().map(|hit| {
                    let more = glib::VariantDict::new(None);
                    more.insert("subtext", hit.about.as_str());
                    more.insert("category", if hit.folder { "Folders" } else { "Recent files" });
                    more.insert("urls", vec![hit.uri.as_str()]);
                    let actions: &[&str] = if hit.folder { &[] } else { &["reveal"] };
                    more.insert("actions", actions);
                    // 30 is "possible", 100 "exact": below programs of that name.
                    let kind = if hit.fits >= 1.0 { 70i32 } else { 30 };
                    glib::Variant::tuple_from_iter([hit.uri.to_variant(), hit.name.to_variant(), icon(hit, true).to_variant(), kind.to_variant(), hit.fits.to_variant(), more.end()])
                }).collect();
                let kind = glib::VariantTy::new("(sssida{sv})").expect("a valid type");
                Some(glib::Variant::tuple_from_iter([glib::Variant::array_from_iter_with_type(kind, found)]))
            }
            "SetActivationToken" => {
                self.token.replace(Some(text(0)));
                None
            }
            "Run" => {
                self.launch(bus, text(0), text(1) == "reveal").await;
                None
            }
            "GetInitialResultSet" | "GetSubsearchResultSet" => {
                let words = list(if method == "GetInitialResultSet" { 0 } else { 1 }).join(" ");
                Some((self.search(&words).await.into_iter().map(|h| h.uri).collect::<Vec<_>>(),).to_variant())
            }
            "GetResultMetas" => {
                let metas: Vec<glib::Variant> = list(0).iter().take(HITS).map(|uri| {
                    let path = glib::filename_from_uri(uri).ok().map(|f| f.0);
                    let name = path.as_ref().and_then(|p| p.file_name()).map_or_else(|| uri.clone(), |n| n.to_string_lossy().into_owned());
                    let about = path.as_ref().and_then(|p| p.parent()).map(places::short).unwrap_or_default();
                    // No look at the disk here: a name without an ending is most likely a folder.
                    let folder = path.as_ref().is_none_or(|p| p.extension().is_none());
                    let meta = glib::VariantDict::new(None);
                    meta.insert("id", uri.as_str());
                    meta.insert("gicon", icon(&Hit { uri: uri.clone(), name: name.clone(), about: String::new(), folder, fits: 0.0 }, false));
                    meta.insert("name", name);
                    meta.insert("description", about);
                    meta.end()
                }).collect();
                Some(glib::Variant::tuple_from_iter([glib::Variant::array_from_iter_with_type(glib::VariantTy::VARDICT, metas)]))
            }
            "ActivateResult" => {
                self.launch(bus, text(0), false).await;
                None
            }
            "LaunchSearch" => {
                self.app(bus, "ActivateAction", ("search", vec![list(0).join(" ").to_variant()]).to_variant()).await;
                None
            }
            _ => None,
        }
    }

    /// Folders and servers open in Obsidra, files in the app they belong to.
    async fn launch(self: &Rc<Self>, bus: &gio::DBusConnection, uri: String, reveal: bool) {
        let path = glib::filename_from_uri(&uri).ok().map(|f| f.0);
        let Some(path) = path else {
            // An address, and only one we would connect to anyway.
            if uri.split_once("://").is_some_and(|(scheme, _)| connect::knows(scheme)) {
                self.app(bus, "Open", (vec![uri],).to_variant()).await;
            }
            return;
        };
        let look = path.clone();
        let folder = gio::spawn_blocking(move || list::entry_for(&look).map(|e| e.is_dir())).await.ok().flatten();
        match folder {
            _ if reveal => self.app(bus, "ActivateAction", ("reveal", vec![uri.to_variant()]).to_variant()).await,
            Some(false) => {
                let context = gio::AppLaunchContext::new();
                if let Some(token) = self.token.take() {
                    context.setenv("XDG_ACTIVATION_TOKEN", token);
                }
                if gio::AppInfo::launch_default_for_uri_future(&uri, Some(&context)).await.is_err() {
                    self.app(bus, "ActivateAction", ("reveal", vec![uri.to_variant()]).to_variant()).await;
                }
            }
            _ => self.app(bus, "Open", (vec![uri],).to_variant()).await,
        }
    }

    /// Calls the app, which D-Bus starts when it does not run yet.
    async fn app(&self, bus: &gio::DBusConnection, method: &str, args: glib::Variant) {
        let about = glib::VariantDict::new(None);
        if let Some(token) = self.token.take() {
            about.insert("activation-token", token.as_str());
            about.insert("desktop-startup-id", token);
        }
        let args = glib::Variant::tuple_from_iter(args.iter().chain([about.end()]));
        if let Err(e) = bus.call_future(Some(crate::APP_ID), APP_PATH, "org.freedesktop.Application", method, Some(&args), None, gio::DBusCallFlags::NONE, 20_000).await {
            eprintln!("obsidra: the window could not be opened: {e}");
        }
    }
}

/// The desktop draws it, so the name comes from the desktop's icons. KDE takes one name, GNOME a list.
fn icon(hit: &Hit, one: bool) -> String {
    let icon = if hit.folder { gio::ThemedIcon::new("folder").upcast() } else { gio::content_type_get_icon(&gio::content_type_guess(Some(&hit.name), None::<&[u8]>).0) };
    let first = icon.downcast_ref::<gio::ThemedIcon>().and_then(|t| t.names().first().cloned()).filter(|_| one);
    first.or_else(|| gio::prelude::IconExt::to_string(&icon)).unwrap_or_else(|| "text-x-generic".into()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_counts() {
        let of = |name: &str, typed: &str| fits(name, &typed.split(' ').map(str::to_lowercase).collect::<Vec<_>>());
        assert!(of("Holiday photos", "photos hol").is_some() && of("Holiday photos", "photos x").is_none());
        assert!(of("notes.txt", "notes") > of("my notes.txt", "notes") && of("my notes.txt", "notes") > of("keynotes", "notes"));
        assert_eq!(of("Notes", "notes"), Some(1.0));
        assert!(of("ছবি", "ছ").is_some() && fits("a", &[]).is_none());
    }

    #[test]
    fn pins_come_first_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("zebra one"), dir.path().join("zebra two"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let server = settings::Server { name: "zebra".into(), uri: "sftp://z".into() };
        let found = find("Zebra", vec![b.clone(), dir.path().join("zebra gone")], vec![a, b], vec![server]);
        assert_eq!(found.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["zebra", "zebra two", "zebra one"]);
    }
}
