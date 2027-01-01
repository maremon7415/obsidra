//! What saves a trip to the terminal: copying a file as this or that, opening it in an editor, new files that begin
//! with something, and running a script in the terminal panel.

use super::*;
use crate::pane::Pane;
use gtk::prelude::*;
use obsidra_core::{git, ops, t, text};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

pub const ACTIONS: &[Action] = &[
    Action { name: "run-in-terminal", label: mark!("Run in the terminal panel"), group: mark!("Tools"), icon: "obsidra-run-symbolic", keys: &[], run: |w| if let Some(one) = script(w) { run(w, &one) }, enabled: Some(|w| script(w).is_some()) },
    Action { name: "make-executable", label: mark!("Allow running it"), group: mark!("Tools"), icon: "obsidra-may-run-symbolic", keys: &[], run: allow, enabled: Some(|w| !locked(w).is_empty()) },
];

/// What runs a script by its ending when the file itself may not be run.
const RUNNERS: [(&str, &str); 10] = [("sh", "sh"), ("bash", "bash"), ("zsh", "zsh"), ("fish", "fish"), ("py", "python3"), ("pl", "perl"), ("rb", "ruby"), ("lua", "lua"), ("js", "node"), ("mjs", "node")];

fn ending(e: &Entry) -> String {
    Path::new(&e.name).extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn runner(e: &Entry) -> Option<&'static str> {
    let ending = ending(e);
    RUNNERS.iter().find(|r| r.0 == ending).map(|r| r.1)
}

/// The one selected file, when it is a script or says that it is a program. On drives of Windows every file says so.
fn script(window: &Window) -> Option<Arc<Entry>> {
    let one = window.pane().one_selected().filter(|e| window.pane().on_disk() && !e.is_dir() && !e.broken)?;
    let program = one.mode & 0o111 != 0 && matches!(ending(&one).as_str(), "" | "appimage" | "run" | "bin");
    (runner(&one).is_some() || program).then_some(one)
}

/// Types the command into the terminal panel and presses Enter.
pub fn run(window: &Window, entry: &Entry) {
    let with = if entry.mode & 0o111 == 0 { runner(entry) } else { None };
    window.tab().open_console().run(with, &entry.path());
}

/// The selected files that look like programs and may not be run.
fn locked(window: &Window) -> Vec<Arc<Entry>> {
    let picked = if window.pane().on_disk() { window.pane().selected() } else { Default::default() };
    let fits = |e: &Arc<Entry>| !e.is_dir() && !e.broken && e.mode & 0o111 == 0 && (runner(e).is_some() || matches!(ending(e).as_str(), "" | "appimage" | "run" | "bin"));
    if picked.iter().all(fits) { picked.to_vec() } else { vec![] }
}

fn allow(window: &Window) {
    let files = locked(window);
    crate::transfers::allow_running(window, files.iter().map(|e| e.path()).collect(), files.iter().fold(0o444, |all, e| all & e.mode) >> 2 | 0o100);
}

// ---- copy as

/// `\\server\share\folder` for a place on a Windows share that the desktop has connected.
fn windows(path: &Path) -> Option<String> {
    let mut parts = path.to_str()?.split('/').skip_while(|p| !p.starts_with("smb-share:"));
    let share = parts.next()?.strip_prefix("smb-share:")?;
    let of = |key: &str| share.split(',').find_map(|p| p.strip_prefix(key)?.strip_prefix('='));
    let mut out = format!("\\\\{}\\{}", of("server")?, of("share")?);
    parts.for_each(|p| out.extend(["\\", p]));
    Some(out)
}

/// Value of the choice, and its name in the menu.
pub fn copy_choices(pane: &Pane, picked: &[Arc<Entry>]) -> Vec<(&'static str, &'static str)> {
    let mut all = vec![("quoted", t!("Path for the shell")), ("address", t!("File address"))];
    if pane.branch().is_some() {
        all.insert(1, ("project", t!("Path within the project")));
    }
    if picked.first().is_some_and(|e| windows(&e.path()).is_some()) {
        all.push(("windows", t!("Windows path")));
    }
    let words = |e: &Entry| e.size <= MOST_COPIED && (crate::viewer::opens(&e.display_name(), &crate::icons::mime(e)) == Some(crate::viewer::Group::Text));
    if let [one] = picked && !one.is_dir() && words(one) {
        all.push(("contents", t!("Contents")));
    }
    all
}

