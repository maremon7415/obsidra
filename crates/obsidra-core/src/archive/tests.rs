use super::*;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

const QUIET: OnProgress = &|_| {};

fn go(file: &Path, to: &Path) -> Result<Extracted> {
    extract(file, None, to, &Cancel::default(), QUIET)
}

fn listing(dir: &Path) -> Vec<String> {
    let mut all: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    all.sort();
    all
}

/// A folder with the awkward things: empty file and folder, link, private mode, big text, odd name.
fn sample(at: &Path) -> PathBuf {
    let src = at.join("My stuff");
    fs::create_dir_all(src.join("sub/deeper")).unwrap();
    fs::create_dir(src.join("nothing here")).unwrap();
    fs::write(src.join("empty"), "").unwrap();
    fs::write(src.join("sub/deeper/größe.txt"), "hello").unwrap();
    fs::write(src.join("sub/big.txt"), "obsidra ".repeat(400_000)).unwrap();
    fs::write(src.join("run.sh"), "#!/bin/sh").unwrap();
    fs::set_permissions(src.join("run.sh"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::File::open(src.join("run.sh")).unwrap().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_001)).unwrap();
    symlink("run.sh", src.join("link")).unwrap();
    src
}

const FORMATS: [Format; 5] = [Format::Zip, Format::SevenZ, Format::TarGz, Format::TarXz, Format::TarZst];

#[test]
fn round_trips() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    for format in FORMATS {
        for level in [Level::Fast, Level::Normal, Level::Small] {
            let options = Options { format, level, password: None };
            let made = create(&t.path().join(format!("a.{}", format.extension())), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
            let out = tempfile::tempdir().unwrap();
            let got = go(&made, out.path()).unwrap();
            assert_eq!(got.items, [out.path().join("My stuff")], "{format:?}");
            assert!(got.skipped.is_empty(), "{format:?} {:?}", got.skipped);
            assert_eq!(listing(out.path()), ["My stuff"]);
            let root = out.path().join("My stuff");
            assert_eq!(listing(&root), ["empty", "link", "nothing here", "run.sh", "sub"], "{format:?}");
            assert_eq!(fs::read(root.join("sub/big.txt")).unwrap(), fs::read(src.join("sub/big.txt")).unwrap());
            assert_eq!(fs::read_to_string(root.join("sub/deeper/größe.txt")).unwrap(), "hello");
            assert_eq!(fs::read_link(root.join("link")).unwrap(), Path::new("run.sh"));
            let run = fs::metadata(root.join("run.sh")).unwrap();
            assert_eq!((run.mode() & 0o777, run.mtime()), (0o700, 1_500_000_001), "{format:?}");
            fs::remove_file(made).unwrap();
        }
    }
}

#[test]
fn browses_and_picks() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    for format in FORMATS {
        let options = Options { format, level: Level::Fast, password: None };
        let file = create(&t.path().join(format!("b.{}", format.extension())), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
        let top = entries(&file, Path::new("")).unwrap();
        assert_eq!(top.len(), 1);
        assert!(top[0].is_dir() && *top[0].dir == *file.join(""));
        let sub = entries(&file, Path::new("My stuff/sub")).unwrap();
        let big = sub.iter().find(|e| e.name == "big.txt").unwrap();
        assert_eq!((big.size, big.path()), (3_200_000, file.join("My stuff/sub/big.txt")));
        assert!(entries(&file, Path::new("nope")).is_err());

        let out = tempfile::tempdir().unwrap();
        let members = ["My stuff/sub".into(), "My stuff/run.sh".into()];
        for _ in 0..2 {
            extract(&file, Some(&members), out.path(), &Cancel::default(), QUIET).unwrap();
        }
        // The second time never touches the first.
        assert_eq!(listing(out.path()), ["run (2).sh", "run.sh", "sub", "sub (2)"]);
        assert!(out.path().join("sub/deeper/größe.txt").exists());
    }
}

