//! Preferences: one JSON file, one copy in memory, and a call to everyone who cares when it changes.

use obsidra_core::sort::Sort;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Details,
    Grid,
    Compact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Every field has a default, so an older or damaged file never loses the rest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    /// Index into the accent swatches in Preferences; None follows the desktop.
    pub accent: Option<usize>,
    pub view: ViewMode,
    pub sort: Sort,
    pub show_hidden: bool,
    pub single_click: bool,
    /// Icon edge in pixels in the grid view.
    pub icon_size: i32,
    pub show_preview: bool,
    pub show_sidebar: bool,
    pub thumbnails: bool,
    pub restore_session: bool,
    pub confirm_trash: bool,
    pub bookmarks: Vec<PathBuf>,
    pub window_size: (i32, i32),
    pub maximized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: Theme::System,
            accent: Some(0),
            view: ViewMode::Details,
            sort: Sort::default(),
            show_hidden: false,
            single_click: false,
            icon_size: 96,
            show_preview: false,
            show_sidebar: true,
            thumbnails: true,
            restore_session: true,
            confirm_trash: false,
            bookmarks: vec![],
            window_size: (1180, 740),
            maximized: false,
        }
    }
}

type Listener = Box<dyn Fn(&Settings) -> bool>;

thread_local! {
    static NOW: RefCell<Settings> = RefCell::new(read());
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
}

/// `~/.config/obsidra`, or `OBSIDRA_CONFIG_DIR` so a test never touches the real settings.
pub fn config_dir() -> PathBuf {
    std::env::var_os("OBSIDRA_CONFIG_DIR").map_or_else(|| gtk::glib::user_config_dir().join("obsidra"), PathBuf::from)
}

fn read() -> Settings {
    std::fs::read(config_dir().join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn get() -> Settings {
    NOW.with_borrow(Clone::clone)
}

/// Changes, saves and announces. Nothing happens when the values end up the same.
pub fn update(change: impl FnOnce(&mut Settings)) {
    let mut new = get();
    change(&mut new);
    if NOW.with_borrow(|now| *now == new) {
        return;
    }
    NOW.set(new.clone());
    if let Err(e) = write_atomic("settings.json", &serde_json::to_vec_pretty(&new).expect("settings are plain data")) {
        eprintln!("obsidra: settings not saved: {e}");
    }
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

pub fn write_atomic(name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, dir.join(name))
}
