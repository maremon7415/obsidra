//! Files that are more than their text or bytes: letters, calendars, contacts, databases, packages, torrents,
//! programs, certificates, 3D models and palettes. The window and the quick look show the same reader; the quick look has no frame.

mod about;
mod calendar;
pub(in crate::viewer) mod colours;
mod contacts;
mod database;
mod font;
mod letter;
mod model;
mod package;
mod torrent;
mod tree;

use super::{Frame, Group, Kind, Reader, office};
use crate::chooser::{self, Ask, What};
use crate::icons;
use crate::ui;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use obsidra_core::doc::Trouble;
use obsidra_core::{archive, ops, t, text, tn};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

type Make = fn(Weak<Frame>, PathBuf) -> Rc<dyn Reader>;

const fn kind(ends: &'static [&'static str], mimes: &'static [&'static str], make: fn(&Rc<Frame>, &Arc<obsidra_core::Entry>) -> Rc<dyn Reader>) -> Kind {
    Kind { group: Group::Documents, ends, mimes, make }
}

pub const KINDS: &[Kind] = &[
    kind(&["eml", "mbox"], &["message/rfc822", "application/mbox"], |f, _| letter::make(Rc::downgrade(f), f.path())),
    kind(&["ics", "ical", "ifb", "icalendar"], &["text/calendar"], |f, _| calendar::make(Rc::downgrade(f), f.path())),
    kind(&["vcf", "vcard"], &["text/vcard"], |f, _| contacts::make(Rc::downgrade(f), f.path())),
    kind(&["db", "db3", "sqlite", "sqlite3", "sqlitedb"], &["application/vnd.sqlite3", "application/x-sqlite3"], |f, _| database::make(Rc::downgrade(f), f.path())),
    // "pkg.tar" stands for all endings of Arch.
    kind(&["deb", "rpm", "apk", "appimage", "flatpakref", "pkg.tar"], &["application/vnd.debian.binary-package", "application/x-rpm", "application/vnd.android.package-archive", "application/vnd.appimage", "application/vnd.flatpak.ref"], |f, _| package::make(Rc::downgrade(f), f.path())),
    kind(&["torrent"], &["application/x-bittorrent"], |f, _| torrent::make(Rc::downgrade(f), f.path())),
    kind(
        &["so", "o", "ko", "pem", "crt", "cer", "der", "csr", "p7b", "p7c", "pub", "key", "wasm", "pyc", "parquet", "srt", "vtt", "ass", "ssa"],
        // Scripts count as programs by their type, and are for reading.
        &["=application/x-executable", "=application/x-pie-executable", "application/x-sharedlib", "application/x-object", "application/x-core", "application/pkix-cert", "application/x-x509-ca-cert", "application/pkcs10", "application/pkcs7-mime", "application/wasm", "application/vnd.apache.parquet"],
        |f, _| about::make(Rc::downgrade(f), f.path()),
    ),
    kind(obsidra_core::kinds::model::ENDS, &["model/stl", "model/3mf", "model/obj", "model/gltf-binary", "model/gltf+json"], |f, _| model::make(Rc::downgrade(f), f.path())),
    kind(obsidra_core::palette::ENDS, &["application/x-gimp-palette"], |f, _| colours::make(Rc::downgrade(f), f.path())),
];

/// The quick look has a lighter way to show these.
pub const FONTS: &[Kind] = &[kind(obsidra_core::font::ENDS, &["font/", "application/vnd.ms-opentype", "application/x-font-ttf", "application/x-font-otf"], |f, _| font::make(Rc::downgrade(f), f.path()))];

/// The same as `KINDS` in the same order, for a quick look.
const MADE: &[Make] = &[letter::make, calendar::make, contacts::make, database::make, package::make, torrent::make, about::make, model::make, colours::make];

/// Whether one of the readers here shows it.
pub fn knows(name: &str, mime: &str) -> bool {
    of(name, mime).is_some()
}

/// The same after a look into the file: many are called ".db" and are something else.
pub fn fits(entry: &obsidra_core::Entry, mime: &str) -> bool {
    entry.size > 0 && super::kind_of(&entry.display_name(), mime).filter(|k| KINDS.iter().any(|o| o.ends == k.ends)).is_some_and(|k| !k.ends.contains(&"sqlite") || obsidra_core::kinds::database::is_database(&entry.path()))
}