#[test]
fn passwords() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    for format in [Format::Zip, Format::SevenZ] {
        let options = Options { format, level: Level::Fast, password: Some("pässword".into()) };
        let file = create(&t.path().join(format!("p.{}", format.extension())), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
        let out = tempfile::tempdir().unwrap();
        let why = |r: Result<Extracted>| r.err().unwrap().downcast::<Locked>().unwrap();
        assert_eq!(why(go(&file, out.path())), Locked::Needed);
        assert_eq!(unlock(&file, "wrong").unwrap_err().downcast::<Locked>().unwrap(), Locked::Wrong);
        assert!(listing(out.path()).is_empty());
        // A 7z hides its names, a zip does not.
        assert_eq!(entries(&file, Path::new("")).is_err(), format == Format::SevenZ);
        unlock(&file, "pässword").unwrap();
        go(&file, out.path()).unwrap();
        assert_eq!(fs::read_to_string(out.path().join("My stuff/sub/deeper/größe.txt")).unwrap(), "hello");
    }
}

/// `path` is written as is: the tar crate itself refuses to make these.
fn tar_member(out: &mut Vec<u8>, path: &str, kind: tar::EntryType, link: &str, data: &[u8], mode: u32) {
    let mut h = tar::Header::new_ustar();
    h.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
    h.as_old_mut().linkname[..link.len()].copy_from_slice(link.as_bytes());
    h.set_entry_type(kind);
    h.set_size(data.len() as u64);
    h.set_mode(mode);
    h.set_mtime(1);
    h.set_cksum();
    out.extend(h.as_bytes());
    out.extend(data);
    out.resize(out.len().next_multiple_of(512), 0);
}

#[test]
fn hostile_tar_stays_inside() {
    use tar::EntryType as T;
    let t = tempfile::tempdir().unwrap();
    let secret = t.path().join("secret");
    fs::write(&secret, "mine").unwrap();
    let outside = t.path().to_str().unwrap();
    let mut b = vec![];
    tar_member(&mut b, "ok.txt", T::Regular, "", b"fine", 0o4755);
    tar_member(&mut b, "../climbed", T::Regular, "", b"x", 0o644);
    tar_member(&mut b, "a/../../climbed", T::Regular, "", b"x", 0o644);
    tar_member(&mut b, &format!("{outside}/absolute"), T::Regular, "", b"x", 0o644);
    // Through links the archive makes itself.
    tar_member(&mut b, "door", T::Symlink, outside, b"", 0o777);
    tar_member(&mut b, "door/planted", T::Regular, "", b"x", 0o644);
    tar_member(&mut b, "up", T::Symlink, "../..", b"", 0o777);
    tar_member(&mut b, "up/planted", T::Regular, "", b"x", 0o644);
    // Alone each link stays inside, together they leave.
    tar_member(&mut b, "p/q/r", T::Symlink, "../..", b"", 0o777);
    tar_member(&mut b, "sly", T::Symlink, "p/q/r/../secret", b"", 0o777);
    tar_member(&mut b, "hard", T::Link, secret.to_str().unwrap(), b"", 0o644);
    tar_member(&mut b, "hard2", T::Link, "../secret", b"", 0o644);
    tar_member(&mut b, "twin", T::Link, "ok.txt", b"", 0o644);
    tar_member(&mut b, "null", T::Char, "", b"", 0o666);
    tar_member(&mut b, "pipe", T::Fifo, "", b"", 0o666);
    b.resize(b.len() + 1024, 0);
    let file = t.path().join("evil.tar");
    fs::write(&file, b).unwrap();
    let dest = t.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let got = go(&file, &dest).unwrap();
    assert_eq!(listing(t.path()), ["dest", "evil.tar", "secret"]);
    assert_eq!(listing(&dest), ["evil"]);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "mine");
    let root = got.items[0].clone();
    assert_eq!(fs::metadata(root.join("ok.txt")).unwrap().mode() & 0o7000, 0);
    assert_eq!(fs::metadata(root.join("ok.txt")).unwrap().nlink(), 2);
    assert_eq!(fs::metadata(&secret).unwrap().nlink(), 1);
    for gone in ["null", "pipe", "hard", "hard2"] {
        assert!(!root.join(gone).exists(), "{gone}");
    }
    assert!(root.join("sly").symlink_metadata().is_err());
    assert!(root.join("door").is_dir() && !root.join("door").is_symlink());
    let mut all = vec![root.clone()];
    while let Some(dir) = all.pop() {
        for e in fs::read_dir(dir).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                all.push(e.path());
            } else if let Ok(real) = e.path().canonicalize() {
                assert!(real.starts_with(&root), "{} leaves the archive", e.path().display());
            }
        }
    }
}

