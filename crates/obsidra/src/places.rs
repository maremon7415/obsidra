//! Where things are: the user's folders, drives, network places, and dropping files on them.

use obsidra_core::t;
use crate::settings;
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::{Location, ops::Request};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

const FOLDERS: [(glib::UserDirectory, &str); 8] = [
    (glib::UserDirectory::Desktop, "user-desktop-symbolic"),
    (glib::UserDirectory::Documents, "folder-documents-symbolic"),
    (glib::UserDirectory::Downloads, "folder-download-symbolic"),
    (glib::UserDirectory::Pictures, "folder-pictures-symbolic"),
    (glib::UserDirectory::Music, "folder-music-symbolic"),
    (glib::UserDirectory::Videos, "folder-videos-symbolic"),
    (glib::UserDirectory::Templates, "folder-templates-symbolic"),
    (glib::UserDirectory::PublicShare, "folder-publicshare-symbolic"),
];

/// The first pins of a new user: the folders they already keep things in.
pub fn user_folders() -> Vec<PathBuf> {
    // Several of them may be one folder, and somebody who wants none has them all at home.
    let mut seen = std::collections::HashSet::from([glib::home_dir()]);
    FOLDERS[..6].iter().filter_map(|(dir, _)| glib::user_special_dir(*dir)).filter(|p| p.is_dir() && seen.insert(p.clone())).collect()
}

pub fn icon(at: &Location) -> &'static str {
    match at {
        Location::Home => "user-home-symbolic",
        Location::Path(p) if *p == glib::home_dir() => "user-home-symbolic",
        Location::Path(p) if p.parent().is_none() => "drive-harddisk-system-symbolic",
        Location::Path(p) => FOLDERS.iter().find(|(dir, _)| glib::user_special_dir(*dir).as_ref() == Some(p)).map_or("folder-symbolic", |(_, icon)| icon),
        Location::Archive { .. } => "package-x-generic-symbolic",
        Location::Below(_) => "obsidra-below-symbolic",
        Location::Search { .. } => "system-search-symbolic",
        Location::Tag(_) => "obsidra-tag-symbolic",
        Location::Recent => "document-open-recent-symbolic",
        Location::Trash => "user-trash-symbolic",
    }
}

/// The user's own name for a pinned folder, or the folder's.
pub fn label(path: &Path) -> String {
    settings::get().labels.get(path).cloned().unwrap_or_else(|| Location::Path(path.into()).title())
}

