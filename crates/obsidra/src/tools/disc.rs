//! Disc images as drives, through UDisks2. Everything is read-only and undone by ejecting.

use obsidra_core::t;
use super::{job, picked_files};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::Location;
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::Duration;

const SERVICE: &str = "org.freedesktop.UDisks2";
/// Someone may have to type a password first.
const PATIENCE: i32 = 300_000;

pub fn picked(window: &Window) -> Option<PathBuf> {
    let one = picked_files(window);
    let [one] = &one[..] else { return None };
    let name = one.file_name()?.to_string_lossy().to_lowercase();
    [".iso", ".img"].iter().any(|e| name.len() > e.len() && name.ends_with(e)).then(|| one.clone())
}

/// Mounted images: where, and the loop device ("loop0") with the image file behind it.
pub fn images(mounts: &str, behind: impl Fn(&str) -> Option<PathBuf>) -> HashMap<PathBuf, (String, PathBuf)> {
    let row = |line: &str| {
        let mut parts = line.split(' ');
        let device = parts.next()?.strip_prefix("/dev/loop")?;
        let at = parts.next()?.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
        let number: String = device.chars().take_while(char::is_ascii_digit).collect();
        // Snaps and the like are mounted elsewhere.
        if number.is_empty() || !["/media/", "/run/media/"].iter().any(|p| at.starts_with(p)) {
            return None;
        }
        let name = format!("loop{number}");
        let file = behind(&name)?;
        Some((at.into(), (name, file)))
    };
    mounts.lines().filter_map(row).collect()
}

/// The same, asked of the kernel. Reads /proc and /sys, never a disk.
pub fn mounted() -> HashMap<PathBuf, (String, PathBuf)> {
    let behind = |name: &str| std::fs::read_to_string(format!("/sys/block/{name}/loop/backing_file")).ok().map(|f| PathBuf::from(f.trim_end_matches('\n')));
    images(&std::fs::read_to_string("/proc/self/mounts").unwrap_or_default(), behind)
}

struct Disks(gio::DBusConnection);

impl Disks {
    async fn get() -> Result<Self, glib::Error> {
        gio::bus_get_future(gio::BusType::System).await.map(Disks)
    }

    async fn call(&self, object: &str, interface: &str, method: &str, args: glib::Variant, file: Option<gio::UnixFDList>) -> Result<glib::Variant, glib::Error> {
        let flags = gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION;
        self.0.call_with_unix_fd_list_future(Some(SERVICE), object, &format!("{SERVICE}.{interface}"), method, Some(&args), None, flags, PATIENCE, file.as_ref()).await.map(|(reply, _)| reply)
    }

    /// The loop device itself when it holds a file system, or else its partitions that do.
    async fn file_systems(&self, device: &str) -> Vec<String> {
        type Objects = HashMap<glib::variant::ObjectPath, HashMap<String, HashMap<String, glib::Variant>>>;
        let reply = self.0.call_future(Some(SERVICE), "/org/freedesktop/UDisks2", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", None, None, gio::DBusCallFlags::NONE, 10_000).await;
        let objects = reply.ok().and_then(|r| r.try_child_value(0)).and_then(|o| o.get::<Objects>()).unwrap_or_default();
        let holds: Vec<String> = objects.into_iter().filter(|(_, i)| i.contains_key(&format!("{SERVICE}.Filesystem"))).map(|(path, _)| path.as_str().to_owned()).collect();
        if holds.iter().any(|p| p == device) {
            return vec![device.into()];
        }
        let part = format!("{device}p");
        let mut parts: Vec<_> = holds.into_iter().filter(|p| p.strip_prefix(&part).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))).collect();
        parts.sort();
        parts
    }

    async fn mount(&self, device: &str) -> Result<PathBuf, String> {
        // The kernel looks into the image first, and lists partitions one by one.
        let mut found = vec![];
        for _ in 0..25 {
            let now = self.file_systems(device).await;
            if !now.is_empty() && (now == found || now[0] == device) {
                break;
            }
            found = now;
            glib::timeout_future(Duration::from_millis(200)).await;
        }
        let found = self.file_systems(device).await;
        if found.is_empty() {
            return Err(t!("There is nothing in this image that can be opened as a drive.").into());
        }
        let (mut first, mut why) = (None, String::new());
        for object in found {
            match self.call(&object, "Filesystem", "Mount", (options(false),).to_variant(), None).await {
                Ok(at) => first = first.or(at.try_child_value(0).and_then(|v| v.get::<String>()).map(PathBuf::from)),
                Err(e) => why = said(&e),
            }
        }
        first.ok_or(why)
    }
}

fn options(read_only: bool) -> HashMap<String, glib::Variant> {
    if read_only { HashMap::from([("read-only".into(), true.to_variant())]) } else { HashMap::new() }
}