#[test]
fn hostile_zip_stays_inside() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("evil.zip");
    let mut z = zip::ZipWriter::new(File::create(&file).unwrap());
    let plain = zip::write::SimpleFileOptions::default();
    for name in ["../climbed", "a/../../climbed", "..\\climbed", "door/planted", "good.txt", "a/b/c.txt"] {
        z.start_file(name, plain).unwrap();
        z.write_all(b"x").unwrap();
    }
    z.add_symlink("door", "/tmp", plain).unwrap();
    z.add_symlink("etc", "/etc/passwd", plain).unwrap();
    z.finish().unwrap();
    let dest = t.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let got = go(&file, &dest).unwrap();
    assert_eq!(listing(t.path()), ["dest", "evil.zip"]);
    assert_eq!(listing(&got.items[0]), ["a", "door", "good.txt"]);
    assert_eq!(got.skipped.len(), 5);
    // Folders nobody listed still show up when browsing.
    assert!(entries(&file, Path::new("a/b")).unwrap().iter().any(|e| e.name == "c.txt"));
}

#[test]
fn endless_names_and_cut_files_fail_cleanly() {
    let t = tempfile::tempdir().unwrap();
    // A "file name" of 64 MB of zeros, 64 KB once packed.
    let mut b = vec![];
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::GNULongName);
    h.set_path("././@LongLink").unwrap();
    h.set_size(64 << 20);
    h.set_cksum();
    b.extend(h.as_bytes());
    b.resize(b.len() + (64 << 20), b'n');
    let bomb = t.path().join("bomb.tar.gz");
    let mut z = flate2::write::GzEncoder::new(File::create(&bomb).unwrap(), flate2::Compression::fast());
    z.write_all(&b).unwrap();
    z.finish().unwrap();
    let why = entries(&bomb, Path::new("")).unwrap_err().to_string();
    assert!(why.contains("far too long"), "{why}");

    let src = sample(t.path());
    for format in FORMATS {
        let options = Options { format, level: Level::Fast, password: None };
        let file = create(&t.path().join(format!("cut.{}", format.extension())), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(go(&file, out.path()).is_err(), "{format:?}");
        assert!(listing(out.path()).is_empty(), "{format:?}");
    }
}

#[test]
fn more_than_the_disk_holds() {
    // A zip that says it holds a petabyte.
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("huge.zip");
    let mut z = zip::ZipWriter::new(File::create(&file).unwrap());
    z.start_file("a", zip::write::SimpleFileOptions::default().large_file(true)).unwrap();
    z.write_all(b"x").unwrap();
    z.finish().unwrap();
    let mut b = fs::read(&file).unwrap();
    let central = b.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    b[central + 24..central + 28].copy_from_slice(&0xfffffffeu32.to_le_bytes());
    // Many copies of the same record add up.
    let end = b.windows(4).rposition(|w| w == b"PK\x05\x06").unwrap();
    let record = b[central..end].to_vec();
    let mut tail = b.split_off(end);
    for _ in 1..60_000 {
        b.extend(&record);
    }
    tail[8..10].copy_from_slice(&60_000u16.to_le_bytes());
    tail[10..12].copy_from_slice(&60_000u16.to_le_bytes());
    tail[12..16].copy_from_slice(&((record.len() * 60_000) as u32).to_le_bytes());
    b.extend(tail);
    fs::write(&file, b).unwrap();
    let out = tempfile::tempdir().unwrap();
    assert_eq!(go(&file, out.path()).err().unwrap().to_string(), "There is not enough free space here for what is in this archive");
    assert!(listing(out.path()).is_empty());
}

#[test]
fn cancel_leaves_nothing() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    fs::create_dir(&src).unwrap();
    for i in 0..200 {
        fs::write(src.join(format!("{i}")), vec![i as u8; 200_000]).unwrap();
    }
    for format in FORMATS {
        let options = Options { format, level: Level::Fast, password: None };
        let to = t.path().join(format!("c.{}", format.extension()));
        let stop = Cancel::default();
        let err = create(&to, std::slice::from_ref(&src), &options, &stop, &|_| stop.cancel()).unwrap_err();
        assert_eq!(err.to_string(), "Cancelled", "{format:?}");
        assert_eq!(listing(t.path()), ["src"], "{format:?}");

        create(&to, std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
        let out = tempfile::tempdir().unwrap();
        let stop = Cancel::default();
        let err = extract(&to, None, out.path(), &stop, &|_| stop.cancel()).err().unwrap();
        assert_eq!(err.to_string(), "Cancelled", "{format:?}");
        assert!(listing(out.path()).is_empty());
        fs::remove_file(to).unwrap();
    }
}

