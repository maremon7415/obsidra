//! Text of every kind: an editor, and for what is too big or no text at all a page that reads only what is on the screen.

mod bar;
pub mod bytes;
mod editor;
mod find;
mod lines;
mod outline;
mod pages;
mod paint;
mod paper;
mod repo;
mod sheet;
mod sift;

use obsidra_core::t;
use super::{Can, Done, Frame, Group, How, Kind, Reader, Way, Zoom};
use crate::chooser::{self, Ask, What};
use crate::settings;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::text::secret::{Finder, hides};
use obsidra_core::text::tree::Form;
use obsidra_core::text::{self, log, CODINGS, Coding, Ends, Indent, Stamp, keep};
use obsidra_core::{Entry, format, ops};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub const KINDS: &[Kind] = &[Kind {
    group: Group::Text,
    ends: &[
        "txt", "text", "log", "env", "conf", "cfg", "ini", "json", "jsonc", "json5", "ndjson", "jsonl", "geojson", "webmanifest", "yaml", "yml", "toml", "xml", "xsd", "xsl", "plist", "properties", "editorconfig", "lock", "service", "timer", "socket", "rules", "list",
        "rs", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "cs", "java", "kt", "kts", "swift", "go", "py", "pyi", "rb", "php", "pl", "pm", "lua", "r", "jl", "dart", "scala", "sc", "clj", "ex", "exs", "erl", "hs", "ml", "zig", "nim", "v", "sv", "vhd", "asm", "s", "f90", "pas", "d", "m", "mm", "groovy", "gradle",
        "js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "vue", "svelte", "astro", "css", "scss", "sass", "less", "html", "htm", "xhtml", "graphql", "gql", "proto", "sql", "prisma",
        "sh", "bash", "zsh", "fish", "ps1", "bat", "cmd", "awk", "sed", "vim", "el", "nix", "tf", "tfvars", "hcl", "cmake", "mk", "mak", "ninja", "bazel", "bzl",
        "tex", "bib", "rst", "adoc", "org", "diff", "patch", "srt", "vtt", "ass", "po", "pot", "ics", "vcf", "pem", "crt", "pub", "glsl", "vert", "frag", "wgsl", "ipynb",
        "makefile", "gnumakefile", "dockerfile", "containerfile", "justfile", "rakefile", "gemfile", "procfile", "vagrantfile", "jenkinsfile", "pkgbuild", "license", "copying", "readme", "authors", "changelog", "todo",
        ".env", ".envrc", ".bashrc", ".bash_profile", ".bash_history", ".profile", ".zshrc", ".zshenv", ".zprofile", ".vimrc", ".gitignore", ".gitattributes", ".gitconfig", ".gitmodules", ".dockerignore", ".npmrc", ".npmignore", ".prettierrc", ".eslintrc", ".babelrc", ".inputrc", ".xinitrc", ".xresources", ".netrc", ".pgpass", ".clang-format", ".rustfmt.toml", ".nvmrc", "authorized_keys", "known_hosts", "fstab", "hosts", "passwd", "group", "sudoers",
    ],
    mimes: &["text/plain", "application/json", "application/xml", "application/x-shellscript", "application/javascript", "application/toml", "application/yaml", "application/sql", "application/x-php"],
    make,
}];

/// A text view lays out all of its lines, some 0.4 MB a second here; above this it would keep a core busy for longer than 15 seconds.
const EDIT: u64 = 5 << 20;
/// Characters in a line. Every change lays out the whole line again, and with it the typing begins to lag.
const LONG: usize = 20_000;
/// A packed log is unpacked up to this size.
const UNPACKED: u64 = 8 << 30;

/// How the user likes the page, in all windows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub wrap: bool,
    pub wrap_logs: bool,
    pub numbers: bool,
    /// Steps up or down from the usual size.
    pub zoom: i32,
    /// How numbers are read on a page of bytes, and whether they are shown at its side.
    pub big_endian: bool,
    pub byte_values: bool,
    /// The tree beside JSON and the like.
    pub outline: bool,
}

impl Default for Look {
    fn default() -> Self {
        Look { wrap: true, wrap_logs: false, numbers: true, zoom: 0, big_endian: false, byte_values: true, outline: true }
    }
}

const ZOOM: std::ops::RangeInclusive<i32> = -4..=12;