/// "~/projects" for people, "/home/me/projects" for nobody.
pub fn short(path: &Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Space {
    pub total: u64,
    pub free: u64,
}

impl Space {
    pub fn used(&self) -> f64 {
        1.0 - self.free as f64 / self.total as f64
    }
}

/// None for places that have no size of their own (most network shares, /proc).
pub async fn space(path: &Path) -> Option<Space> {
    let info = gio::File::for_path(path).query_filesystem_info_future("filesystem::size,filesystem::free", glib::Priority::DEFAULT).await.ok()?;
    let space = Space { total: info.attribute_uint64("filesystem::size"), free: info.attribute_uint64("filesystem::free") };
    (space.total > 0).then_some(space)
}

#[derive(Clone)]
pub struct Drive {
    pub name: String,
    pub icon: gio::Icon,
    /// None until it is mounted.
    pub path: Option<PathBuf>,
    pub mount: Option<gio::Mount>,
    pub volume: Option<gio::Volume>,
    pub network: bool,
    /// The loop device of a mounted disc image.
    pub image: Option<String>,
    /// The name of a cloud drive that Obsidra mounted.
    pub cloud: Option<String>,
}

thread_local! {
    // Kept so the path bar can name a drive without asking the desktop again.
    static DRIVES: RefCell<Vec<Drive>> = const { RefCell::new(vec![]) };
}

pub fn known_drives() -> Vec<Drive> {
    DRIVES.with_borrow(Clone::clone)
}

/// The desktop's list of drives. Its first use waits for the services behind it to start, and the one for cameras
/// can take half a minute while a phone is plugged in, so they are started here first, without holding up the app.
pub async fn monitor() -> gio::VolumeMonitor {
    if let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await {
        let starting = ["UDisks2", "MTP", "GPhoto2", "Goa", "Afc"].map(|kind| {
            let service = (format!("org.gtk.vfs.{kind}VolumeMonitor"), 0u32).to_variant();
            bus.call_future(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "StartServiceByName", Some(&service), None, gio::DBusCallFlags::NONE, 120_000)
        });
        for started in starting {
            // One that is not installed is an error here, and the monitor does without it.
            let _ = started.await;
        }
    }
    gio::VolumeMonitor::get()
}

/// Without a monitor yet, the drives the system itself knows.
pub fn read_drives(monitor: Option<&gio::VolumeMonitor>) -> Vec<Drive> {
    let themed = |name: &str| gio::ThemedIcon::new(name).upcast::<gio::Icon>();
    let mut drives = vec![Drive { name: t!("System").into(), icon: themed("drive-harddisk-system-symbolic"), path: Some("/".into()), mount: None, volume: None, network: false, image: None, cloud: None }];
    for volume in monitor.map(|m| m.volumes()).unwrap_or_default() {
        let mount = volume.get_mount();
        let path = mount.as_ref().and_then(|m| m.root().path());
        drives.push(Drive { name: volume.name().into(), icon: crate::icons::drive(volume.symbolic_icon(), false), path, mount, volume: Some(volume), network: false, image: None, cloud: None });
    }
    for mount in monitor.map(|m| m.mounts()).unwrap_or_default().into_iter().filter(|m| m.volume().is_none() && !m.is_shadowed()) {
        let root = mount.root();
        let network = !root.is_native() && !["mtp", "gphoto2", "afc"].iter().any(|s| root.has_uri_scheme(s));
        drives.push(Drive { name: mount.name().into(), icon: crate::icons::drive(mount.symbolic_icon(), network), path: root.path(), mount: Some(mount), volume: None, network, image: None, cloud: None });
    }
    // Disks mounted by hand or from fstab, which the monitor often leaves out.
    let images = crate::tools::mounted_images();
    let by_hand = mounted(&std::fs::read_to_string("/proc/self/mounts").unwrap_or_default());
    for (path, network) in by_hand.into_iter().chain(images.keys().map(|p| (p.clone(), false))) {
        if !drives.iter().any(|d| d.path.as_deref() == Some(&path)) {
            let cloud = crate::cloud::name_at(&path);
            let icon = themed(if cloud.is_some() { "obsidra-cloud-symbolic" } else if network { "folder-remote-symbolic" } else { "drive-harddisk-symbolic" });
            drives.push(Drive { name: Location::Path(path.clone()).title(), icon, path: Some(path), mount: None, volume: None, network, image: None, cloud });
        }
    }
    for drive in &mut drives {
        if let Some((device, file)) = drive.path.as_ref().and_then(|p| images.get(p)) {
            (drive.name, drive.icon, drive.image) = (Location::Path(file.clone()).title(), themed("media-optical-symbolic"), Some(device.clone()));
        }
    }
    DRIVES.set(drives.clone());
    drives
}

/// Mount points people think of as drives, from /proc/self/mounts, and whether each is on the network.
fn mounted(table: &str) -> Vec<(PathBuf, bool)> {
    table
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(' ');
            let (from, at, kind) = (parts.next()?, parts.next()?, parts.next()?);
            let network = ["nfs", "nfs4", "cifs", "smb3", "fuse.sshfs"].contains(&kind) || kind == "fuse.rclone";
            let at = at.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
            let personal = ["/mnt/", "/media/", "/run/media/"].iter().any(|p| at.starts_with(p));
            let disk = from.starts_with("/dev/") && !from.starts_with("/dev/loop");
            (network || (disk && personal)).then_some((at.into(), network))
        })
        .collect()
}

/// Mounts a server and returns the folder it can be browsed under.
pub async fn connect(window: &Window, uri: &str) -> Result<PathBuf, String> {
    let file = gio::File::for_uri(uri);
    let ask = gtk::MountOperation::new(Some(window));
    match file.mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&ask)).await {
        Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => return Err(t!("This kind of server needs the gvfs package for it (such as gvfs-smb), which is not installed.").into()),
        Err(e) if !e.matches(gio::IOErrorEnum::AlreadyMounted) => return Err(e.message().into()),
        _ => {}
    }
    file.path().ok_or_else(|| t!("Connected, but the server can't be browsed as a folder. Installing gvfs-fuse fixes that.").into())
}

/// Opens a drive, mounting (and unlocking) it first when needed.
pub async fn open_drive(window: &Window, drive: &Drive, new_tab: bool) {
    let mut path = drive.path.clone();
    if path.is_none() && let Some(volume) = &drive.volume {
        let ask = gtk::MountOperation::new(Some(window));
        match volume.mount_future(gio::MountMountFlags::NONE, Some(&ask)).await {
            Err(e) if e.matches(gio::IOErrorEnum::FailedHandled) => return,
            Err(e) if !e.matches(gio::IOErrorEnum::AlreadyMounted) => return window.toast(&t!("{name} could not be mounted: {why}", name = drive.name, why = e.message())),
            _ => path = volume.get_mount().and_then(|m| m.root().path()),
        }
    }
    match path {
        Some(path) if new_tab => window.open_tab(&Location::Path(path)),
        Some(path) => window.pane().navigate(&Location::Path(path)),
        None => window.toast(&t!("{name} is connected but has no folder to show. Installing gvfs-fuse fixes that.", name = drive.name)),
    }
}