#[test]
fn progress_reaches_the_end() {
    let t = tempfile::tempdir().unwrap();
    fs::write(t.path().join("x"), vec![7; 5_000_000]).unwrap();
    for format in FORMATS {
        let last = Mutex::new(Progress::default());
        let keep: OnProgress = &|p| *last.lock().unwrap() = p;
        let options = Options { format, level: Level::Fast, password: None };
        let file = create(&t.path().join(format!("p.{}", format.extension())), &[t.path().join("x")], &options, &Cancel::default(), keep).unwrap();
        let p = last.lock().unwrap().clone();
        assert!(p.total == 5_000_000 && p.done <= p.total && p.name == "x", "{format:?} {p:?}");
        extract(&file, None, t.path(), &Cancel::default(), keep).unwrap();
        assert!(last.lock().unwrap().total > 0);
    }
}

#[test]
fn smart_folder_and_names() {
    let t = tempfile::tempdir().unwrap();
    fs::write(t.path().join("a.txt"), "a").unwrap();
    fs::write(t.path().join("b.txt"), "b").unwrap();
    let options = Options { format: Format::TarGz, level: Level::Normal, password: None };
    let both = [t.path().join("a.txt"), t.path().join("b.txt")];
    let file = create(&t.path().join("two.tar.gz"), &both, &options, &Cancel::default(), QUIET).unwrap();
    for name in ["two", "two (2)"] {
        assert_eq!(go(&file, t.path()).unwrap().items, [t.path().join(name)]);
        assert_eq!(listing(&t.path().join(name)), ["a.txt", "b.txt"]);
    }
    assert_eq!(fs::metadata(t.path().join("two")).unwrap().mode() & 0o777, 0o755 & fs::metadata(t.path().join("two (2)")).unwrap().mode());
    assert_eq!(free_name(t.path(), OsStr::new("two.tar.gz")), "two (2).tar.gz");
    // An archive never replaces another.
    let again = create(&file, &both[..1], &options, &Cancel::default(), QUIET).unwrap();
    assert_eq!(again, t.path().join("two (2).tar.gz"));

    for (name, want) in [("a.tar.gz", "a"), ("b.part01.rar", "b"), ("c.7z.001", "c"), ("d.v2.zip", "d.v2"), (".zip", ".zip"), ("plain", "plain")] {
        assert_eq!(stem(Path::new(name)), want);
    }
    assert!(is_archive("X.TAR.GZ") && is_archive("a.7z") && !is_archive("zip") && !is_archive(".zip") && !is_archive("a.docx"));
}

#[test]
fn single_compressed_file() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("notes.txt.gz");
    let mut z = flate2::write::GzEncoder::new(File::create(&file).unwrap(), flate2::Compression::fast());
    z.write_all(b"remember").unwrap();
    z.finish().unwrap();
    let inside = entries(&file, Path::new("")).unwrap();
    assert_eq!((inside.len(), inside[0].name.to_str(), inside[0].size), (1, Some("notes.txt"), 8));
    go(&file, t.path()).unwrap();
    assert_eq!(fs::read_to_string(t.path().join("notes.txt")).unwrap(), "remember");
}

#[test]
fn zips_change_in_place() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    let options = Options { format: Format::Zip, level: Level::Normal, password: None };
    let file = create(&t.path().join("z.zip"), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
    fs::write(t.path().join("new.txt"), "new").unwrap();
    let new = [t.path().join("new.txt")];
    add(&file, &new, Path::new("My stuff/sub"), &Cancel::default(), QUIET).unwrap();
    assert!(add(&file, &new, Path::new("My stuff/sub"), &Cancel::default(), QUIET).is_err());
    remove(&file, &["My stuff/sub/deeper".into(), "My stuff/run.sh".into()], &Cancel::default()).unwrap();
    let names = |inner: &str| {
        let mut n: Vec<_> = entries(&file, Path::new(inner)).unwrap().into_iter().map(|e| e.name.into_string().unwrap()).collect();
        n.sort();
        n
    };
    assert_eq!(names("My stuff"), ["empty", "link", "nothing here", "sub"]);
    assert_eq!(names("My stuff/sub"), ["big.txt", "new.txt"]);
    go(&file, &t.path().join("nothing here/..").canonicalize().unwrap_or(t.path().into())).unwrap();
}