/// The size of the letters, for every open page.
fn apply_zoom() {
    thread_local! {
        static SIZE: gtk::CssProvider = {
            let provider = gtk::CssProvider::new();
            if let Some(display) = gtk::gdk::Display::default() {
                gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
            }
            provider
        };
    }
    let points = 10.5 * 1.1f64.powi(settings::get().editor.zoom.clamp(*ZOOM.start(), *ZOOM.end()));
    SIZE.with(|p| p.load_from_string(&format!(".sheet, .numbers, .paper {{ font-size: {points:.1}pt; }}")));
}

fn zoom(how: Zoom) {
    settings::update(|s| {
        s.editor.zoom = match how {
            Zoom::In => s.editor.zoom + 1,
            Zoom::Out => s.editor.zoom - 1,
            Zoom::Reset => 0,
        }
        .clamp(*ZOOM.start(), *ZOOM.end())
    });
    apply_zoom();
}

/// How the user wants to see this file, instead of what it looks like.
#[derive(Clone, Copy, Default)]
struct Wish {
    coding: Option<Coding>,
    bytes: bool,
    /// As text, even when it looks like none.
    text: bool,
    /// JSON with every value on a line of its own.
    format: bool,
    /// From the end of the file on.
    follow: bool,
}

/// What the editor needs to know about a file.
struct Doc {
    text: String,
    coding: Coding,
    ends: Ends,
    indent: Indent,
    seen: Stamp,
    writable: bool,
    /// Written back it would be the same file.
    whole: bool,
    /// It holds values to cover.
    secrets: bool,
    formatted: bool,
    /// Changes that were not saved last time.
    kept: Option<(keep::Note, String)>,
}

enum Loaded {
    Doc(Box<Doc>),
    /// Too big, or with a line that is too long.
    Pages(Coding, String, std::fs::File),
    Bytes(std::fs::File),
    /// A log, unpacked if need be, and when it was written.
    Log(Coding, std::fs::File, i64),
}