/// Unmounts, and powers off what can be ejected, so it is safe to pull out.
pub async fn eject(window: &Window, drive: &Drive) {
    if drive.cloud.is_some() {
        return crate::cloud::eject(window, drive).await;
    }
    if let Some(device) = &drive.image {
        let done = crate::tools::unmount_image(device).await;
        window.sidebar().drives_changed();
        return match done {
            Ok(()) => window.toast(&t!("{name} is unmounted", name = drive.name)),
            Err(why) => window.toast(&t!("{name} was not unmounted: {why}", name = drive.name, why)),
        };
    }
    let ask = gtk::MountOperation::new(Some(window));
    let none = gio::MountUnmountFlags::NONE;
    let done = match (&drive.mount, &drive.volume) {
        (Some(m), _) if m.can_eject() => m.eject_with_operation_future(none, Some(&ask)).await,
        (Some(m), _) => m.unmount_with_operation_future(none, Some(&ask)).await,
        (None, Some(v)) => v.eject_with_operation_future(none, Some(&ask)).await,
        _ => return,
    };
    match done {
        Ok(()) if drive.network => window.toast(&t!("Disconnected from {name}", name = drive.name)),
        Ok(()) => window.toast(&t!("{name} is safe to remove", name = drive.name)),
        Err(e) if e.matches(gio::IOErrorEnum::FailedHandled) => {}
        Err(e) => window.toast(&t!("{name} is still in use: {why}", name = drive.name, why = e.message())),
    }
}

/// What a typed path means: ~, $VAR, and paths relative to the current folder.
pub fn expand(text: &str, base: &Path) -> PathBuf {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (name, next) = match after.strip_prefix('{').and_then(|a| a.split_once('}')) {
            Some(braced) => braced,
            None => after.split_at(after.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(after.len())),
        };
        match std::env::var(name) {
            Ok(value) => out.push_str(&value),
            Err(_) => out.push_str(&rest[at..rest.len() - next.len()]),
        }
        rest = next;
    }
    out.push_str(rest);
    match out.strip_prefix('~') {
        Some(tail) if tail.is_empty() || tail.starts_with('/') => glib::home_dir().join(tail.trim_start_matches('/')),
        _ => base.join(out),
    }
}

/// Lets files be dropped on `widget`. `to` answers where they go at that moment.
pub fn accept_files(widget: &impl IsA<gtk::Widget>, to: impl Fn() -> Option<Location> + 'static) {
    let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
    target.connect_drop(move |target, value, _, _| {
        let (Some(to), Some(window)) = (to(), target.widget().and_then(|w| w.root()).and_downcast::<Window>()) else { return false };
        drop_files(&window, value, to, crate::ui::held_keys(&window))
    });
    widget.add_controller(target);
}

pub fn drop_files(window: &Window, value: &glib::Value, to: Location, keys: gdk::ModifierType) -> bool {
    let Ok(files) = value.get::<gdk::FileList>() else { return false };
    let sources: Vec<PathBuf> = files.files().iter().filter_map(|f| f.path()).collect();
    if sources.is_empty() {
        return false;
    }
    if let Some(chooser) = window.chooser() {
        chooser.dropped(window, sources);
        return true;
    }
    match to {
        Location::Trash => transfers::start(window, Request::Trash(sources)),
        Location::Path(to) => {
            let window = window.clone();
            glib::spawn_future_local(async move {
                let copy = keys.contains(gdk::ModifierType::CONTROL_MASK);
                let shift = keys.contains(gdk::ModifierType::SHIFT_MASK);
                let request = gio::spawn_blocking(move || {
                    use std::os::unix::fs::MetadataExt;
                    let device = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
                    let near = device(&to).is_some_and(|d| sources.iter().all(|s| device(s) == Some(d)));
                    // As everywhere else: move within a drive, copy to another one, Ctrl and Shift to insist.
                    if copy || (!shift && !near) { Request::Copy { sources, to } } else { Request::Move { sources, to } }
                })
                .await;
                match request {
                    Ok(Request::Move { sources, to }) if sources.iter().all(|s| s.parent() == Some(&to)) => {}
                    Ok(request) => transfers::start(&window, request),
                    Err(_) => {}
                }
            });
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_paths() {
        let base = Path::new("/base");
        let home = glib::home_dir();
        let env = PathBuf::from(std::env::var("HOME").unwrap());
        assert_eq!(expand("~/a", base), home.join("a"));
        assert_eq!(expand("~x", base), Path::new("/base/~x"));
        assert_eq!(expand("$HOME/a", base), env.join("a"));
        assert_eq!(expand("${HOME}b", base), PathBuf::from(format!("{}b", env.display())));
        assert_eq!(expand("cost$NOPE_X/$", base), Path::new("/base/cost$NOPE_X/$"));
        assert_eq!(expand("/etc", base), Path::new("/etc"));
    }

    #[test]
    fn mount_table() {
        let table = "/dev/sda1 / ext4 rw 0 0\n/dev/sdb1 /mnt/My\\040disk ext4 rw 0 0\nnas:/x /srv/nas nfs4 rw 0 0\n/dev/loop1 /mnt/snap squashfs ro 0 0\ntmpfs /run tmpfs rw 0 0";
        assert_eq!(mounted(table), [("/mnt/My disk".into(), false), ("/srv/nas".into(), true)]);
    }
}
