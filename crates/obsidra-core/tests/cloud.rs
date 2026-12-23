//! The real rclone with a folder of the test as its cloud. Without rclone or FUSE there is nothing to test.

use obsidra_core::Cancel;
use obsidra_core::cloud::{self, Drives, Held};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

struct Gone<'a>(&'a Drives);

impl Drop for Gone<'_> {
    fn drop(&mut self) {
        for name in self.0.mounted() {
            _ = self.0.unmount(&name, true);
        }
    }
}

#[test]
fn a_drive_comes_and_goes() {
    let have = |p: &str| std::process::Command::new(p).arg("--version").output().is_ok();
    if !have("rclone") || !have("fusermount3") || !Path::new("/dev/fuse").exists() {
        return eprintln!("not tested: rclone or FUSE is missing");
    }
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    fs::create_dir_all(at("far/Photos")).unwrap();
    fs::create_dir(at("run")).unwrap();
    fs::set_permissions(at("run"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(at("conf"), format!("[Two words]\ntype = alias\nremote = {}\n[gone]\ntype = webdav\nurl = http://127.0.0.1:9/\n", at("far").display())).unwrap();
    // SAFETY: the only test of this program, and no thread runs yet that reads them.
    unsafe {
        std::env::set_var("RCLONE_CONFIG", at("conf"));
        std::env::set_var("RCLONE_CACHE_DIR", at("cache"));
    }
    assert_eq!(cloud::remotes().unwrap().iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["gone", "Two words"]);
    assert_eq!(cloud::settings_file().unwrap(), at("conf"));

    let drives = Drives::new(&at("run"));
    let _gone = Gone(&drives);
    let (tx, rx) = mpsc::channel();
    let tell = tx.clone();
    let folder = drives.mount("Two words", &Cancel::default(), move || tell.send(()).unwrap()).unwrap();
    assert!(folder.join("Photos").is_dir());
    assert_eq!(drives.mounted(), ["Two words"]);
    assert_eq!(drives.name_of(&folder).as_deref(), Some("Two words"));
    // Once more is the same one.
    assert_eq!(drives.mount("Two words", &Cancel::default(), || ()).unwrap(), folder);

    fs::write(folder.join("new"), "words").unwrap();
    assert_eq!(drives.unmount("Two words", false), Err(Held::Uploading(1)));
    for _ in 0..200 {
        if drives.uploading("Two words") == Some(0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(fs::read(at("far/new")).unwrap(), b"words");
    let open = fs::File::open(folder.join("new")).unwrap();
    assert_eq!(drives.unmount("Two words", false), Err(Held::InUse));
    drop(open);
    assert_eq!(drives.unmount("Two words", false), Ok(()));
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(drives.mounted().is_empty() && !folder.exists());

    // What was cut off goes up the next time.
    drives.mount("Two words", &Cancel::default(), || ()).unwrap();
    fs::write(folder.join("late"), "still here").unwrap();
    assert_eq!(drives.unmount("Two words", true), Ok(()));
    std::thread::sleep(Duration::from_secs(1));
    assert!(!at("far/late").exists());
    drives.mount("Two words", &Cancel::default(), || ()).unwrap();
    for _ in 0..200 {
        if at("far/late").exists() && drives.uploading("Two words") == Some(0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(fs::read(at("far/late")).unwrap(), b"still here");

    let why = drives.mount("gone", &Cancel::default(), || ()).unwrap_err().to_string();
    assert!(why.contains("can't be reached"), "{why}");
    assert_eq!(drives.mounted(), ["Two words"]);
    let stop = Cancel::default();
    stop.cancel();
    assert_eq!(drives.mount("gone", &stop, || ()).unwrap_err().to_string(), "Cancelled");
}