fn load(path: &Path, name: &str, wish: Wish) -> std::io::Result<Loaded> {
    // Not even opened when it is no file: a pipe would never answer.
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::other(t!("This is a device or a socket, not a file with contents.")));
    }
    let mut file = std::fs::File::open(path)?;
    let named = log::is_log(name) && !wish.text && !wish.bytes;
    if named && obsidra_core::archive::is_archive(name) {
        file = obsidra_core::archive::unpacked(path, glib::user_cache_dir().as_path(), UNPACKED)?;
    }
    let head = pages::read(&file, 0, 64 << 10);
    let whole = head.len() as u64 >= file.metadata()?.len();
    // Of a form that is not for reading: the text it stands for is shown in its place.
    let hidden = || obsidra_core::ops::nameless(glib::user_cache_dir().as_path());
    if text::tree::plist::is_binary(&head) && !wish.text && !wish.bytes && meta.len() <= Form::Plist.largest() {
        let xml = text::tree::plist::as_xml(&pages::read(&file, 0, meta.len() as usize)).ok_or_else(|| std::io::Error::other(t!("This property list is damaged.")))?;
        let mut file = hidden()?;
        std::io::Write::write_all(&mut file, xml.as_bytes())?;
        return Ok(Loaded::Pages(Coding::default(), t!("This property list is stored in a form that is no text. This is what it says; it can’t be edited here.").into(), file));
    }
    let Some(coding) = wish.coding.or_else(|| text::detect(&head, whole)).or(wish.text.then(Coding::default)).filter(|_| !wish.bytes) else { return Ok(Loaded::Bytes(file)) };
    // Other names may hold a log, too; its first lines tell.
    let maybe = || !wish.text && !wish.format && ["", "txt", "out", "err"].contains(&name.rsplit_once('.').map_or("", |(_, e)| e)) && log::looks_like(&text::decode(&head, coding).0);
    if named || maybe() {
        return Ok(Loaded::Log(coding, file, meta.mtime()));
    }
    if wish.format && meta.len() > EDIT && meta.len() <= Form::Json(false).largest() {
        let bytes = pages::read(&file, 0, meta.len() as usize);
        let mut out = std::io::BufWriter::new(hidden()?);
        text::json::write(&bytes, Some("  "), loose(name), &mut out)?.map_err(|f| std::io::Error::other(t!("This is not valid JSON. {why}", why = said(&f, &bytes))))?;
        return Ok(Loaded::Pages(coding, t!("Every value is on a line of its own here. The file itself is as it was.").into(), out.into_inner().map_err(|e| e.into_error())?));
    }
    let large = || t!("This file is too large to edit here ({size}). You can read all of it and look for words.", size = format::size(meta.len()));
    if meta.len() > EDIT {
        return Ok(Loaded::Pages(coding, large(), file));
    }
    let (bytes, seen) = match text::read(path, EDIT) {
        Err(e) if e.raw_os_error() == Some(libc::EFBIG) => return Ok(Loaded::Pages(coding, large(), file)),
        read => read?,
    };
    let (text, lossless) = text::decode(&bytes, coding);
    if text.contains('\0') {
        return Ok(Loaded::Pages(coding, t!("This file holds bytes that are no text, so it can’t be edited here.").into(), file));
    }
    let mut text = text;
    let ends = Ends::of(&text);
    let whole = lossless && text::encode(&ends.written(ends.plain(text.clone())), coding).is_ok_and(|b| b == bytes);
    let formatted = wish.format && whole;
    if formatted {
        text = text::json::format(&text, Some("  "), loose(name)).map_err(|f| std::io::Error::other(t!("This is not valid JSON. {why}", why = said(&f, text.as_bytes()))))?;
    }
    if text.split(['\n', '\r']).any(|l| l.len() > LONG && l.chars().count() > LONG) {
        return Ok(Loaded::Pages(coding, t!("This file has a line that is too long to edit here.").into(), file));
    }
    let text = ends.plain(text);
    let mut finder = Finder::new(hides(name));
    let mut kept = keep::read(&unsaved_dir(path), path);
    if kept.take_if(|(_, t)| *t == text).is_some() {
        keep::drop(&unsaved_dir(path), path);
    }
    Ok(Loaded::Doc(Box::new(Doc {
        secrets: text.lines().any(|l| !finder.next(l).is_empty()),
        indent: Indent::of(&text).unwrap_or(Indent::Spaces(4)),
        writable: text::may_write(path),
        text,
        coding,
        ends,
        seen,
        whole,
        formatted,
        kept,
    })))
}

/// Where copies of unsaved text go. A file that is only here for this session leaves nothing behind on the disk.
pub fn unsaved_dir(path: &Path) -> PathBuf {
    let runtime = glib::user_runtime_dir();
    if path.starts_with(&runtime) { runtime.join("obsidra-edit").join("unsaved") } else { settings::config_dir().join("unsaved") }
}

struct Text {
    me: Weak<Text>,
    frame: Weak<Frame>,
    body: adw::Bin,
    tools: gtk::Box,
    foot: gtk::Box,
    inner: RefCell<Option<Rc<dyn Reader>>>,
    /// Which loading is the last one.
    turn: Cell<u64>,
}

fn make_as(frame: &Rc<Frame>, wish: Wish) -> Rc<dyn Reader> {
    apply_zoom();
    let text = Rc::new_cyclic(|me| Text {
        me: me.clone(),
        frame: Rc::downgrade(frame),
        body: adw::Bin::new(),
        tools: gtk::Box::builder().spacing(2).build(),
        foot: gtk::Box::builder().spacing(2).build(),
        inner: RefCell::default(),
        turn: Cell::default(),
    });
    text.load(wish);
    text
}

pub fn make(frame: &Rc<Frame>, _: &Arc<Entry>) -> Rc<dyn Reader> {
    make_as(frame, Wish::default())
}

/// Any file as text, whatever it looks like.
pub fn make_text(frame: &Rc<Frame>, _: &Arc<Entry>) -> Rc<dyn Reader> {
    make_as(frame, Wish { text: true, ..Default::default() })
}

/// Any file as the bytes it is made of.
pub fn make_bytes(frame: &Rc<Frame>, _: &Arc<Entry>) -> Rc<dyn Reader> {
    make_as(frame, Wish { bytes: true, ..Default::default() })
}

