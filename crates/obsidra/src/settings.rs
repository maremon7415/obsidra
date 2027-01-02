//! Preferences: one JSON file, one copy in memory, and a call to everyone who cares when it changes.

use crate::pane::{Columns, standard_columns};
use crate::save;
use obsidra_core::archive::{Format, Level};
use obsidra_core::group::GroupBy;
use obsidra_core::sort::Sort;
use serde::{Deserialize, Serialize};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Details,
    Grid,
    Compact,
    Columns,
    Photos,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// The accent: one of the swatches in Preferences, or a colour of the user's own as "#rrggbb".
/// Kept untagged so that `0` reads as the first swatch and `"#rrggbb"` as a colour of one's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Accent {
    Swatch(usize),
    Own(String),
}

/// A saved network place. Passwords stay in the desktop's keyring, never here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    pub uri: String,
}

/// Every field has a default, so an older or damaged file never loses the rest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// As in the names of the catalogues, "bn"; empty follows the desktop.
    pub language: String,
    pub theme: Theme,
    /// The accent of Preferences; None follows the desktop.
    pub accent: Option<Accent>,
    pub view: ViewMode,
    pub sort: Sort,
    pub group: GroupBy,
    /// One's own rules of "Sort into folders".
    pub rules: Vec<obsidra_core::rules::Rule>,
    /// For graphics drivers whose decoder gives a black picture.
    pub films_without_card: bool,
    /// Of the details view, with their widths.
    pub columns: Columns,
    /// One column of the columns view.
    pub column_width: i32,
    /// Fill in the size of folders wherever the details view goes.
    pub folder_sizes: bool,
    pub check_boxes: bool,
    pub show_hidden: bool,
    /// Hidden files are shown faded; only asked about while hidden files are shown.
    pub dim_hidden: bool,
    pub single_click: bool,
    /// Icon edge in pixels in the grid view.
    pub icon_size: i32,
    pub show_preview: bool,
    pub show_sidebar: bool,
    pub thumbnails: bool,
    pub restore_session: bool,
    /// Waits a while after the last window closed, so that the next one opens at once.
    pub stay_ready: bool,
    pub confirm_trash: bool,
    /// Big copies on one drive wait for each other.
    pub queue_transfers: bool,
    /// Read every copy back and compare it with the original.
    pub verify_copies: bool,
    /// Bytes a second for all copies together; 0 is no limit.
    pub speed_limit: u64,
    /// Pictures of what is inside, drawn on folders.
    pub folder_previews: bool,
    /// The pinned folders, in the order they are shown.
    pub bookmarks: Vec<PathBuf>,
    /// Names the user gave to pinned folders.
    pub labels: BTreeMap<PathBuf, String>,
    pub servers: Vec<Server>,
    /// Action name to its own keys, where they differ from the built-in ones.
    pub keys: BTreeMap<String, Vec<String>>,
    /// Sidebar sections folded shut.
    pub folded: Vec<String>,
    pub sidebar_width: i32,
    pub window_size: (i32, i32),
    pub maximized: bool,
    /// Kinds of files that open in Obsidra itself.
    pub open_here: crate::viewer::Here,
    pub viewer_size: (i32, i32),
    pub viewer_maximized: bool,
    /// How wide a window a usual wide film gets.
    pub film_width: i32,
    pub song_size: (i32, i32),
    /// The row of small pictures below a picture.
    pub viewer_strip: bool,
    /// Behind the clear parts of a picture.
    pub viewer_ground: crate::viewer::picture::Ground,
    /// How colours are written when they are copied.
    pub colour_form: obsidra_core::colour::Form,
    /// From 0 to 1.
    pub viewer_volume: f64,
    pub editor: crate::viewer::text::Look,
    /// How the last archive was made. Never its password.
    pub pack_format: Format,
    pub pack_level: Level,
    pub pack_split: Option<u64>,
    pub pack_apart: bool,
    /// Names that stay out of archives, and whether they do.
    pub pack_leave_out: String,
    pub pack_leaves_out: bool,
    /// Whether the folder is opened after "Extract to".
    pub unpack_opens: bool,
    /// Formats files were converted to, newest first.
    pub convert_to: Vec<String>,
    pub convert_quality: Level,
    pub convert_metadata: bool,
    /// Whether nearby LocalSend devices may ask to send files here.
    pub receive: bool,
    /// What other devices see; empty means the name of the computer.
    pub share_name: String,
    pub terminal_height: i32,
    /// "Hack 11"; None is the desktop's monospace font.
    pub terminal_font: Option<String>,
    pub terminal_follows_pane: bool,
    pub pane_follows_terminal: bool,
    /// The folder tree in the sidebar.
    pub show_tree: bool,
    pub show_shelf: bool,
    /// Sidebar sections by title, and places by the names `Sidebar` gives them, that the user does not want to see.
    pub hidden_sections: Vec<String>,
    pub hidden_places: BTreeMap<String, String>,
    /// The user's own menu commands, in menu order.
    pub commands: Vec<crate::commands::Own>,
    /// Menu entries that other programs brought along.
    pub foreign_commands: bool,
    /// How documents are shown in their own window.
    pub documents: crate::viewer::office::Shown,
    /// Keep a list of all files, for searches over everything.
    pub index: bool,
    /// Drives that are listed although their kind usually is not, or the other way round.
    pub index_places: BTreeMap<String, bool>,
    /// What the list leaves out: the ends of paths.
    pub index_skip: Vec<String>,
    /// The saved searches, in the order they are shown.
    pub searches: Vec<crate::searches::Saved>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: String::new(),
            theme: Theme::System,
            accent: Some(Accent::Swatch(0)),
            view: ViewMode::Details,
            sort: Sort::default(),
            group: GroupBy::Nothing,
            rules: Vec::new(),
            films_without_card: false,
            columns: standard_columns(),
            column_width: 240,
            folder_sizes: false,
            check_boxes: false,
            show_hidden: false,
            dim_hidden: true,
            single_click: false,
            icon_size: 96,
            show_preview: false,
            show_sidebar: true,
            thumbnails: true,
            restore_session: true,
            stay_ready: true,
            confirm_trash: false,
            queue_transfers: true,
            verify_copies: false,
            speed_limit: 0,
            folder_previews: true,
            bookmarks: crate::places::user_folders(),
            labels: BTreeMap::new(),
            servers: vec![],
            keys: BTreeMap::new(),
            folded: vec![],
            sidebar_width: 224,
            window_size: (1180, 740),
            maximized: false,
            open_here: Default::default(),
            viewer_size: (980, 760),
            viewer_maximized: false,
            film_width: 800,
            song_size: (440, 256),
            viewer_strip: true,
            viewer_ground: Default::default(),
            colour_form: Default::default(),
            viewer_volume: 1.0,
            editor: Default::default(),
            pack_format: Format::default(),
            pack_level: Level::default(),
            pack_split: None,
            pack_apart: false,
            pack_leave_out: "node_modules, .git, target, *.tmp".into(),
            pack_leaves_out: false,
            unpack_opens: false,
            convert_to: vec![],
            convert_quality: Level::default(),
            convert_metadata: true,
            receive: false,
            share_name: String::new(),
            terminal_height: 230,
            terminal_font: None,
            terminal_follows_pane: true,
            pane_follows_terminal: true,
            show_tree: false,
            show_shelf: false,
            hidden_sections: vec![],
            hidden_places: BTreeMap::new(),
            commands: vec![],
            foreign_commands: true,
            documents: Default::default(),
            index: true,
            index_places: BTreeMap::new(),
            index_skip: obsidra_core::index::usual_skips(),
            searches: vec![],
        }
    }
}

