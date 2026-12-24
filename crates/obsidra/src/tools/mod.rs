//! Archives, disk usage, duplicates, tags and the terminal.

mod alphabet;
mod arrange;
mod cleanup;
mod compress;
mod convert;
mod disc;
mod dupes;
mod extract;
pub mod handy;
mod inside;
pub mod join;
mod link;
mod job;
mod lists;
mod nearby;
mod parts;
pub mod repo;
mod send;
mod sums;
mod terminal;
pub mod treemap;
mod usage;

use obsidra_core::mark;
pub use disc::{detach as unmount_image, mounted as mounted_images};
pub use extract::{ask_password, open_member};
pub use job::{failed as job_failed, start_with as start_job};
pub use lists::copy_names;
#[cfg(debug_assertions)]
pub use lists::save_now as save_list_now;
pub use nearby::{begin as begin_receiving, own_name};
pub use inside::{copy as copy_packed, dragged as dragged_packed, folder as packed_folder, folder_at as packed_folder_at, take};

pub use compress::open_for as compress;

use crate::actions::Action;
use crate::window::Window;
use gtk::{gio, glib};
use obsidra_core::{Entry, Location, archive, tags};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

pub const ACTIONS: &[Action] = &[
    Action { name: "compress", label: mark!("Compress…"), group: mark!("Archives"), icon: "obsidra-compress-symbolic", keys: &["<Ctrl><Alt>c"], run: compress::open, enabled: Some(|w| !picked(w).is_empty()) },
    Action { name: "extract-here", label: mark!("Extract here"), group: mark!("Archives"), icon: "obsidra-extract-symbolic", keys: &["<Ctrl><Alt>x"], run: extract::here, enabled: Some(extract::possible) },
    Action { name: "extract-to", label: mark!("Extract to…"), group: mark!("Archives"), icon: "obsidra-extract-to-symbolic", keys: &["<Ctrl><Alt>e"], run: extract::to, enabled: Some(extract::possible) },
    Action { name: "extract-own", label: mark!("Extract to own folder"), group: mark!("Archives"), icon: "obsidra-extract-folder-symbolic", keys: &[], run: extract::own, enabled: Some(extract::possible_own) },
    Action { name: "look-inside", label: mark!("Look inside"), group: mark!("Archives"), icon: "obsidra-look-inside-symbolic", keys: &[], run: extract::look_inside, enabled: Some(|w| extract::insides(w).is_some()) },
    Action { name: "test-archive", label: mark!("Test for damage"), group: mark!("Archives"), icon: "obsidra-archive-test-symbolic", keys: &[], run: extract::test, enabled: Some(extract::possible) },
    Action { name: "read-names", label: mark!("Read names as…"), group: mark!("Archives"), icon: "obsidra-read-names-symbolic", keys: &[], run: alphabet::pick, enabled: Some(alphabet::can_pick) },
    Action { name: "split-file", label: mark!("Split file…"), group: mark!("Archives"), icon: "obsidra-split-file-symbolic", keys: &[], run: parts::split, enabled: Some(parts::can_split) },
    Action { name: "join-parts", label: mark!("Join parts"), group: mark!("Archives"), icon: "obsidra-join-parts-symbolic", keys: &[], run: parts::join, enabled: Some(|w| parts::joinable(w).is_some()) },
    Action { name: "convert", label: mark!("Convert to…"), group: mark!("Tools"), icon: "obsidra-convert-symbolic", keys: &["<Ctrl><Alt>f"], run: convert::open, enabled: Some(convert::can_convert) },
    Action { name: "resize-picture", label: mark!("Resize…"), group: mark!("Pictures"), icon: "obsidra-resize-symbolic", keys: &[], run: convert::resize, enabled: Some(convert::are_pictures) },
    Action { name: "rotate-left", label: mark!("Rotate left"), group: mark!("Pictures"), icon: "object-rotate-left-symbolic", keys: &[], run: convert::turn_left, enabled: Some(convert::can_turn) },
    Action { name: "rotate-right", label: mark!("Rotate right"), group: mark!("Pictures"), icon: "object-rotate-right-symbolic", keys: &[], run: convert::turn_right, enabled: Some(convert::can_turn) },
    Action { name: "strip-details", label: mark!("Remove details…"), group: mark!("Pictures"), icon: "obsidra-strip-details-symbolic", keys: &[], run: convert::strip, enabled: Some(convert::can_strip) },
    Action { name: "join-pdf", label: mark!("Join into one PDF…"), group: mark!("Tools"), icon: "obsidra-join-pdf-symbolic", keys: &[], run: join::join, enabled: Some(join::can_join) },
    Action { name: "make-pdf", label: mark!("Make a PDF"), group: mark!("Pictures"), icon: "obsidra-make-pdf-symbolic", keys: &[], run: join::make, enabled: Some(join::can_make) },
    Action { name: "send-to", label: mark!("Send to…"), group: mark!("Tools"), icon: "document-send-symbolic", keys: &["<Ctrl><Alt>s"], run: send::open, enabled: Some(|w| !picked(w).is_empty()) },
    Action { name: "share-link", label: mark!("Share by link…"), group: mark!("Tools"), icon: "obsidra-share-link-symbolic", keys: &["<Ctrl><Alt>l"], run: link::open, enabled: Some(|w| !picked(w).is_empty() || w.pane().location().folder().is_some()) },
    Action { name: "mount-image", label: mark!("Mount as a drive"), group: mark!("Tools"), icon: "media-optical-symbolic", keys: &[], run: disc::mount, enabled: Some(|w| disc::picked(w).is_some()) },
    Action { name: "verify-checksums", label: mark!("Verify checksums…"), group: mark!("Tools"), icon: "obsidra-checksum-symbolic", keys: &[], run: sums::verify, enabled: Some(only_files) },
    Action { name: "create-checksums", label: mark!("Create checksum file"), group: mark!("Tools"), icon: "obsidra-checksum-new-symbolic", keys: &[], run: sums::create, enabled: Some(only_files) },
    Action { name: "disk-usage", label: mark!("Disk usage"), group: mark!("Tools"), icon: "obsidra-usage-symbolic", keys: &["<Ctrl><Alt>u"], run: usage::open, enabled: Some(|w| folder(w).is_some()) },
    Action { name: "find-duplicates", label: mark!("Find duplicates"), group: mark!("Tools"), icon: "obsidra-twins-symbolic", keys: &["<Ctrl><Alt>d"], run: dupes::open, enabled: Some(|w| folder(w).is_some()) },
    Action { name: "clean-up", label: mark!("Clean up…"), group: mark!("Tools"), icon: "obsidra-cleanup-symbolic", keys: &["<Ctrl><Alt>k"], run: cleanup::open, enabled: Some(|w| folder(w).is_some()) },
    Action { name: "sort-into-folders", label: mark!("Sort into folders…"), group: mark!("Tools"), icon: "obsidra-arrange-symbolic", keys: &["<Ctrl><Alt>o"], run: arrange::open, enabled: Some(|w| folder(w).is_some() && !w.pane().is_admin()) },
    Action { name: "save-list", label: mark!("Save list of files…"), group: mark!("Tools"), icon: "obsidra-save-list-symbolic", keys: &["<Ctrl><Shift>l"], run: lists::open, enabled: Some(|w| w.pane().on_disk() && w.pane().location() != Location::Trash && w.pane().entry_count() > 0) },
    Action { name: "open-terminal-here", label: mark!("Open terminal here"), group: mark!("Tools"), icon: "obsidra-terminal-here-symbolic", keys: &["<Shift>F4", "<Ctrl><Alt>t"], run: terminal::open, enabled: Some(|w| folder(w).is_some()) },
    tag("obsidra-tag-symbolic", "tag-red", mark!("Red tag"), &["<Ctrl><Alt>1"], |w| toggle_tag(w, 0)),
    tag("obsidra-tag-symbolic", "tag-orange", mark!("Orange tag"), &["<Ctrl><Alt>2"], |w| toggle_tag(w, 1)),
    tag("obsidra-tag-symbolic", "tag-yellow", mark!("Yellow tag"), &["<Ctrl><Alt>3"], |w| toggle_tag(w, 2)),
    tag("obsidra-tag-symbolic", "tag-green", mark!("Green tag"), &["<Ctrl><Alt>4"], |w| toggle_tag(w, 3)),
    tag("obsidra-tag-symbolic", "tag-blue", mark!("Blue tag"), &["<Ctrl><Alt>5"], |w| toggle_tag(w, 4)),
    tag("obsidra-tag-symbolic", "tag-purple", mark!("Purple tag"), &["<Ctrl><Alt>6"], |w| toggle_tag(w, 5)),
    tag("obsidra-tag-symbolic", "tag-gray", mark!("Gray tag"), &["<Ctrl><Alt>7"], |w| toggle_tag(w, 6)),
    tag("obsidra-tag-clear-symbolic", "clear-tags", mark!("Remove all tags"), &["<Ctrl><Alt>0"], |w| change_tags(w, |_| vec![])),
];