/// UDisks puts its own names in front of the reason.
fn said(e: &glib::Error) -> String {
    let mut e = e.clone();
    let name = gio::DBusError::remote_error(&e).unwrap_or_default();
    gio::DBusError::strip_remote_error(&mut e);
    match name.as_str() {
        n if n.contains("NotAuthorized") => t!("Mounting an image needs permission, and it was not given. An .iso file can also be opened like a folder, without mounting it.").into(),
        "org.freedesktop.DBus.Error.ServiceUnknown" => t!("Install udisks2 to mount disc images.").into(),
        n if n.ends_with("DeviceBusy") => t!("Something on it is still open. Close it and try again.").into(),
        _ => e.message().into(),
    }
}

pub fn mount(window: &Window) {
    let Some(file) = picked(window) else { return };
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let image = file.clone();
        let opened = gio::spawn_blocking(move || {
            let already = mounted().into_iter().find(|(_, (_, f))| *f == image).map(|(at, _)| at);
            std::fs::File::open(&image).map(|f| (already, OwnedFd::from(f)))
        });
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let failed = |window: &Window, why: String| job::failed(window, &t!("“{name}” was not mounted", name), &anyhow::anyhow!(why));
        let fd = match opened.await {
            Ok(Ok((Some(at), _))) => return window.pane().navigate(&Location::Path(at)),
            Ok(Ok((None, fd))) => fd,
            Ok(Err(e)) => return failed(&window, e.to_string()),
            Err(_) => return,
        };
        window.toast(&t!("Mounting {name}…", name));
        let done = attach(fd).await;
        window.sidebar().drives_changed();
        match done {
            Ok(at) => window.pane().navigate(&Location::Path(at)),
            Err(why) => failed(&window, why),
        }
    }));
}

async fn attach(file: OwnedFd) -> Result<PathBuf, String> {
    let disks = Disks::get().await.map_err(|e| said(&e))?;
    let list = gio::UnixFDList::new();
    let at = list.append(file).map_err(|e| said(&e))?;
    let args = glib::Variant::tuple_from_iter([glib::variant::Handle(at).to_variant(), options(true).to_variant()]);
    let reply = disks.call("/org/freedesktop/UDisks2/Manager", "Manager", "LoopSetup", args, Some(list)).await.map_err(|e| said(&e))?;
    let device = reply.try_child_value(0).and_then(|v| v.get::<glib::variant::ObjectPath>()).ok_or(t!("UDisks gave no answer"))?;
    let done = disks.mount(device.as_str()).await;
    // From here on the device goes away with its last mount, whoever unmounts it. One that was never mounted goes now.
    let _ = match done {
        Ok(_) => disks.call(device.as_str(), "Loop", "SetAutoclear", (true, options(false)).to_variant(), None).await,
        Err(_) => disks.call(device.as_str(), "Loop", "Delete", (options(false),).to_variant(), None).await,
    };
    done
}

/// Unmounts everything of the image and lets go of its loop device ("loop0").
pub async fn detach(name: &str) -> Result<(), String> {
    let disks = Disks::get().await.map_err(|e| said(&e))?;
    let device = format!("/org/freedesktop/UDisks2/block_devices/{name}");
    for object in disks.file_systems(&device).await {
        match disks.call(&object, "Filesystem", "Unmount", (options(false),).to_variant(), None).await {
            Err(e) if !gio::DBusError::remote_error(&e).is_some_and(|n| n.ends_with("NotMounted")) => return Err(said(&e)),
            _ => {}
        }
    }
    let deleted = disks.call(&device, "Loop", "Delete", (options(false),).to_variant(), None).await;
    let left = PathBuf::from(format!("/sys/block/{name}/loop/backing_file"));
    // Usually it is gone already, and then there is nothing to delete.
    match deleted {
        Err(e) if gio::spawn_blocking(move || left.exists()).await.unwrap_or(true) => Err(said(&e)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn finds_mounted_images() {
        let table = "/dev/loop3 /run/media/ada/ARCH\\040LINUX iso9660 ro 0 0\n/dev/loop4p2 /media/BOOT vfat ro 0 0\n/dev/loop1 /snap/core squashfs ro 0 0\n/dev/sda1 /run/media/ada/disk ext4 rw 0 0\n/dev/loop9 /media/gone ext4 ro 0 0";
        let found = images(table, |n| (n != "loop9").then(|| format!("/iso/{n}.iso").into()));
        assert_eq!(found.len(), 2);
        assert_eq!(found[Path::new("/run/media/ada/ARCH LINUX")], ("loop3".into(), "/iso/loop3.iso".into()));
        assert_eq!(found[Path::new("/media/BOOT")].0, "loop4");
    }
}