const FILE: &str = "settings.json";

type Listener = Box<dyn Fn(&Settings) -> bool>;

thread_local! {
    static NOW: RefCell<Arc<Settings>> = RefCell::new(Arc::new(read()));
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
    /// Shown already, but not in the settings yet.
    static ICON_SIZE: Cell<Option<i32>> = const { Cell::new(None) };
    static TURN: Cell<u32> = const { Cell::new(0) };
}

/// `~/.config/obsidra`, or `OBSIDRA_CONFIG_DIR` so a test never touches the real settings.
pub fn config_dir() -> PathBuf {
    std::env::var_os("OBSIDRA_CONFIG_DIR").map_or_else(|| glib::user_config_dir().join("obsidra"), PathBuf::from)
}

fn read() -> Settings {
    let Ok(bytes) = std::fs::read(config_dir().join(FILE)) else { return Settings::default() };
    parse(&bytes)
}

/// One value of the wrong type costs that value, not the whole file.
fn parse(bytes: &[u8]) -> Settings {
    if let Ok(whole) = serde_json::from_slice(bytes) {
        return whole;
    }
    let Ok(serde_json::Value::Object(found)) = serde_json::from_slice(bytes) else { return Settings::default() };
    let mut good = serde_json::Map::new();
    for (key, value) in found {
        good.insert(key.clone(), value);
        if serde_json::from_value::<Settings>(good.clone().into()).is_err() {
            good.remove(&key);
        }
    }
    serde_json::from_value(good.into()).unwrap_or_default()
}