impl Text {
    fn load(self: &Rc<Self>, wish: Wish) {
        let Some(frame) = self.frame.upgrade() else { return };
        let (path, name) = (frame.path(), frame.entry.borrow().display_name().into_owned());
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = text)] self, async move {
            let from = path.clone();
            let called = name.clone();
            let loaded = gio::spawn_blocking(move || load(&from, &called, wish)).await;
            let Some(frame) = text.frame.upgrade().filter(|_| text.turn.get() == turn) else { return };
            let hide = hides(&name);
            let (title, size) = (name.clone(), frame.entry.borrow().size);
            let inner: Rc<dyn Reader> = match loaded {
                Ok(Ok(Loaded::Doc(doc))) => editor::Editor::new(&text, &frame, &name, *doc),
                Ok(Ok(Loaded::Pages(coding, why, file))) => match paper::Paged::open(&text, &frame, paper::Sheet { file, path, name, kind: pages::Kind::Text(coding), hide, log: None }, wish).await {
                    Ok(paged) => {
                        let mut buttons: Vec<super::Button> = vec![];
                        if is_json(&title) && !wish.format && size > EDIT && size <= Form::Json(false).largest() {
                            let text = Rc::downgrade(&text);
                            buttons.push((t!("Format"), Box::new(move |_| if let Some(text) = text.upgrade() {
                                text.again(Wish { coding: Some(coding), format: true, ..Default::default() });
                            })));
                        }
                        if is_json(&title) && size <= EDIT {
                            let text = Rc::downgrade(&text);
                            buttons.push((t!("Format and edit"), Box::new(move |_| if let Some(text) = text.upgrade() {
                                text.again(Wish { coding: Some(coding), format: true, ..Default::default() });
                            })));
                        }
                        frame.notice("large", &why, buttons);
                        paged
                    }
                    Err(e) => return frame.fail(t!("This file can’t be opened"), &ops::explain(&e)),
                },
                Ok(Ok(other)) => {
                    let (file, kind, log) = match other {
                        Loaded::Log(coding, file, written) => (file, pages::Kind::Text(coding), Some(written)),
                        Loaded::Bytes(file) => (file, pages::Kind::Bytes(16), None),
                        _ => return,
                    };
                    match paper::Paged::open(&text, &frame, paper::Sheet { file, path, name, kind, hide, log }, wish).await {
                        Ok(paged) => paged,
                        Err(e) => return frame.fail(t!("This file can’t be opened"), &ops::explain(&e)),
                    }
                }
                Ok(Err(e)) => return frame.fail(t!("This file can’t be opened"), &ops::explain(&e)),
                Err(_) => return frame.fail(t!("This file can’t be opened"), t!("Something went wrong while it was read.")),
            };
            if text.turn.get() == turn {
                text.put(&frame, inner);
            }
        }));
    }

    fn put(&self, frame: &Rc<Frame>, inner: Rc<dyn Reader>) {
        if let Some(old) = self.inner.take() {
            old.leave();
        }
        for (all, new) in [(&self.tools, inner.tools()), (&self.foot, inner.foot())] {
            while let Some(old) = all.first_child() {
                all.remove(&old);
            }
            new.iter().for_each(|w| all.append(w));
        }
        let widget = inner.widget();
        self.body.set_child(Some(&widget));
        self.inner.replace(Some(inner));
        frame.refresh();
        frame.make_menu();
        if !frame.bar.is_search_mode() {
            super::focus_in(&widget);
        }
    }

    /// Reads the file again, in another way.
    fn again(&self, wish: Wish) {
        if let (Some(me), Some(frame)) = (self.me.upgrade(), self.frame.upgrade()) {
            if self.unsaved() {
                return frame.toast(t!("Save or undo your changes first"));
            }
            for key in ["large", "bytes", "changed", "read-only"] {
                frame.unnotice(key);
            }
            me.load(wish);
        }
    }

    fn inner(&self) -> Option<Rc<dyn Reader>> {
        self.inner.borrow().clone()
    }
}

