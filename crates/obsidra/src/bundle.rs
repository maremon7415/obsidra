//! What is different when Obsidra runs from its AppImage: how it starts itself again, and its place in the desktop's menu.

use anyhow::{Context, Result, bail, ensure};
use gtk::glib;
use obsidra_core::t;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// The folder with our own libraries. The launcher in it (packaging/appimage/AppRun) says so.
pub static DIR: LazyLock<Option<PathBuf>> = LazyLock::new(|| std::env::var_os("OBSIDRA_BUNDLE").map(PathBuf::from));

/// The AppImage itself.
pub fn image() -> Option<PathBuf> {
    DIR.as_ref().and(std::env::var_os("APPIMAGE")).map(PathBuf::from)
}

/// What to run for another process of this program. The program in an AppImage can't start without its launcher.
pub fn me() -> Option<PathBuf> {
    DIR.as_ref().map(|d| d.join("AppRun")).or_else(|| std::env::current_exe().ok())
}

const LAUNCHER: &str = "applications/io.github.maremon7415.Obsidra.desktop";
/// Tells our files from those of an installed Obsidra. Desktops skip lines they don't know.
const MARK: &str = "X-Obsidra-AppImage=";

/// Whether the menu starts this very file.
pub fn in_menu(image: &Path) -> bool {
    listed(&glib::user_data_dir(), image)
}

fn listed(data: &Path, image: &Path) -> bool {
    std::fs::read_to_string(data.join(LAUNCHER)).is_ok_and(|t| t.lines().any(|l| l.strip_prefix(MARK).is_some_and(|p| Path::new(p) == image)))
}

pub fn set_in_menu(on: bool) -> Result<()> {
    let (Some(bundle), Some(image)) = (&*DIR, image()) else { bail!("this is not an AppImage") };
    let data = glib::user_data_dir();
    if on { add(&bundle.join("app/share"), &data, &image)? } else { remove(&bundle.join("app/share"), &data)? }
    // Which app opens what is looked up in a list made of these files.
    if let Some(tool) = glib::find_program_in_path("update-desktop-database") {
        let _ = std::process::Command::new(tool).arg("-q").arg(data.join("applications")).status();
    }
    Ok(())
}

/// The files of an installed Obsidra that also count in the user's own folder.
fn files(from: &Path) -> Result<Vec<PathBuf>> {
    let mut all = vec![];
    for folder in ["icons/hicolor/scalable/apps", "icons/hicolor/symbolic/apps", "dbus-1/services", "krunner/dbusplugins", "xdg-desktop-portal/portals", "applications"] {
        for entry in std::fs::read_dir(from.join(folder)).with_context(|| format!("{folder} is missing in the AppImage"))? {
            all.push(Path::new(folder).join(entry?.file_name()));
        }
    }
    // The one that says it is done goes last.
    all.sort_by_key(|f| f == Path::new(LAUNCHER));
    Ok(all)
}

fn ours(launcher: &Path) -> bool {
    std::fs::read_to_string(launcher).is_ok_and(|t| t.lines().any(|l| l.starts_with(MARK)))
}

fn add(from: &Path, to: &Path, image: &Path) -> Result<()> {
    let path = image.to_str().filter(|p| !p.contains(['"', '\\', '$', '`', '%', '\n'])).context(t!("the name of the AppImage or of its folder has characters that a menu can’t hold"))?;
    let launcher = to.join(LAUNCHER);
    ensure!(!launcher.exists() || ours(&launcher), "{}", t!("another Obsidra is installed in {folder}", folder = to.display()));
    for file in files(from)? {
        let mut bytes = std::fs::read(from.join(&file))?;
        if file.extension().is_some_and(|e| e == "desktop" || e == "service") {
            let started = |line: &str| match line.strip_prefix("Exec=").and_then(|l| l.split_once(' ')) {
                Some((_, words)) => format!("Exec=\"{path}\" {words}\n"),
                None => format!("{line}\n"),
            };
            let mut text: String = std::str::from_utf8(&bytes)?.lines().map(started).collect();
            if file == Path::new(LAUNCHER) {
                text = text.replacen("[Desktop Entry]\n", &format!("[Desktop Entry]\n{MARK}{path}\n"), 1);
            }
            bytes = text.into();
        }
        let target = to.join(&file);
        std::fs::create_dir_all(target.parent().context("a folder")?)?;
        std::fs::write(&target, bytes).with_context(|| t!("{file} can’t be written", file = target.display()))?;
    }
    Ok(())
}

fn remove(from: &Path, to: &Path) -> Result<()> {
    if !ours(&to.join(LAUNCHER)) {
        return Ok(());
    }
    for file in files(from)? {
        match std::fs::remove_file(to.join(&file)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).with_context(|| t!("{file} can’t be removed", file = to.join(&file).display())),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn into_the_menu_and_out_again() {
        let t = tempfile::tempdir().unwrap();
        let (from, to) = (t.path().join("from"), t.path().join("to"));
        let put = |file: &str, text: &str| {
            let file = from.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        put(LAUNCHER, "[Desktop Entry]\nName=Obsidra\nExec=obsidra %U\n\n[Desktop Action home]\nExec=obsidra --home\n");
        put("dbus-1/services/x.service", "[D-BUS Service]\nName=x\nExec=/usr/bin/obsidra --portal\n");
        for other in ["icons/hicolor/scalable/apps/a.svg", "icons/hicolor/symbolic/apps/a.svg", "krunner/dbusplugins/a.desktop", "xdg-desktop-portal/portals/a.portal"] {
            put(other, "x");
        }
        let image = Path::new("/home/a b/Obsidra.AppImage");
        add(&from, &to, image).unwrap();
        assert!(listed(&to, image) && !listed(&to, Path::new("/elsewhere")));
        let text = std::fs::read_to_string(to.join(LAUNCHER)).unwrap();
        assert!(text.contains("\nExec=\"/home/a b/Obsidra.AppImage\" %U\n") && text.contains("\nExec=\"/home/a b/Obsidra.AppImage\" --home\n"), "{text}");
        assert!(std::fs::read_to_string(to.join("dbus-1/services/x.service")).unwrap().contains("Exec=\"/home/a b/Obsidra.AppImage\" --portal"));
        // Again from another place: a move, not a conflict.
        add(&from, &to, Path::new("/moved")).unwrap();
        remove(&from, &to).unwrap();
        assert!(!to.join(LAUNCHER).exists() && !to.join("dbus-1/services/x.service").exists());
        // An installed one is left alone.
        std::fs::write(to.join(LAUNCHER), "[Desktop Entry]\n").unwrap();
        assert!(add(&from, &to, image).is_err());
        remove(&from, &to).unwrap();
        assert!(to.join(LAUNCHER).exists());
        assert!(add(&from, &to, Path::new("/50%/x")).is_err());
    }
}