fn of(name: &str, mime: &str) -> Option<Make> {
    let found = super::kind_of(name, mime)?;
    KINDS.iter().position(|k| k.ends == found.ends).map(|i| MADE[i])
}

/// The file without a window of its own, and what goes on to its next letter, contact or table.
pub fn glance(name: &str, mime: &str, path: PathBuf) -> Option<(gtk::Widget, crate::preview::Turn)> {
    let reader = of(name, mime)?(Weak::new(), path);
    let weak = Rc::downgrade(&reader);
    Some((office::hold(reader), Rc::new(move |by| if let Some(r) = weak.upgrade() { r.turn(by) })))
}

// ---- reading

/// Where a reader puts its page once it is there. A small file comes before anyone needs to be told to wait.
fn stage() -> gtk::Stack {
    let stage = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).hexpand(true).vexpand(true).build();
    stage.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("empty"));
    stage.add_named(&gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).build(), Some("wait"));
    glib::timeout_add_local_once(Duration::from_millis(250), glib::clone!(#[weak] stage, move || if stage.visible_child_name().as_deref() == Some("empty") {
        stage.set_visible_child_name("wait");
    }));
    stage
}

/// Shows a page on the stage, in place of the one before.
fn put(stage: &gtk::Stack, page: &impl IsA<gtk::Widget>) {
    if let Some(old) = stage.child_by_name("page") {
        stage.remove(&old);
    }
    stage.add_named(page, Some("page"));
    stage.set_visible_child(page);
}

/// Does the work away from the interface and hands over what came of it.
fn read<T: Send + 'static>(work: impl FnOnce() -> Result<T, Trouble> + Send + 'static, then: impl FnOnce(Result<T, Trouble>) + 'static) {
    glib::spawn_future_local(async move {
        let made = gio::spawn_blocking(work).await;
        then(made.unwrap_or(Err(Trouble::Damaged)));
    });
}

// ---- pieces of a page

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(spacing).build()
}

fn words(text: &str, classes: &[&str]) -> gtk::Label {
    // A hyphen in an address would be taken for a part of it.
    let plain = pango::AttrList::new();
    plain.insert(pango::AttrInt::new_insert_hyphens(false));
    gtk::Label::builder().label(text).attributes(&plain).xalign(0.0).yalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).css_classes(classes.to_vec()).build()
}

/// A page that scrolls, as wide as is good to read.
fn scrolled(content: &impl IsA<gtk::Widget>, width: i32) -> gtk::ScrolledWindow {
    content.add_css_class("kind-page");
    let clamp = adw::Clamp::builder().maximum_size(width).child(content).build();
    gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).vexpand(true).build()
}

/// The first letters of a name on a disc, in a colour that stays with the name.
fn initials(name: &str, px: i32) -> gtk::Label {
    let mut letters = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric()));
    let (first, last) = (letters.next(), letters.next_back());
    let text: String = first.into_iter().chain(last).flat_map(char::to_uppercase).collect();
    let colour = name.bytes().fold(7u32, |n, b| n.wrapping_mul(31).wrapping_add(b as u32)) % 6;
    let label = gtk::Label::builder().label(if text.is_empty() { "?" } else { &text }).width_request(px).height_request(px).halign(gtk::Align::Center).valign(gtk::Align::Center).css_classes(["initials", &format!("ink-{colour}")]).build();
    label.set_accessible_role(gtk::AccessibleRole::Presentation);
    let attributes = pango::AttrList::new();
    attributes.insert(pango::AttrSize::new_size_absolute((px as f64 * 0.38) as i32 * pango::SCALE));
    label.set_attributes(Some(&attributes));
    label
}

/// Puts something on the clipboard and says so.
fn copy(on: &impl IsA<gtk::Widget>, frame: &Weak<Frame>, text: &str) {
    on.clipboard().set_text(text);
    if let Some(frame) = frame.upgrade() {
        // The first of several lines tells which it was.
        let line = text.lines().next().unwrap_or_default();
        let short: String = line.chars().take(48).collect();
        frame.toast(&t!("Copied “{text}”", text = if short.len() < text.len() { format!("{short}…") } else { short }));
    }
}