pub fn get() -> Arc<Settings> {
    NOW.with_borrow(Arc::clone)
}

/// Changes, saves and announces. Nothing happens when the values end up the same.
/// The file window of other apps is a process of its own, so the change goes on top of what is on the disk now.
pub fn update(change: impl FnOnce(&mut Settings)) {
    take_in(changed(change));
}

fn changed(change: impl FnOnce(&mut Settings)) -> Settings {
    let old = on_disk().unwrap_or_else(|| Settings::clone(&get()));
    let mut new = old.clone();
    if let Some(size) = ICON_SIZE.take() {
        new.icon_size = size;
    }
    change(&mut new);
    if new != old {
        save::write(FILE, serde_json::to_vec_pretty(&new).expect("settings are plain data"));
    }
    new
}

/// While the size is still being dragged or turned: kept once it has come to rest, or with the next other change.
pub fn icon_size_soon(size: i32) {
    ICON_SIZE.set(Some(size));
    let turn = TURN.get() + 1;
    TURN.set(turn);
    glib::timeout_add_local_once(Duration::from_millis(300), move || if TURN.get() == turn {
        update(|_| {});
    });
}

/// At the very end: nothing is announced any more, but all of it is on the disk afterwards.
pub fn finish() {
    if ICON_SIZE.get().is_some() {
        changed(|_| {});
    }
    save::finish();
}

fn on_disk() -> Option<Settings> {
    serde_json::from_slice(&save::read(FILE)?).ok()
}

/// Another process may have changed the settings.
pub fn refresh() {
    if let Some(new) = on_disk() {
        take_in(new);
    }
}

/// Makes these the settings in use.
fn take_in(new: Settings) {
    if NOW.with_borrow(|now| **now == new) {
        return;
    }
    let new = Arc::new(new);
    NOW.set(new.clone());
    let mut listeners = LISTENERS.take();
    listeners.retain(|l| l(&new));
    LISTENERS.with_borrow_mut(|added| {
        listeners.append(added);
        *added = listeners;
    });
}

/// The listener returns false once its widget is gone, and is dropped.
pub fn on_change(listener: impl Fn(&Settings) -> bool + 'static) {
    LISTENERS.with_borrow_mut(|l| l.push(Box::new(listener)));
}

/// Waits for the disk, unlike `save::write`.
pub fn write_atomic(name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_value_keeps_the_rest() {
        let s = parse(br#"{"icon_size": 64, "theme": "Neon", "show_hidden": true, "someday": 1}"#);
        assert_eq!((s.icon_size, s.show_hidden, s.theme), (64, true, Theme::System));
        assert_eq!(parse(b"{oops").icon_size, Settings::default().icon_size);
    }

    #[test]
    fn dim_hidden_defaults_on_and_a_stored_off_stays_off() {
        assert!(Settings::default().dim_hidden);
        assert!(parse(br#"{}"#).dim_hidden);
        assert!(!parse(br#"{"dim_hidden": false}"#).dim_hidden);
    }
}