const fn tag(icon: &'static str, name: &'static str, label: &'static str, keys: &'static [&'static str], run: fn(&Window)) -> Action {
    Action { name, label, group: mark!("Tags"), icon, keys, run, enabled: Some(|w| !picked(w).is_empty()) }
}

/// The selected files, when they are real ones (not inside an archive or the trash).
fn picked(window: &Window) -> Rc<Vec<Arc<Entry>>> {
    match window.pane().location() {
        Location::Archive { .. } | Location::Trash => Rc::default(),
        _ => window.pane().selected(),
    }
}

fn picked_files(window: &Window) -> Vec<PathBuf> {
    picked(window).iter().map(|e| e.path()).collect()
}

fn only_files(window: &Window) -> bool {
    all_are(window, |_| true)
}

/// Whether files are selected, no folders, and all of them are of this kind.
fn all_are(window: &Window, fits: impl Fn(&Entry) -> bool) -> bool {
    let picked = picked(window);
    !picked.is_empty() && picked.iter().all(|e| !e.is_dir() && fits(e))
}

/// The one selected folder, or else the folder on screen.
fn folder(window: &Window) -> Option<PathBuf> {
    let at = window.pane().location();
    match &window.pane().selected()[..] {
        [one] if one.is_dir() && !matches!(at, Location::Archive { .. } | Location::Trash) => Some(one.path()),
        _ => at.folder().map(Path::to_owned),
    }
}

/// "~/Documents" instead of "/home/ada/Documents".
fn short(path: &Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn is_archive(entry: &Entry) -> bool {
    !entry.is_dir() && archive::is_archive(&entry.display_name())
}

/// Takes the tag off when every selected file has it, else puts it on all of them.
fn toggle_tag(window: &Window, tag: u8) {
    let paths = picked_files(window);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let all = gio::spawn_blocking(move || paths.iter().all(|p| tags::of(p).contains(&tag))).await.unwrap_or(false);
        change_tags(&window, move |mut tags| {
            tags.retain(|&t| t != tag);
            if !all {
                tags.push(tag);
                tags.sort_unstable();
            }
            tags
        });
    });
}

fn change_tags(window: &Window, change: impl Fn(Vec<u8>) -> Vec<u8> + Send + 'static) {
    let paths = picked_files(window);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let done = gio::spawn_blocking(move || paths.iter().try_for_each(|p| tags::set(p, &change(tags::of(p))))).await;
        if let Ok(Err(e)) = done {
            window.toast(&format!("{e:#}"));
        }
        window.pane().reload();
    });
}
