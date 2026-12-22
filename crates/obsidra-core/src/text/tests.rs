use super::*;
use std::os::unix::fs::symlink;

fn no() -> io::Result<()> {
    panic!("nothing here is written in place")
}

fn coding(name: &str) -> Coding {
    Coding { letters: rs::Encoding::for_label(name.as_bytes()).unwrap(), mark: false }
}

#[test]
fn what_a_file_is_written_in() {
    assert_eq!(detect("héllo".as_bytes(), true), Some(Coding::default()));
    assert_eq!(detect(&"é".as_bytes()[..1], false), Some(Coding::default()));
    assert_eq!(detect(b"h\xe9llo", true), Some(coding("latin1")));
    assert_eq!(detect(b"\xc3\xa9\xc3\xa9\xc3\xa9\xc3\xa9\xc3\xa9\xff", true), Some(Coding::default()));
    assert_eq!(detect(b"\xef\xbb\xbfx", true), Some(Coding { letters: rs::UTF_8, mark: true }));
    assert_eq!(detect(b"h\0i\0\n\0", true).map(Coding::name), Some("UTF-16 LE"));
    assert_eq!(detect(b"\0h\0i", true).map(Coding::name), Some("UTF-16 BE"));
    assert_eq!(detect(b"\x7fELF\x02\x01\x01\0\0\0", true), None);
    assert_eq!(detect(b"\x89\x01\x02\x03\x04\xff", true), None);
    assert_eq!(detect(b"", true), Some(Coding::default()));
}

#[test]
fn every_coding_gives_back_the_same_bytes() {
    // Every byte there is, in the coding that is guessed when nothing else fits.
    let all: Vec<u8> = (1..=255).collect();
    let (text, whole) = decode(&all, coding("windows-1252"));
    assert!(whole);
    assert_eq!(encode(&text, coding("windows-1252")).unwrap(), all);
    for (name, letters) in CODINGS {
        for mark in [false, true] {
            let c = Coding { letters, mark };
            let bytes = encode("a\r\nb\u{a0}".trim_end_matches('\u{a0}'), c).unwrap();
            assert_eq!(decode(&bytes, c), ("a\r\nb".into(), true), "{name}");
        }
    }
    let odd = "\u{1f600} \u{fffc} é";
    for name in ["utf-16le", "utf-16be", "utf-8", "gb18030"] {
        assert_eq!(decode(&encode(odd, coding(name)).unwrap(), coding(name)), (odd.into(), true));
    }
    assert_eq!(encode("a€\u{1f600}", coding("windows-1252")), Err('\u{1f600}'));
    assert!(!decode(b"a\xff", Coding::default()).1);
    assert!(!decode(b"a", coding("utf-16le")).1);
}

#[test]
fn line_ends_come_back() {
    for (text, ends, plain) in [("a\nb\n", Ends::Lf, "a\nb\n"), ("a\r\nb", Ends::Crlf, "a\nb"), ("a\rb", Ends::Cr, "a\nb"), ("a\r\nb\n", Ends::Mixed, "a\r\nb\n"), ("", Ends::Lf, "")] {
        assert_eq!(Ends::of(text), ends);
        assert_eq!(ends.plain(text.into()), plain);
        assert_eq!(ends.written(plain.into()), text);
    }
}

#[test]
fn steps_are_measured() {
    assert_eq!(Indent::of("a\n  b\n    c\n  d\n"), Some(Indent::Spaces(2)));
    assert_eq!(Indent::of("a {\n    b {\n        c\n    }\n}\n"), Some(Indent::Spaces(4)));
    assert_eq!(Indent::of("a\n\tb\n\t\tc\n"), Some(Indent::Tab));
    assert_eq!(Indent::of("/*\n * a\n */\n"), None);
}