/// Longer texts make every program that looks at the clipboard slow.
const MOST_COPIED: u64 = 10 << 20;

pub fn copy_as(pane: &Pane, how: &str) {
    let Some(window) = pane.root().and_downcast::<Window>() else { return };
    let paths: Vec<PathBuf> = pane.selected().iter().map(|e| e.path()).collect();
    let (count, how) = (paths.len(), how.to_owned());
    if count == 0 {
        return;
    }
    let contents = how == "contents";
    glib::spawn_future_local(async move {
        let made = gio::spawn_blocking(move || match how.as_str() {
            "contents" => {
                let (bytes, _) = text::read(&paths[0], MOST_COPIED).map_err(|e| ops::explain(&e))?;
                let coding = text::detect(&bytes, true).ok_or_else(|| t!("This file does not hold text").to_owned())?;
                Ok(text::decode(&bytes, coding).0)
            }
            "quoted" => {
                let shell = crate::console::name_of(&std::env::var_os("SHELL").unwrap_or_default());
                let words: Option<Vec<_>> = paths.iter().map(|p| crate::console::quote(&shell, p).or_else(|| crate::console::quote("bash", p))).collect();
                words.map(|w| w.join(" ")).ok_or_else(|| t!("This shell has no way to write that name").to_owned())
            }
            "project" => {
                let root = git::root(&paths[0]).map(Path::to_owned).unwrap_or_default();
                Ok(lines(paths.iter().map(|p| p.strip_prefix(&root).unwrap_or(p).to_string_lossy().into_owned())))
            }
            "windows" => Ok(lines(paths.iter().filter_map(|p| windows(p)))),
            _ => Ok(lines(paths.iter().map(|p| gio::File::for_path(p).uri().into()))),
        }).await;
        match made {
            Ok(Ok(text)) => {
                crate::clipboard::set_text(&text);
                window.toast(if contents { t!("Contents copied") } else if count == 1 { t!("Path copied") } else { t!("Paths copied") });
            }
            Ok(Err(why)) => window.toast(&why),
            Err(_) => window.toast(t!("Something went wrong.")),
        }
    });
}

fn lines(all: impl Iterator<Item = String>) -> String {
    all.collect::<Vec<_>>().join("\n")
}

// ---- open in

/// Editors with a window of their own that take a folder as a project, by how their ids begin.
const EDITORS: [&str; 18] = ["code", "com.microsoft.vscode", "com.visualstudio.code", "codium", "vscodium", "com.vscodium.codium", "code-oss", "cursor", "windsurf", "dev.zed.zed", "zed", "sublime_text", "com.sublimetext", "org.gnome.builder", "org.kde.kate", "jetbrains-", "com.jetbrains.", "com.google.androidstudio"];
/// Those that live in a terminal.
const IN_TERMINAL: [(&str, &str); 6] = [("nvim", "Neovim"), ("vim", "Vim"), ("hx", "Helix"), ("helix", "Helix"), ("micro", "Micro"), ("emacs", "Emacs")];

fn is_editor(id: &str) -> bool {
    let id = id.to_lowercase();
    let id = id.trim_end_matches(".desktop");
    EDITORS.iter().any(|e| if e.ends_with(['-', '.']) { id.starts_with(e) } else { id == *e || id.strip_prefix(e).is_some_and(|rest| rest.starts_with("-insiders") || rest.starts_with("-preview")) })
}

/// Value and name of every editor that is installed.
pub fn editors() -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = crate::apps::all().iter().filter_map(|a| Some((a.id()?.to_string(), a.display_name().to_string()))).filter(|a| is_editor(&a.0)).collect();
    found.sort_by_key(|a| a.1.to_lowercase());
    found.dedup_by(|a, b| a.1 == b.1);
    thread_local!(static THERE: Vec<(&'static str, &'static str)> = {
        let mut there: Vec<_> = IN_TERMINAL.into_iter().filter(|e| glib::find_program_in_path(e.0).is_some()).collect();
        there.dedup_by_key(|e| e.1);
        there
    });
    THERE.with(|t| found.extend(t.iter().map(|(program, name)| (format!("terminal:{program}"), t!("{name} in the terminal panel", name)))));
    found
}

