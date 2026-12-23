//! What git knows about the files on screen: their changes since the last commit, where the website of the repository
//! shows them, and which new ones it is to leave alone.

use super::*;
use obsidra_core::git::{self, Status};
use obsidra_core::{t, tn};

pub const ACTIONS: &[Action] = &[
    Action { name: "git-changes", label: mark!("Changes since the last commit"), group: mark!("Git"), icon: "obsidra-changes-symbolic", keys: &["<Ctrl><Alt>g"], run: changes, enabled: Some(|w| changed(w).is_some()) },
    Action { name: "git-link", label: mark!("Copy web link"), group: mark!("Git"), icon: "obsidra-web-link-symbolic", keys: &[], run: copy_link, enabled: Some(|w| w.pane().on_disk() && w.pane().branch().is_some() && w.pane().selected_count() < 2) },
    Action { name: "git-ignore", label: mark!("Let Git ignore it"), group: mark!("Git"), icon: "obsidra-ignore-symbolic", keys: &[], run: ignore, enabled: Some(|w| !new(w).is_empty()) },
];

/// The one selected file, when it is not as in the last commit.
fn changed(window: &Window) -> Option<PathBuf> {
    let pane = window.pane();
    let one = pane.one_selected().filter(|e| pane.on_disk() && !e.is_dir())?;
    matches!(pane.git_status(&one)?, Status::Modified | Status::Staged | Status::Conflict).then(|| one.path())
}

fn changes(window: &Window) {
    if let Some(path) = changed(window) {
        crate::transfers::show_changes(window, path);
    }
}

/// The selected files, when git knows none of them.
fn new(window: &Window) -> Vec<PathBuf> {
    let pane = window.pane();
    let picked = if pane.on_disk() { pane.selected() } else { Default::default() };
    if picked.iter().all(|e| pane.git_status(e) == Some(Status::New)) { picked.iter().map(|e| e.path()).collect() } else { vec![] }
}

fn ignore(window: &Window) {
    let paths = new(window);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let count = paths.len();
        let name = paths.first().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy().into_owned();
        match gio::spawn_blocking(move || git::ignore(&paths)).await {
            Ok(Ok(())) => {
                window.toast(&if count == 1 { t!("Git ignores “{name}” from now on", name) } else { tn!("Git ignores {n} item from now on", "Git ignores {n} items from now on", n = count) });
                window.pane().ask_git_again();
            }
            Ok(Err(e)) => window.toast(&obsidra_core::ops::explain(&e)),
            Err(_) => window.toast(t!("Something went wrong.")),
        }
    });
}

fn copy_link(window: &Window) {
    let pane = window.pane();
    let Some(path) = pane.one_selected().map(|e| e.path()).or_else(|| pane.location().folder().map(Path::to_owned)) else { return };
    let window = window.clone();
    glib::spawn_future_local(async move {
        match gio::spawn_blocking(move || git::web(&path, None)).await.ok().flatten() {
            Some(link) => {
                crate::clipboard::set_text(&link);
                window.toast(t!("Web link copied"));
            }
            None => window.toast(t!("The repository has no website that Obsidra knows")),
        }
    });
}