/// Rar can't be written here, but a stored member is only a few headers.
fn rar5(members: &[(&str, &[u8], u64)]) -> Vec<u8> {
    fn vint(mut n: u64) -> Vec<u8> {
        let mut out = vec![];
        while n > 127 {
            out.push(n as u8 | 128);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = flate2::Crc::new();
        c.update(bytes);
        c.sum()
    }
    fn block(out: &mut Vec<u8>, body: Vec<u8>) {
        let sized = [vint(body.len() as u64), body].concat();
        out.extend(crc(&sized).to_le_bytes());
        out.extend(sized);
    }
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    block(&mut out, vec![1, 0, 0]);
    for (name, data, mode) in members {
        // type, has data, packed size, has CRC, size, mode, CRC, stored, made on Unix, name
        let mut b = [vec![2, 2], vint(data.len() as u64), vec![4], vint(data.len() as u64), vint(*mode)].concat();
        b.extend(crc(data).to_le_bytes());
        b.extend([0, 1]);
        b.extend(vint(name.len() as u64));
        b.extend(name.as_bytes());
        block(&mut out, b);
        out.extend(*data);
    }
    block(&mut out, vec![5, 0, 0]);
    out
}

#[test]
fn reads_rar() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("r.rar");
    fs::write(&file, rar5(&[("dir/a.txt", b"from a rar", 0o100640), ("../out", b"x", 0o100644), ("tool", b"#!", 0o104755)])).unwrap();
    assert_eq!(entries(&file, Path::new("dir")).unwrap()[0].size, 10);
    let got = go(&file, t.path()).unwrap();
    assert_eq!(got.skipped, ["../out"]);
    let root = &got.items[0];
    assert_eq!(fs::read_to_string(root.join("dir/a.txt")).unwrap(), "from a rar");
    assert_eq!(fs::metadata(root.join("dir/a.txt")).unwrap().mode() & 0o7777, 0o640);
    assert_eq!(fs::metadata(root.join("tool")).unwrap().mode() & 0o7000, 0);
    if let Some(keep) = std::env::var_os("OBSIDRA_KEEP_RAR") {
        fs::copy(&file, keep).unwrap();
    }
    assert!(remove(&file, &["tool".into()], &Cancel::default()).is_err());
}

#[test]
fn opens_one_member_and_foreign_kinds() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    let options = Options { format: Format::SevenZ, level: Level::Fast, password: None };
    let file = create(&t.path().join("o.7z"), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
    // SAFETY: no other test reads this variable.
    unsafe { std::env::set_var("XDG_CACHE_HOME", t.path().join("cache")) };
    let opened = open_member(&file, Path::new("My stuff/sub/deeper/größe.txt"), &Cancel::default(), QUIET).unwrap();
    assert_eq!(fs::read_to_string(&opened).unwrap(), "hello");
    assert!(opened.ends_with("größe.txt") && fs::metadata(&opened).unwrap().mode() & 0o777 == 0o400);
    assert!(open_member(&file, Path::new("My stuff/link"), &Cancel::default(), QUIET).is_err());

    if !has_bsdtar() {
        return;
    }
    let iso = t.path().join("disc.iso");
    let made = Command::new("bsdtar").arg("-c").arg("--format=iso9660").arg("-f").arg(&iso).arg("-C").arg(&src).args(["run.sh", "sub"]).status().unwrap();
    assert!(made.success());
    assert!(entries(&iso, Path::new("sub")).unwrap().iter().any(|e| e.name == "big.txt" && e.size == 3_200_000));
    let out = tempfile::tempdir().unwrap();
    go(&iso, out.path()).unwrap();
    assert_eq!(listing(&out.path().join("disc")), ["run.sh", "sub"]);
}