/// A line of a card: what it is, and its value, which a click copies.
fn fact(frame: &Weak<Frame>, name: &str, value: &str) -> gtk::Button {
    let line = gtk::Box::builder().spacing(12).build();
    line.append(&gtk::Label::builder().label(name).xalign(0.0).yalign(0.0).valign(gtk::Align::Start).width_chars(12).max_width_chars(16).wrap(true).css_classes(["soft"]).build());
    let label = words(value, &[]);
    label.set_hexpand(true);
    label.set_valign(gtk::Align::Start);
    line.append(&label);
    let mark = gtk::Image::builder().icon_name("edit-copy-symbolic").css_classes(["copy-mark"]).valign(gtk::Align::Start).build();
    line.append(&mark);
    let button = gtk::Button::builder().child(&line).css_classes(["flat", "fact"]).tooltip_text(t!("Copy")).build();
    button.update_property(&[gtk::accessible::Property::Label(&format!("{name}: {value}"))]);
    let (frame, value) = (frame.clone(), value.to_owned());
    button.connect_clicked(move |b| copy(b, &frame, &value));
    button
}

/// Text whose addresses can be clicked. They open in the browser once the user agreed.
fn linked(frame: &Weak<Frame>, text: &str, classes: &[&str]) -> gtk::Label {
    static LINK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"https?://[^\s<>"]+[^\s<>".,;:!?)']"#).expect("is well written"));
    let label = words("", classes);
    let (mut markup, mut at) = (String::new(), 0);
    for m in LINK.find_iter(text) {
        let link = glib::markup_escape_text(m.as_str());
        markup.push_str(&glib::markup_escape_text(&text[at..m.start()]));
        markup.push_str(&format!("<a href=\"{link}\">{link}</a>"));
        at = m.end();
    }
    markup.push_str(&glib::markup_escape_text(&text[at..]));
    label.set_markup(&markup);
    let frame = frame.clone();
    label.connect_activate_link(move |_, link| {
        if let Some(frame) = frame.upgrade() {
            office::pages::open_link(&frame, link);
        }
        glib::Propagation::Stop
    });
    label
}

/// The beginning of a text, and a button that shows the rest.
fn long(frame: &Weak<Frame>, text: &str) -> gtk::Box {
    // Not by the label: it counts the lines of each paragraph on its own.
    let end = text.char_indices().nth(320).map(|c| text[..c.0].rfind(char::is_whitespace).unwrap_or(c.0)).into_iter().chain(text.match_indices('\n').nth(3).map(|m| m.0)).min();
    let all = column(0);
    all.append(&linked(frame, end.map_or(text, |e| &text[..e]), &["event-about"]));
    if end.is_some() {
        let more = gtk::Button::builder().label(t!("Show all")).halign(gtk::Align::Start).css_classes(["flat", "more"]).build();
        let (frame, whole) = (frame.clone(), text.to_owned());
        more.connect_clicked(glib::clone!(#[weak] all, move |more| {
            if let Some(short) = all.first_child() {
                all.remove(&short);
            }
            all.prepend(&linked(&frame, &whole, &["event-about"]));
            more.set_visible(false);
        }));
        all.append(&more);
    }
    all
}

/// Most of a window further, in the quick look, where the list itself has no keys.
fn scroll_page(on: &impl IsA<gtk::Scrollable>, by: i32) {
    if let Some(at) = on.vadjustment() {
        at.set_value(at.value() + at.page_size() * 0.9 * by as f64);
    }
}

// ---- files that lie inside of others

/// Opens a private copy, here or in the app for it. It is never run.
fn open_inside(frame: &Rc<Frame>, name: &str, bytes: Arc<[u8]>) {
    let (frame, name) = (frame.clone(), name.to_owned());
    glib::spawn_future_local(async move {
        let made = gio::spawn_blocking(move || {
            let path = archive::cache_file(&name, &bytes).ok()?;
            obsidra_core::list::entry_for(&path)
        });
        let Some(entry) = made.await.ok().flatten() else { return frame.toast(t!("This file could not be opened")) };
        let mime = crate::pane::content_type(entry.path()).await;
        if let (Some(_), Some(app)) = (super::opens(&entry.display_name(), &mime), frame.window.application()) {
            return super::open_some(&app, Arc::new(entry), vec![], false);
        }
        match gio::AppInfo::default_for_type(&mime, false) {
            Some(app) => if let Err(why) = crate::pane::start_app(&frame.window, &app, vec![entry.path()]).await {
                frame.toast(&why);
            },
            None => crate::pane::app_dialog(frame.window.upcast_ref(), vec![entry.path()], &mime),
        }
    });
}