impl Reader for Text {
    fn widget(&self) -> gtk::Widget {
        self.body.clone().upcast()
    }
    fn can(&self) -> Can {
        self.inner().map(|i| i.can()).unwrap_or_default()
    }
    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.tools.clone().upcast()]
    }
    fn foot(&self) -> Vec<gtk::Widget> {
        vec![self.foot.clone().upcast()]
    }
    fn print(&self) {
        if let Some(inner) = self.inner() {
            inner.print();
        }
    }
    fn facts(&self) -> String {
        self.inner().map(|i| i.facts()).unwrap_or_default()
    }
    fn way(&self) -> Way {
        self.inner().map_or(Way::Text, |i| i.way())
    }
    fn zoom(&self, how: Zoom) {
        zoom(how);
        if let Some(i) = self.inner() {
            i.zoom(how);
        }
    }
    fn finds_more(&self) -> bool {
        true
    }
    fn find_as(&self, how: &How, step: i32) {
        if let Some(i) = self.inner() {
            i.find_as(how, step);
        }
    }
    fn replace(&self, how: &How, with: &str, all: bool) {
        if let Some(i) = self.inner() {
            i.replace(how, with, all);
        }
    }
    fn picked(&self) -> Option<String> {
        self.inner()?.picked()
    }
    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        self.inner()?.menu()
    }
    fn save_to(&self, path: PathBuf, done: Done) -> Option<Done> {
        match self.inner() {
            Some(i) => i.save_to(path, done),
            None => Some(done),
        }
    }
    fn unsaved(&self) -> bool {
        self.inner().is_some_and(|i| i.unsaved())
    }
    fn save(&self, done: Done) {
        match self.inner() {
            Some(i) => i.save(done),
            None => done(true),
        }
    }
    fn changed(&self) {
        match self.inner() {
            Some(i) => i.changed(),
            // It could not be read before, and maybe can be now.
            None => self.again(Wish::default()),
        }
    }
    fn gone(&self) {
        if let Some(i) = self.inner() {
            i.gone();
        }
    }
    fn renamed(&self, old: &Path) {
        if let Some(i) = self.inner() {
            i.renamed(old);
        }
    }
    fn forget(&self) {
        if let Some(i) = self.inner() {
            i.forget();
        }
    }
    fn leave(&self) {
        self.turn.set(self.turn.get() + 1);
        if let Some(i) = self.inner.take() {
            i.leave();
        }
    }
}

// ---- what the editor and the page share

fn is_json(name: &str) -> bool {
    matches!(Form::of(name), Some(Form::Json(_)))
}

fn loose(name: &str) -> bool {
    matches!(Form::of(name), Some(Form::Json(true)))
}

/// A mistake in words.
fn said(flaw: &text::tree::Flaw, text: &[u8]) -> String {
    let (line, column) = flaw.place(text);
    t!("Line {line}, column {column}: {what}", line, column, what = flaw.what)
}

/// A button in the line at the bottom that opens a menu.
fn foot_button(tip: &str) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder().tooltip_text(tip).css_classes(["flat", "caption", "foot-word"]).direction(gtk::ArrowType::Up).always_show_arrow(false).valign(gtk::Align::Center).build();
    button.update_property(&[gtk::accessible::Property::Description(tip)]);
    button
}

/// Asks for the number of a line.
fn line_asker(button: &gtk::MenuButton, go: impl Fn(u64) + 'static) {
    asker(button, t!("Line number"), true, move |text| text.parse::<u64>().map(|line| go(line.max(1))).is_ok());
}

/// Asks for a place. `go` says whether it could be understood.
fn asker(button: &gtk::MenuButton, what: &str, digits: bool, go: impl Fn(&str) -> bool + 'static) {
    let entry = gtk::Entry::builder().placeholder_text(what).input_purpose(if digits { gtk::InputPurpose::Digits } else { gtk::InputPurpose::FreeForm }).width_chars(what.chars().count().max(14) as i32).build();
    entry.update_property(&[gtk::accessible::Property::Label(what)]);
    entry.connect_changed(|e| e.remove_css_class("error"));
    let popover = gtk::Popover::builder().child(&entry).position(gtk::PositionType::Top).build();
    entry.connect_activate(glib::clone!(#[weak] popover, move |entry| {
        if go(entry.text().trim()) { popover.popdown() } else { entry.add_css_class("error") }
    }));
    popover.connect_show(glib::clone!(#[weak] entry, move |_| {
        entry.set_text("");
        entry.grab_focus();
    }));
    button.set_popover(Some(&popover));
}