/// Opens what is selected, or the folder itself.
pub fn open_in(pane: &Pane, editor: &str) {
    let Some(window) = pane.root().and_downcast::<Window>() else { return };
    let mut paths: Vec<PathBuf> = pane.selected().iter().map(|e| e.path()).collect();
    if paths.is_empty() {
        paths.extend(pane.location().folder().map(Path::to_owned));
    }
    if let Some(program) = editor.strip_prefix("terminal:") {
        if let Some(first) = paths.first() {
            window.tab().open_console().run(Some(program), first);
        }
        return;
    }
    let Some(app) = crate::apps::all().iter().find(|a| a.id().is_some_and(|i| i == editor)).cloned() else { return };
    glib::spawn_future_local(async move {
        if let Err(why) = crate::pane::start_app(&window, &app, paths).await {
            window.toast(&why);
        }
    });
}

// ---- new files

/// Name in the menu, ending, and what is in it from the start.
const KINDS: [(&str, &str, &str); 7] = [
    (mark!("Text"), "txt", ""),
    (mark!("Markdown"), "md", ""),
    (mark!("Shell script"), "sh", "#!/usr/bin/env bash\nset -euo pipefail\n\n"),
    (mark!("Python script"), "py", "#!/usr/bin/env python3\n\n"),
    (mark!("Web page"), "html", "<!doctype html>\n<html>\n<head>\n  <meta charset=\"utf-8\">\n  <meta name=\"viewport\" content=\"width=device-width\">\n  <title></title>\n</head>\n<body>\n\n</body>\n</html>\n"),
    (mark!("JSON"), "json", "{\n}\n"),
    (mark!("Table (CSV)"), "csv", ""),
];

pub fn new_kinds() -> impl Iterator<Item = (&'static str, &'static str)> {
    KINDS.iter().map(|k| (k.1, obsidra_core::lang::tr(k.0)))
}

pub fn new_of_kind(window: &Window, ending: &str) {
    if let Some(kind) = KINDS.iter().find(|k| k.1 == ending) {
        crate::transfers::ask_new(window, &format!("{}.{ending}", t!("New file")), kind.2);
    }
}

/// A script that may be run at once.
pub fn write_script(path: &Path, contents: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o777).open(path)?;
    file.write_all(contents.as_bytes()).inspect_err(|_| _ = std::fs::remove_file(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn windows_paths_and_editors() {
        let at = |p: &str| windows(Path::new(p));
        assert_eq!(at("/run/user/1000/gvfs/smb-share:server=nas,share=work,user=ada/a b/c.txt").unwrap(), r"\\nas\work\a b\c.txt");
        assert_eq!(at("/run/user/1000/gvfs/smb-share:server=nas,share=work").unwrap(), r"\\nas\work");
        assert_eq!(at("/run/user/1000/gvfs/smb-share:server=nas/x"), None);
        assert_eq!(at("/home/ada/x"), None);
        for yes in ["code.desktop", "com.microsoft.VSCode.desktop", "code-insiders.desktop", "dev.zed.Zed.desktop", "dev.zed.Zed-Preview.desktop", "jetbrains-rustrover.desktop", "com.jetbrains.IntelliJ-IDEA-Community.desktop"] {
            assert!(is_editor(yes), "{yes}");
        }
        for no in ["code-url-handler.desktop", "com.microsoft.VSCode.UrlHandler.desktop", "codeblocks.desktop", "org.gnome.TextEditor.desktop", "zedis.desktop"] {
            assert!(!is_editor(no), "{no}");
        }
    }

    #[test]
    fn a_new_script_may_be_run_and_replaces_nothing() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.sh");
        write_script(&path, "#!/bin/sh\n").unwrap();
        assert_ne!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o100, 0);
        assert!(write_script(&path, "").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"#!/bin/sh\n");
    }
}