/// Saves one file under a name the user chooses, or several in a folder, where nothing is replaced.
fn save_inside(frame: &Rc<Frame>, files: Vec<(String, Arc<[u8]>)>) {
    let frame = frame.clone();
    glib::spawn_future_local(async move {
        let one = files.len() == 1;
        let ask = Ask { what: if one { What::Save } else { What::Folder }, title: if one { t!("Save as") } else { t!("Save the files in") }.into(), name: files.first().filter(|_| one).map(|f| f.0.clone().into()), app: "obsidra:view".into(), ..Ask::default() };
        let Some(to) = chooser::ask(&frame.window, ask).await.and_then(|a| a.path()) else { return };
        let count = files.len();
        let shown = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let saved = gio::spawn_blocking(move || {
            let write = |path: &std::path::Path, bytes: &[u8]| text::save(path, bytes, None, &|| Ok(())).map(|_| ()).map_err(|e| match e { text::Refused::Failed(e) => e, _ => std::io::Error::other("") });
            for (name, bytes) in &files {
                let path = if one { to.clone() } else { to.join(name) };
                let taken = !one && path.symlink_metadata().is_ok();
                write(&if taken { ops::names::free(&path, false, false, |_| false) } else { path }, bytes)?;
            }
            Ok::<_, std::io::Error>(())
        });
        match saved.await {
            Ok(Ok(())) if one => frame.toast(&t!("Saved as “{name}”", name = shown)),
            Ok(Ok(())) => frame.toast(&tn!("Saved {n} file in “{folder}”", "Saved {n} files in “{folder}”", n = count, folder = shown)),
            Ok(Err(e)) => frame.toast(&t!("Not everything was saved. {why}", why = ops::explain(&e))),
            Err(_) => frame.toast(t!("Something went wrong.")),
        }
    });
}

// ---- the list at the side

/// A row of the list at the side.
#[derive(Default)]
struct Row {
    title: String,
    under: String,
    mark: Option<gtk::Widget>,
}

/// A list beside the page, for files that hold several things. In a narrow window it lies over the page and
/// goes away once something is chosen.
struct Side {
    widget: adw::BreakpointBin,
    split: adw::OverlaySplitView,
    pub toggle: gtk::ToggleButton,
    list: gtk::ListView,
    /// The number of each thing that is listed.
    rows: gtk::StringList,
    pick: gtk::SingleSelection,
    /// Chosen by us, not by the user.
    quiet: Cell<bool>,
}

