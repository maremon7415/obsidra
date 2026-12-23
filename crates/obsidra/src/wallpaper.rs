//! Makes a picture the wallpaper, the way each desktop wants to be told.

use obsidra_core::t;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Desktop {
    Kde,
    Gnome,
    Cinnamon,
    Mate,
    Xfce,
}

fn desktop(name: &str, installed: impl Fn(&str) -> bool) -> Option<Desktop> {
    // "ubuntu:GNOME": the most particular name comes first.
    let known = name.split(':').find_map(|n| match n.to_ascii_lowercase().as_str() {
        "kde" => Some(Desktop::Kde),
        "gnome" | "unity" | "budgie" => Some(Desktop::Gnome),
        "x-cinnamon" | "cinnamon" => Some(Desktop::Cinnamon),
        "mate" => Some(Desktop::Mate),
        "xfce" => Some(Desktop::Xfce),
        _ => None,
    })?;
    installed(match known {
        Desktop::Kde => "plasma-apply-wallpaperimage",
        Desktop::Xfce => "xfconf-query",
        _ => "gsettings",
    })
    .then_some(known)
}

static DESKTOP: LazyLock<Option<Desktop>> = LazyLock::new(|| desktop(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(), |p| glib::find_program_in_path(p).is_some()));

/// The command lines that do it. Only the first has to succeed: the others are for newer versions.
/// `listed` is what XFCE knows, one property for each screen and workspace.
fn commands(desktop: Desktop, picture: &Path, listed: &str) -> Vec<Vec<OsString>> {
    let line = |words: &[&OsStr]| words.iter().map(|w| w.to_os_string()).collect::<Vec<_>>();
    let set = |schema: &str, key: &str, value: &str| line(&["gsettings".as_ref(), "set".as_ref(), schema.as_ref(), key.as_ref(), value.to_variant().print(false).as_str().as_ref()]);
    let uri = gio::File::for_path(picture).uri();
    match desktop {
        Desktop::Kde => vec![line(&["plasma-apply-wallpaperimage".as_ref(), picture.as_ref()])],
        Desktop::Gnome => vec![set("org.gnome.desktop.background", "picture-uri", &uri), set("org.gnome.desktop.background", "picture-uri-dark", &uri)],
        Desktop::Cinnamon => vec![set("org.cinnamon.desktop.background", "picture-uri", &uri)],
        Desktop::Mate => picture.to_str().map(|p| set("org.mate.background", "picture-filename", p)).into_iter().collect(),
        Desktop::Xfce => listed.lines().map(str::trim).filter(|p| p.ends_with("/last-image")).map(|p| line(&["xfconf-query".as_ref(), "-c".as_ref(), "xfce4-desktop".as_ref(), "-p".as_ref(), p.as_ref(), "-s".as_ref(), picture.as_ref()])).collect(),
    }
}

pub fn possible(window: &Window) -> bool {
    let pane = window.pane();
    DESKTOP.is_some() && pane.on_disk() && matches!(&pane.selected()[..], [one] if !one.is_dir() && gio::content_type_guess(Some(&one.name), None::<&[u8]>).0.starts_with("image/"))
}

pub fn set(window: &Window) {
    if let Some(picture) = window.pane().selected().first().map(|e| e.path()) {
        set_to(window.upcast_ref(), picture);
    }
}

/// Whether this desktop can be told.
pub fn known() -> bool {
    DESKTOP.is_some()
}

/// Says how it went in this window.
pub fn set_to(window: &gtk::Window, picture: PathBuf) {
    let Some(desktop) = *DESKTOP else { return };
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let done = gio::spawn_blocking(move || run(desktop, &picture)).await;
        crate::viewer::tell(&window, &match done {
            Ok(Ok(())) => t!("The picture is your wallpaper now").to_owned(),
            Ok(Err(why)) => t!("The wallpaper could not be set. {why}", why),
            Err(_) => t!("The wallpaper could not be set.").to_owned(),
        });
    }));
}

fn run(desktop: Desktop, picture: &Path) -> Result<(), String> {
    let output = |line: &[OsString]| std::process::Command::new(&line[0]).args(&line[1..]).stdin(std::process::Stdio::null()).output().map_err(|e| e.to_string());
    let listed = if desktop == Desktop::Xfce { String::from_utf8_lossy(&output(&["xfconf-query", "-c", "xfce4-desktop", "-l"].map(OsString::from))?.stdout).into_owned() } else { String::new() };
    let lines = commands(desktop, picture, &listed);
    let results: Vec<_> = lines.iter().map(|l| output(l)).collect();
    match results.into_iter().next() {
        None => Err(t!("The desktop did not say where its wallpaper is kept.").into()),
        Some(Ok(first)) if !first.status.success() => Err(String::from_utf8_lossy(&first.stderr).trim().to_owned()),
        Some(first) => first.map(|_| ()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_desktop_is_told_in_its_way() {
        assert_eq!(desktop("ubuntu:GNOME", |p| p == "gsettings"), Some(Desktop::Gnome));
        assert_eq!(desktop("KDE", |_| false), None);
        assert_eq!(desktop("sway", |_| true), None);
        let to = |d, listed| commands(d, Path::new("/p/it's a.png"), listed).into_iter().map(|l| l.into_iter().map(|w| w.into_string().unwrap()).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(to(Desktop::Kde, ""), [["plasma-apply-wallpaperimage", "/p/it's a.png"]]);
        let gnome = to(Desktop::Gnome, "");
        assert_eq!(gnome.iter().map(|l| l[3].as_str()).collect::<Vec<_>>(), ["picture-uri", "picture-uri-dark"]);
        // What gsettings reads back is the address itself.
        assert_eq!(glib::Variant::parse(None, &gnome[0][4]).unwrap().str(), Some(gio::File::for_path("/p/it's a.png").uri().as_str()));
        assert_eq!(to(Desktop::Mate, "")[0][4], "\"/p/it's a.png\"");
        let xfce = to(Desktop::Xfce, "/backdrop/a/last-image\n/backdrop/a/style\n/backdrop/b/last-image\n");
        assert_eq!(xfce, [["xfconf-query", "-c", "xfce4-desktop", "-p", "/backdrop/a/last-image", "-s", "/p/it's a.png"], ["xfconf-query", "-c", "xfce4-desktop", "-p", "/backdrop/b/last-image", "-s", "/p/it's a.png"]]);
    }
}