#[test]
fn saving_keeps_what_the_file_is() {
    let dir = tempfile::tempdir().unwrap();
    let (file, link) = (dir.path().join("a.sh"), dir.path().join("link"));
    std::fs::write(&file, "old").unwrap();
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o750)).unwrap();
    symlink("a.sh", &link).unwrap();
    let seen = Stamp::of(&file);
    let new = save(&link, b"new", seen, &no).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(std::fs::metadata(&file).unwrap().mode() & 0o7777, 0o750);
    assert_eq!(Stamp::of(&file), Some(new));
    // Nothing is left behind.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn a_file_someone_else_changed_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a");
    std::fs::write(&file, "old").unwrap();
    let seen = Stamp::of(&file);
    std::fs::write(&file, "theirs").unwrap();
    assert!(matches!(save(&file, b"mine", seen, &no), Err(Refused::Changed)));
    assert_eq!(std::fs::read(&file).unwrap(), b"theirs");
    save(&file, b"mine", None, &no).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"mine");
}

#[test]
fn hard_links_stay_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::write(&a, "a long old text").unwrap();
    std::fs::hard_link(&a, &b).unwrap();
    let kept = std::cell::Cell::new(false);
    let spare = || {
        kept.set(true);
        Ok(())
    };
    save(&a, b"new", Stamp::of(&a), &spare).unwrap();
    assert!(kept.get());
    assert_eq!(std::fs::read(&b).unwrap(), b"new");
    // Without a safe copy nothing is touched.
    assert!(save(&a, b"newer", None, &|| Err(io::Error::from_raw_os_error(libc::ENOSPC))).is_err());
    assert_eq!(std::fs::read(&b).unwrap(), b"new");
}

#[test]
fn read_only_files_and_folders() {
    if sys::uid() == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a");
    std::fs::write(&file, "old").unwrap();
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o444)).unwrap();
    assert!(!may_write(&file));
    assert!(matches!(save(&file, b"new", None, &no), Err(Refused::Failed(e)) if e.kind() == ErrorKind::PermissionDenied));
    assert_eq!(std::fs::read(&file).unwrap(), b"old");
    // The folder takes no new files, but the file itself may be written.
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o644)).unwrap();
    std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(0o555)).unwrap();
    let done = save(&file, b"new", None, &|| Ok(()));
    std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(0o755)).unwrap();
    done.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
}

#[test]
fn a_file_that_is_gone_is_made_again() {
    let dir = tempfile::tempdir().unwrap();
    let (file, link) = (dir.path().join("a"), dir.path().join("link"));
    save(&file, b"x", None, &no).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"x");
    symlink("b", &link).unwrap();
    save(&link, b"y", None, &no).unwrap();
    assert_eq!(std::fs::read(dir.path().join("b")).unwrap(), b"y");
}

/// /dev/full takes no byte, but it is no file; a drive that is full needs one that is small.
#[test]
fn a_full_drive_leaves_the_old_text() {
    let Some(dir) = std::env::var_os("OBSIDRA_SMALL_DRIVE") else {
        let small = tempfile::tempdir().unwrap();
        let script = "mount -t tmpfs -o size=8m none \"$1\" && OBSIDRA_SMALL_DRIVE=\"$1\" exec \"$2\" --exact text::tests::a_full_drive_leaves_the_old_text --nocapture";
        let out = std::process::Command::new("unshare").args(["-Urm", "sh", "-c", script, "sh"]).arg(small.path()).arg(std::env::current_exe().unwrap()).output();
        // Not every system lets users do this.
        let Ok(out) = out else { return };
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("really ran") && out.status.success() || text.contains("not permitted") || text.contains("unshare"), "{text}");
        return;
    };
    let (file, twin) = (Path::new(&dir).join("a"), Path::new(&dir).join("b"));
    std::fs::write(&file, "old").unwrap();
    let big = vec![b'x'; 64 << 20];
    assert!(matches!(save(&file, &big, None, &no), Err(Refused::Failed(e)) if e.raw_os_error() == Some(libc::ENOSPC)));
    std::fs::hard_link(&file, &twin).unwrap();
    assert!(matches!(save(&file, &big, None, &|| Ok(())), Err(Refused::Failed(e)) if e.raw_os_error() == Some(libc::ENOSPC)));
    assert_eq!(std::fs::read(&file).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    println!("really ran");
}