impl Side {
    fn new(content: &impl IsA<gtk::Widget>, name: &str, row: impl Fn(usize) -> Row + 'static, picked: impl Fn(usize) + 'static) -> Rc<Self> {
        let rows = gtk::StringList::new(&[]);
        let pick = gtk::SingleSelection::builder().model(&rows).autoselect(false).build();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("list items");
            let Some(i) = number(item) else { return };
            let Row { title, under, mark } = row(i);
            let line = gtk::Box::builder().spacing(10).build();
            if let Some(mark) = mark { line.append(&mark) }
            let both = column(1);
            both.set_valign(gtk::Align::Center);
            both.set_hexpand(true);
            let label = |text: &str, classes: &[&str]| gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes(classes.to_vec()).build();
            both.append(&label(&title, &["side-title"]));
            if !under.is_empty() {
                both.append(&label(&under, &["soft", "caption"]));
            }
            line.append(&both);
            line.set_tooltip_text(Some(&title));
            item.set_child(Some(&line));
            item.set_accessible_label(&format!("{title} {under}"));
        });
        factory.connect_unbind(|_, item| item.downcast_ref::<gtk::ListItem>().expect("list items").set_child(None::<&gtk::Widget>));
        let list = gtk::ListView::builder().model(&pick).factory(&factory).single_click_activate(false).css_classes(["navigation-sidebar", "kind-side"]).build();
        list.update_property(&[gtk::accessible::Property::Label(name)]);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list).build();
        let split = adw::OverlaySplitView::builder().content(content).sidebar(&scroll).min_sidebar_width(200.0).max_sidebar_width(300.0).sidebar_width_fraction(0.3).show_sidebar(false).css_classes(["kind-split"]).build();
        let widget = adw::BreakpointBin::builder().width_request(240).height_request(160).child(&split).vexpand(true).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 640sp").expect("is well written"));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        widget.add_breakpoint(narrow);
        let toggle = gtk::ToggleButton::builder().focus_on_click(false).icon_name("sidebar-show-symbolic").tooltip_text(name).css_classes(["flat"]).valign(gtk::Align::Center).visible(false).build();
        toggle.update_property(&[gtk::accessible::Property::Label(name)]);
        split.bind_property("show-sidebar", &toggle, "active").bidirectional().sync_create().build();
        let side = Rc::new(Side { widget, split, toggle, list, rows, pick, quiet: Cell::default() });
        side.pick.connect_selected_item_notify(glib::clone!(#[weak] side, move |pick| {
            let Some(i) = pick.selected_item().and_downcast::<gtk::StringObject>().and_then(|s| s.string().parse().ok()) else { return };
            if !side.quiet.get() {
                picked(i);
            }
        }));
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(#[weak] side, move |_, _, _, _| if side.split.is_collapsed() {
            side.split.set_show_sidebar(false);
        }));
        side.list.add_controller(click);
        side
    }

    /// Lists these; the chosen one stays when it is among them.
    fn fill(&self, all: impl Iterator<Item = usize>) {
        let now = self.picked();
        self.quiet.set(true);
        let names: Vec<String> = all.map(|i| i.to_string()).collect();
        self.rows.splice(0, self.rows.n_items(), &names.iter().map(String::as_str).collect::<Vec<_>>());
        self.quiet.set(false);
        if let Some(now) = now {
            self.select(now);
        }
    }

    /// Makes some rows anew, whose words changed.
    fn again(&self, which: impl Iterator<Item = usize>) {
        self.quiet.set(true);
        let picked = self.pick.selected();
        for i in which {
            let name = i.to_string();
            // They stand in their order unless a search narrowed them.
            if self.rows.string(i as u32).is_some_and(|s| s == name) {
                self.rows.splice(i as u32, 1, &[&name]);
            }
        }
        self.pick.set_selected(picked);
        self.quiet.set(false);
    }

    /// Shows the list when there is something to choose from. Best before it is seen: it slides in otherwise. A narrow
    /// window closes it by itself.
    fn offer(&self, open: bool) {
        self.toggle.set_visible(true);
        self.split.set_show_sidebar(open && !self.split.is_collapsed());
    }

    fn picked(&self) -> Option<usize> {
        self.pick.selected_item().and_downcast::<gtk::StringObject>()?.string().parse().ok()
    }

    /// Marks one without telling that it was chosen.
    fn select(&self, i: usize) {
        let name = i.to_string();
        let Some(at) = (0..self.rows.n_items()).find(|n| self.rows.string(*n).is_some_and(|s| s == name)) else { return };
        self.quiet.set(true);
        self.pick.set_selected(at);
        self.quiet.set(false);
        self.list.scroll_to(at, gtk::ListScrollFlags::FOCUS, None);
    }

    /// Which of the listed ones it is, from 1.
    fn place(&self) -> usize {
        if self.picked().is_some() { self.pick.selected() as usize + 1 } else { 0 }
    }

    /// The one so many places further.
    fn beside(&self, by: i32) -> Option<usize> {
        let at = (self.pick.selected() as i64 + by as i64).clamp(0, self.rows.n_items() as i64 - 1);
        self.rows.string(u32::try_from(at).ok()?)?.parse().ok()
    }
}

fn number(item: &gtk::ListItem) -> Option<usize> {
    item.item().and_downcast::<gtk::StringObject>()?.string().parse().ok()
}