/// An action that takes a number, for the menus of the bottom line.
fn number_action(actions: &gio::SimpleActionGroup, name: &str, run: impl Fn(i32) + 'static) {
    let action = gio::SimpleAction::new(name, Some(glib::VariantTy::INT32));
    action.connect_activate(move |_, v| run(v.and_then(|v| v.get()).unwrap_or_default()));
    actions.add_action(&action);
}

fn number_item(menu: &gio::Menu, label: &str, action: &str, number: usize) {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&(number as i32).to_variant()));
    menu.append_item(&item);
}

/// The encodings, each calling `action` with its place in the list.
fn coding_menu(action: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    CODINGS.iter().enumerate().for_each(|(i, (name, _))| number_item(&menu, name, action, i));
    menu
}

fn coding_at(i: i32) -> Coding {
    let letters = CODINGS[(i.max(0) as usize).min(CODINGS.len() - 1)].1;
    // Without the mark no program would know UTF-16 again.
    Coding { letters, mark: Coding { letters, mark: false }.unit() == 2 }
}

/// Copies that were kept when the app or the computer stopped before the user could save.
pub fn offer_unsaved(window: &crate::window::Window) {
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let Ok(notes) = gio::spawn_blocking(|| keep::all(&settings::config_dir().join("unsaved"))).await else { return };
        // What is open has said so itself, or is being typed right now.
        let paths: Vec<PathBuf> = notes.iter().map(|n| n.path()).filter(|p| super::window_of(p).is_none()).collect();
        let Some(first) = paths.first() else { return };
        let name = ops::name_of(first).to_string_lossy().into_owned();
        let title = if paths.len() == 1 { t!("“{name}” has changes that were not saved", name) } else { t!("{count} files have changes that were not saved", count = paths.len()) };
        let toast = adw::Toast::builder().title(title).use_markup(false).button_label(t!("Show")).timeout(0).build();
        toast.connect_button_clicked(glib::clone!(#[weak] window, move |_| {
            let paths = paths.clone();
            glib::spawn_future_local(glib::clone!(#[weak] window, async move {
                let looked = paths.clone();
                let there = gio::spawn_blocking(move || looked.iter().map(|p| p.exists()).collect::<Vec<_>>()).await.unwrap_or_default();
                let Some(app) = window.application().and_downcast::<adw::Application>() else { return };
                for (path, there) in paths.into_iter().zip(there) {
                    if there { super::open_paths(&app, vec![path]) } else { offer_lost(&window, path).await }
                }
            }));
        }));
        window.show_toast(toast);
    }));
}

/// The file is gone, but not what was typed into it.
async fn offer_lost(window: &crate::window::Window, path: PathBuf) {
    let name = ops::name_of(&path).to_string_lossy().into_owned();
    let dialog = adw::AlertDialog::new(Some(&t!("“{name}” no longer exists", name)), Some(t!("What you typed was kept. You can save it as a new file.")));
    dialog.add_responses(&[("later", t!("Later")), ("drop", t!("Discard")), ("save", t!("Save as…"))]);
    dialog.set_response_appearance("drop", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_close_response("later");
    match dialog.choose_future(Some(window)).await.as_str() {
        "drop" => _ = gio::spawn_blocking(move || keep::drop(&unsaved_dir(&path), &path)).await,
        "save" => {
            let question = Ask { what: What::Save, title: t!("Save as").into(), name: Some(name.clone().into()), app: "obsidra:view".into(), ..Default::default() };
            let Some(to) = chooser::ask(window, question).await.and_then(|a| a.path()) else { return };
            let done = gio::spawn_blocking(move || {
                let dir = unsaved_dir(&path);
                let (_, text) = keep::read(&dir, &path).ok_or(std::io::ErrorKind::NotFound)?;
                // The kept copy itself is the spare one.
                match text::save(&to, text.as_bytes(), None, &|| Ok(())) {
                    Ok(_) => keep::drop(&dir, &path),
                    Err(text::Refused::Failed(e)) => return Err(e),
                    Err(text::Refused::Changed) => return Err(std::io::ErrorKind::ResourceBusy.into()),
                }
                Ok(())
            }).await;
            match done {
                Ok(Ok(())) => window.toast(&t!("Saved “{name}”", name)),
                Ok(Err(e)) => window.toast(&t!("The text was not saved, but is still kept. {why}", why = ops::explain(&e))),
                Err(_) => {}
            }
        }
        _ => {}
    }
}
