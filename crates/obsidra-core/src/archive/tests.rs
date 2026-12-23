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

const FORMATS: [Format; 7] = [Format::Zip, Format::SevenZ, Format::Tar, Format::TarGz, Format::TarBz2, Format::TarXz, Format::TarZst];

#[test]
fn round_trips() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    for format in FORMATS {
        for level in [Level::Fast, Level::Normal, Level::Small] {
            let options = Options { format, level, password: None, split: None };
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
        let options = Options { format, level: Level::Fast, password: None, split: None };
        let file = create(&t.path().join(format!("b.{}", format.extension())), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
        let top = entries(&file, Path::new("")).unwrap();
        assert_eq!(top.len(), 1);
        assert!(top[0].is_dir() && *top[0].dir == *file.join(""));
        let sub = entries(&file, Path::new("My stuff/sub")).unwrap();
        let big = sub.iter().find(|e| e.name == "big.txt").unwrap();
        assert_eq!((big.size, big.path()), (3_200_000, file.join("My stuff/sub/big.txt")));
        assert!(entries(&file, Path::new("nope")).is_err());

        assert!(files(&file).unwrap().contains(&("My stuff/sub/big.txt".into(), 3_200_000)));
        let mut got = vec![];
        let wanted = |p: &Path| p.starts_with("My stuff/sub");
        read_members(&file, &wanted, 1000, &mut |p, bytes| {
            got.push((p.file_name().unwrap().to_owned(), bytes));
            true
        })
        .unwrap();
        got.sort();
        assert_eq!(got, [("big.txt".into(), vec![]), ("größe.txt".into(), b"hello".to_vec())], "{format:?}: one is too large");
        let mut calls = 0;
        read_members(&file, &wanted, 1000, &mut |_, _| {
            calls += 1;
            false
        })
        .unwrap();
        assert_eq!(calls, 1);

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
        let options = Options { format, level: Level::Fast, password: Some("pässword".into()), split: None };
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
        let options = Options { format, level: Level::Fast, password: None, split: None };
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
        let options = Options { format, level: Level::Fast, password: None, split: None };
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
        let options = Options { format, level: Level::Fast, password: None, split: None };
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
    let options = Options { format: Format::TarGz, level: Level::Normal, password: None, split: None };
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
    assert!(change(&file, &Change::Remove(vec!["tool".into()]), &Cancel::default(), QUIET).is_err());
}

#[test]
fn opens_one_member_and_foreign_kinds() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    let options = Options { format: Format::SevenZ, level: Level::Fast, password: None, split: None };
    let file = create(&t.path().join("o.7z"), std::slice::from_ref(&src), &options, &Cancel::default(), QUIET).unwrap();
    // SAFETY: no other test reads this variable.
    unsafe { std::env::set_var("XDG_CACHE_HOME", t.path().join("cache")) };
    let opened = open_member(&file, Path::new("My stuff/sub/deeper/größe.txt"), &Cancel::default(), QUIET).unwrap();
    assert_eq!(fs::read_to_string(&opened).unwrap(), "hello");
    assert!(opened.ends_with("größe.txt") && fs::metadata(&opened).unwrap().mode() & 0o777 == 0o600);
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

/// Everything in an archive: path, contents or link target, and permissions.
fn contents(file: &Path) -> Vec<(String, Vec<u8>, u32)> {
    let out = tempfile::tempdir().unwrap();
    let root = extract_to_own_folder(file, out.path(), &Cancel::default(), QUIET).unwrap();
    assert!(root.skipped.is_empty(), "{:?}", root.skipped);
    let (mut all, mut left) = (vec![], vec![root.items[0].clone()]);
    while let Some(dir) = left.pop() {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let (meta, path) = (e.metadata().unwrap(), e.path());
            let name = path.strip_prefix(&root.items[0]).unwrap().to_str().unwrap().to_string();
            if meta.is_dir() {
                all.push((name + "/", vec![], meta.mode() & 0o777));
                left.push(path);
            } else if meta.is_symlink() {
                all.push((name, fs::read_link(path).unwrap().into_os_string().into_vec(), 0));
            } else {
                all.push((name, fs::read(path).unwrap(), meta.mode() & 0o777));
            }
        }
    }
    all.sort();
    all
}

fn have(file: &Path) -> Vec<String> {
    contents(file).into_iter().map(|(name, ..)| name).collect()
}

fn text(file: &Path, name: &str) -> String {
    String::from_utf8(contents(file).into_iter().find(|(n, ..)| n == name).unwrap_or_else(|| panic!("{name}")).1).unwrap()
}

fn edit(file: &Path, what: Change) -> Result<Vec<crate::ops::Step>> {
    change(file, &what, &Cancel::default(), QUIET)
}

#[test]
fn changes_every_kind() {
    let t = crate::ops::tests::dir();
    let src = sample(t.path());
    let new = t.path().join("new.txt");
    fs::write(&new, "new").unwrap();
    for (format, password) in FORMATS.iter().map(|f| (*f, None)).chain([(Format::Zip, Some("s3cret")), (Format::SevenZ, Some("s3cret"))]) {
        let how = Options { format, level: Level::Fast, password: password.map(Into::into), split: None };
        let file = create(&t.path().join(format!("e.{}", format.extension())), std::slice::from_ref(&src), &how, &Cancel::default(), QUIET).unwrap();
        let add = |into: &str, clash| Change::Add { sources: vec![new.clone()], into: into.into(), clash };
        if let Some(p) = password {
            let why = edit(&file, add("My stuff", Clash::Refuse)).unwrap_err();
            assert_eq!(why.downcast::<Locked>().unwrap(), Locked::Needed);
            unlock(&file, p).unwrap();
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let (first, bytes) = (contents(&file), fs::read(&file).unwrap());

        let steps = edit(&file, add("My stuff/sub", Clash::Refuse)).unwrap();
        assert_eq!(text(&file, "My stuff/sub/new.txt"), "new", "{format:?}");
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o640);
        assert_eq!(contents(&file).len(), first.len() + 1);
        let report = crate::ops::undo(&crate::ops::Undo { label: String::new(), steps }, &crate::ops::Control::default());
        assert!(report.failed.is_empty(), "{report:?}");
        assert_eq!(fs::read(&file).unwrap(), bytes, "undo brings back the very same archive");

        edit(&file, add("My stuff/sub", Clash::Refuse)).unwrap();
        assert_eq!(clashes(&file, std::slice::from_ref(&new), Path::new("My stuff/sub")).unwrap(), ["new.txt"]);
        let before = fs::read(&file).unwrap();
        assert!(edit(&file, add("My stuff/sub", Clash::Refuse)).unwrap_err().to_string().contains("already in this archive"));
        assert_eq!(fs::read(&file).unwrap(), before, "a refusal changes nothing");
        edit(&file, add("My stuff/sub", Clash::KeepBoth)).unwrap();
        fs::write(&new, "newer").unwrap();
        edit(&file, add("My stuff/sub", Clash::Replace)).unwrap();
        assert_eq!((text(&file, "My stuff/sub/new.txt"), text(&file, "My stuff/sub/new (2).txt")), ("newer".into(), "new".into()));
        fs::write(&new, "new").unwrap();

        edit(&file, Change::NewFolder("My stuff/sub/Fresh".into())).unwrap();
        edit(&file, Change::Rename(vec![("My stuff/sub".into(), "My stuff/Über".into()), ("My stuff/run.sh".into(), "go.sh".into())])).unwrap();
        assert!(edit(&file, Change::Rename(vec![("My stuff".into(), "My stuff/in/itself".into())])).is_err());
        assert!(edit(&file, Change::Rename(vec![("go.sh".into(), "../go.sh".into())])).is_err());
        let swap = [("go.sh", "My stuff/empty"), ("My stuff/empty", "go.sh")];
        for _ in 0..2 {
            edit(&file, Change::Rename(swap.iter().map(|(a, b)| (a.into(), b.into())).collect())).unwrap();
            assert!(holds(&file, Path::new("go.sh")) && !holds(&file, Path::new("run.sh")));
        }
        let kept = contents(&file).into_iter().find(|(n, ..)| n == "go.sh").unwrap();
        assert_eq!((kept.1.as_slice(), kept.2), (&b"#!/bin/sh"[..], 0o700));
        edit(&file, Change::Remove(vec!["My stuff/Über/new.txt".into(), "My stuff/Über/new (2).txt".into(), "My stuff/nothing here".into()])).unwrap();
        edit(&file, Change::Update { member: "go.sh".into(), with: new.clone() }).unwrap();
        let updated = contents(&file).into_iter().find(|(n, ..)| n == "go.sh").unwrap();
        assert_eq!((updated.1.as_slice(), updated.2), (&b"new"[..], 0o700), "{format:?}");
        let want = ["My stuff/", "My stuff/empty", "My stuff/link", "My stuff/Über/", "My stuff/Über/Fresh/", "My stuff/Über/big.txt", "My stuff/Über/deeper/", "My stuff/Über/deeper/größe.txt", "go.sh"];
        assert_eq!(have(&file), want, "{format:?}");
        assert_eq!(test(&file, &Cancel::default(), QUIET).unwrap().files, 4 + u64::from(format.can_encrypt()), "{format:?}");

        if password.is_some() {
            // Still locked, new files too. A second name knows no password yet.
            let copy = t.path().join("copy").with_extension(format.extension());
            fs::copy(&file, &copy).unwrap();
            assert_eq!(go(&copy, t.path()).err().unwrap().downcast::<Locked>().unwrap(), Locked::Needed);
            assert_eq!(entries(&copy, Path::new("")).is_err(), format == Format::SevenZ);
            fs::remove_file(copy).unwrap();
        }
        // Another program agrees. Not every 7z knows zst.
        if format != Format::TarZst && Command::new("7z").stdout(Stdio::null()).status().is_ok() {
            let ok = Command::new("7z").args(["t", &format!("-p{}", password.unwrap_or_default())]).arg(&file).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
            assert!(ok.success(), "{format:?}");
        }
        assert!(!listing(t.path()).iter().any(|n| n.starts_with(".obsidra")));
        fs::remove_file(file).unwrap();
    }
}

#[test]
fn unchanged_members_are_copied_as_they_are() {
    let t = crate::ops::tests::dir();
    let new = t.path().join("n.txt");
    fs::write(&new, "n").unwrap();
    let file = t.path().join("raw.zip");
    let mut z = zip::ZipWriter::new(File::create(&file).unwrap());
    let packed = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
    z.set_comment("about this").unwrap();
    z.start_file("a.txt", packed).unwrap();
    z.write_all("words ".repeat(5000).as_bytes()).unwrap();
    z.finish().unwrap();
    let raw = |file: &Path, name: &str| {
        let mut z = zip::ZipArchive::new(File::open(file).unwrap()).unwrap();
        let at = z.index_for_name(name).unwrap();
        let mut out = vec![];
        z.by_index_raw(at).unwrap().read_to_end(&mut out).unwrap();
        (out, z.comment().to_vec())
    };
    let before = raw(&file, "a.txt");
    edit(&file, Change::Add { sources: vec![new], into: "".into(), clash: Clash::Refuse }).unwrap();
    edit(&file, Change::Rename(vec![("a.txt".into(), "b.txt".into())])).unwrap();
    assert_eq!(raw(&file, "b.txt"), before);
}

#[test]
fn what_can_not_be_written_is_refused() {
    let t = crate::ops::tests::dir();
    let new = t.path().join("n.txt");
    fs::write(&new, "n").unwrap();
    let make = |name: &str, members: &[&str]| {
        let file = t.path().join(name);
        let mut z = zip::ZipWriter::new(File::create(&file).unwrap());
        for m in members {
            z.start_file(*m, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"x").unwrap();
        }
        z.finish().unwrap();
        file
    };
    let why = |file: &Path| {
        let before = fs::read(file).unwrap();
        let e = edit(file, Change::Add { sources: vec![new.clone()], into: "".into(), clash: Clash::Refuse }).unwrap_err().to_string();
        assert_eq!(fs::read(file).unwrap(), before);
        e
    };
    assert!(why(&make("signed.jar", &["META-INF/MANIFEST.MF", "META-INF/CERT.SF", "a"])).contains("signed"));
    assert!(why(&make("doc.zip", &["_xmlsignatures/sig1.xml", "a"])).contains("signed"));
    let plain = make("plain.zip", &["a", "b"]);
    let bytes = fs::read(&plain).unwrap();

    let sfx = t.path().join("sfx.zip");
    fs::write(&sfx, [b"#!/bin/sh\nexit\n".to_vec(), bytes.clone()].concat()).unwrap();
    assert!(why(&sfx).contains("program in front"));

    // An APK signing block sits before the directory.
    let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let block = b"12345678APK Sig Block 42";
    let mut apk = [&bytes[..central], block, &bytes[central..]].concat();
    let end = apk.windows(4).rposition(|w| w == b"PK\x05\x06").unwrap();
    apk[end + 16..end + 20].copy_from_slice(&((central + block.len()) as u32).to_le_bytes());
    let file = t.path().join("app.zip");
    fs::write(&file, apk).unwrap();
    assert!(why(&file).contains("signed"));

    let twice = t.path().join("twice.zip");
    // Both files are called "a" now.
    fs::write(&twice, bytes.iter().map(|&b| if b == b'b' { b'a' } else { b }).collect::<Vec<_>>()).unwrap();
    let said = why(&twice);
    assert!(said.contains("same name"), "{said}");

    let how = Options { format: Format::SevenZ, split: Some(200), ..Options::default() };
    let parts_of = create(&t.path().join("cut.7z"), &[plain.clone(), sfx], &how, &Cancel::default(), QUIET).unwrap();
    assert!(why(&parts_of).contains("split into parts"));
    for (name, yes) in [("a.zip", true), ("a.tar.zst", true), ("a.rar", false), ("a.7z.001", false), ("a.iso", false), ("a.txt", false)] {
        assert_eq!(may_change(Path::new(name)), yes, "{name}");
    }
}

#[test]
fn tar_headers_survive_a_change() {
    use tar::EntryType as T;
    let t = crate::ops::tests::dir();
    let mut b = vec![];
    // An attribute and an owner no part of Obsidra understands.
    let record = b"30 SCHILY.xattr.user.x=colour\n";
    tar_member(&mut b, "PaxHeaders/a", T::XHeader, "", record, 0o644);
    tar_member(&mut b, "dir/a", T::Regular, "", b"alpha", 0o4711);
    tar_member(&mut b, "dir/twin", T::Link, "dir/a", b"", 0o644);
    tar_member(&mut b, "pipe", T::Fifo, "", b"", 0o600);
    tar_member(&mut b, "../odd", T::Regular, "", b"odd", 0o600);
    b.resize(b.len() + 1024, 0);
    let file = t.path().join("t.tar");
    fs::write(&file, b).unwrap();
    let long = format!("{}/ü", "long ".repeat(30).trim_end());
    edit(&file, Change::NewFolder("long".into())).unwrap();
    edit(&file, Change::Rename(vec![("long".into(), "x".into()), ("dir".into(), long.split('/').next().unwrap().into())])).unwrap();
    let renamed = long.split('/').next().unwrap();
    let mut seen = vec![];
    let mut tar = tar::Archive::new(File::open(&file).unwrap());
    for e in tar.entries().unwrap() {
        let mut e = e.unwrap();
        let link = e.link_name_bytes().map(|l| String::from_utf8(l.into_owned()).unwrap());
        let xattr = e.pax_extensions().unwrap().is_some_and(|mut p| p.any(|p| p.unwrap().key() == Ok("SCHILY.xattr.user.x")));
        seen.push((String::from_utf8(e.path_bytes().into_owned()).unwrap(), link.unwrap_or_default(), e.header().mode().unwrap() & 0o7777, xattr));
    }
    let want = [(format!("{renamed}/a"), String::new(), 0o4711, true), (format!("{renamed}/twin"), format!("{renamed}/a"), 0o644, false), ("pipe".into(), String::new(), 0o600, false), ("../odd".into(), String::new(), 0o600, false)];
    assert_eq!(seen[..4], want);
    // The twin has no contents of its own.
    assert!(edit(&file, Change::Remove(vec![format!("{renamed}/a").into()])).unwrap_err().to_string().contains("second name"));
    edit(&file, Change::Remove(vec![renamed.into()])).unwrap();
    assert_eq!(entries(&file, Path::new("")).unwrap().len(), 1);
}

#[test]
fn a_failed_change_leaves_the_archive() {
    let t = crate::ops::tests::dir();
    let src = sample(t.path());
    for format in FORMATS {
        let how = Options { format, ..Options::default() };
        let file = create(&t.path().join(format!("k.{}", format.extension())), std::slice::from_ref(&src), &how, &Cancel::default(), QUIET).unwrap();
        let before = fs::read(&file).unwrap();
        let stop = Cancel::default();
        let add = Change::Add { sources: vec![src.join("sub/big.txt")], into: "".into(), clash: Clash::Refuse };
        assert_eq!(change(&file, &add, &stop, &|_| stop.cancel()).unwrap_err().to_string(), "Cancelled", "{format:?}");
        assert_eq!(fs::read(&file).unwrap(), before);
        // Damage in the middle is found, by a change where it matters and by the test always.
        let mut bad = before.clone();
        let middle = bad.len() / 3;
        bad[middle..middle + 40].iter_mut().for_each(|b| *b ^= 0x5a);
        if format != Format::Tar {
            fs::write(&file, &bad).unwrap();
            assert!(test(&file, &Cancel::default(), QUIET).is_err(), "{format:?}");
        }
        fs::remove_file(file).unwrap();
        assert!(!listing(t.path()).iter().any(|n| n.starts_with(".obsidra")));
    }
}

#[test]
fn split_and_joined() {
    let t = tempfile::tempdir().unwrap();
    let mut noise = vec![0u8; 1_000_000];
    File::open("/dev/urandom").unwrap().read_exact(&mut noise).unwrap();
    let whole = t.path().join("film.mkv");
    fs::write(&whole, &noise).unwrap();
    let made = split(&whole, 300_000, &Cancel::default(), QUIET).unwrap();
    assert_eq!(made.iter().map(|p| fs::metadata(p).unwrap().len()).collect::<Vec<_>>(), [300_000, 300_000, 300_000, 100_000]);
    let joined = join(&made[2], &Cancel::default(), QUIET).unwrap();
    assert_eq!(joined, t.path().join("film (2).mkv"));
    assert_eq!(fs::read(&joined).unwrap(), noise);
    // The second set gets a name of its own, all of it.
    let again = split(&whole, 600_000, &Cancel::default(), QUIET).unwrap();
    assert_eq!(again[1], t.path().join("film (2).mkv.002"));
    fs::remove_file(&made[1]).unwrap();
    assert!(join(&made[0], &Cancel::default(), QUIET).unwrap_err().to_string().starts_with("Part 002"));
    assert!(split(&whole, 1, &Cancel::default(), QUIET).is_err() && split(&whole, 2_000_000, &Cancel::default(), QUIET).is_err());
    assert!(is_part("a.001") && !is_part("a.000") && !is_part(".001") && !is_part("a.01") && !is_part("ü"));

    for format in [Format::Zip, Format::SevenZ] {
        let how = Options { format, level: Level::Fast, password: Some("p".into()), split: Some(400_000) };
        let first = create(&t.path().join(format!("v.{}", format.extension())), std::slice::from_ref(&whole), &how, &Cancel::default(), QUIET).unwrap();
        assert_eq!((first.extension().unwrap().to_str(), parts(&first).unwrap().len()), (Some("001"), 3), "{format:?}");
        unlock(&first, "p").unwrap();
        assert_eq!(contents(&first)[0].1, noise);
        let small = create(&t.path().join(format!("s.{}", format.extension())), std::slice::from_ref(&made[3]), &how, &Cancel::default(), QUIET).unwrap();
        assert_eq!(small.extension().unwrap().to_str(), Some(format.extension()), "one part needs no number");
    }
}

#[test]
fn between_kinds() {
    let t = tempfile::tempdir().unwrap();
    let src = sample(t.path());
    let how = |format| Options { format, level: Level::Fast, ..Options::default() };
    let zip = create(&t.path().join("a.zip"), std::slice::from_ref(&src), &how(Format::Zip), &Cancel::default(), QUIET).unwrap();
    let want = contents(&zip);
    let mut from = zip;
    for format in [Format::SevenZ, Format::TarGz, Format::TarXz, Format::Tar, Format::TarZst, Format::TarBz2, Format::Zip] {
        let made = convert(&from, &t.path().join(format!("c.{}", format.extension())), &how(format), &Cancel::default(), QUIET).unwrap();
        from = made.items[0].clone();
        assert_eq!(contents(&from), want, "{format:?}");
    }
}

#[test]
fn old_zip_encryption_stays() {
    use zip::unstable::write::FileOptionsExt;
    let t = crate::ops::tests::dir();
    let file = t.path().join("old.zip");
    let mut z = zip::ZipWriter::new(File::create(&file).unwrap());
    z.start_file("a", zip::write::SimpleFileOptions::default().with_deprecated_encryption(b"pw").unwrap()).unwrap();
    z.write_all(b"alpha").unwrap();
    z.finish().unwrap();
    fs::write(t.path().join("b"), "beta").unwrap();
    // Taking out and renaming need no password, adding does.
    edit(&file, Change::Rename(vec![("a".into(), "c".into())])).unwrap();
    unlock(&file, "pw").unwrap();
    edit(&file, Change::Add { sources: vec![t.path().join("b")], into: "".into(), clash: Clash::Refuse }).unwrap();
    assert_eq!((text(&file, "c"), text(&file, "b")), ("alpha".into(), "beta".into()));
    let mut z = zip::ZipArchive::new(File::open(&file).unwrap()).unwrap();
    for i in 0..2 {
        assert!(z.by_index_raw(i).unwrap().encrypted() && z.get_aes_verification_key_and_salt(i).unwrap().is_none());
    }
}

/// Bytes that don't pack.
fn noise(len: usize) -> Vec<u8> {
    let mut n = 1u64;
    (0..len)
        .map(|_| {
            n ^= n << 13;
            n ^= n >> 7;
            n ^= n << 17;
            (n >> 32) as u8
        })
        .collect()
}

#[test]
fn packs_in_pieces() {
    use super::cores::{Pieces, Way, XzBlocks, hopeless, xz_plan};
    let text: Vec<u8> = (0..400_000).flat_map(|n: u32| format!("{} ", n % 7919).into_bytes()).collect();
    assert!(hopeless(&noise(100_000)) && !hopeless(&text) && !hopeless(b"short"));
    // Text, then noise, then text again, over the edges of the pieces.
    let all = [&text[..1_500_000], &noise(2_200_000), &text[..], &noise(77)].concat();
    for len in [0, 1, 1 << 20, (1 << 20) + 1, all.len()] {
        for way in [Way::Deflate, Way::Gz, Way::Bz2] {
            let mut w = Pieces::new(vec![], way, 6).unwrap();
            // In uneven steps.
            for part in all[..len].chunks(77_777) {
                w.write_all(part).unwrap();
            }
            let (packed, sum, size) = w.finish().unwrap();
            let mut back = vec![];
            match way {
                Way::Deflate => {
                    assert_eq!(size, packed.len() as u64);
                    let mut c = flate2::Crc::new();
                    c.update(&all[..len]);
                    assert_eq!(sum, c.sum());
                    flate2::read::DeflateDecoder::new(&packed[..]).read_to_end(&mut back).unwrap()
                }
                // One member only: some readers stop after the first.
                Way::Gz => flate2::read::GzDecoder::new(&packed[..]).read_to_end(&mut back).unwrap(),
                Way::Bz2 => bzip2::read::MultiBzDecoder::new(&packed[..]).read_to_end(&mut back).unwrap(),
            };
            assert!(back == all[..len], "{len}");
        }
    }

    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("a.xz");
    let mut how = lzma_rust2::XzOptions::with_preset(1);
    how.set_block_size(std::num::NonZeroU64::new(1 << 20));
    let mut w = lzma_rust2::XzWriterMt::new(File::create(&file).unwrap(), how, 2).unwrap();
    w.write_all(&all).unwrap();
    w.finish().unwrap();
    let read = |file: &Path| -> io::Result<Vec<u8>> {
        let mut f = File::open(file)?;
        let plan = xz_plan(&mut f).expect("several blocks");
        f.seek(SeekFrom::Start(12))?;
        let mut out = vec![];
        XzBlocks::new(f, plan).read_to_end(&mut out)?;
        Ok(out)
    };
    assert!(read(&file).unwrap() == all);
    // Damage in the middle is found.
    let mut bytes = fs::read(&file).unwrap();
    let half = bytes.len() / 2;
    bytes[half] ^= 1;
    fs::write(&file, &bytes).unwrap();
    assert!(read(&file).is_err());
    bytes.truncate(half);
    fs::write(&file, &bytes).unwrap();
    assert!(xz_plan(&mut File::open(&file).unwrap()).is_none(), "without its end the usual reader takes it");
}

#[test]
fn large_and_packed_files() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Größe");
    fs::create_dir(&src).unwrap();
    // Larger than what is packed whole, one that packs and one that does not.
    fs::write(src.join("a text"), "obsidra ".repeat(700_000)).unwrap();
    fs::write(src.join("film.mp4"), noise(5_000_000)).unwrap();
    fs::write(src.join("photo.jpg"), noise(200_000)).unwrap();
    for n in 0..300 {
        fs::write(src.join(format!("small {n}")), format!("number {n}")).unwrap();
    }
    for (format, password) in [(Format::Zip, None), (Format::Zip, Some("key")), (Format::SevenZ, None), (Format::SevenZ, Some("key")), (Format::TarGz, None), (Format::TarXz, None)] {
        let how = Options { format, level: Level::Normal, password: password.map(Into::into), split: None };
        let made = create(&t.path().join(format!("a.{}", format.extension())), std::slice::from_ref(&src), &how, &Cancel::default(), QUIET).unwrap();
        assert!(made.metadata().unwrap().len() < 5_400_000, "{format:?}");
        if let Some(password) = password {
            unlock(&made, password).unwrap();
        }
        let out = tempfile::tempdir().unwrap();
        go(&made, out.path()).unwrap();
        let same = Command::new("diff").arg("-r").arg(&src).arg(out.path().join("Größe")).status().unwrap();
        assert!(same.success(), "{format:?}");
        for program in [&["7z", "t"][..], &["bsdtar", "tf"], &["unzip", "-tq"]] {
            let fits = match program[0] { "7z" => true, "unzip" => format == Format::Zip && password.is_none(), _ => password.is_none() };
            if fits && let Ok(o) = Command::new(program[0]).env("LC_ALL", "C.UTF-8").args(&program[1..]).args(password.filter(|_| program[0] == "7z").map(|p| format!("-p{p}"))).arg(&made).output() {
                assert!(o.status.success(), "{format:?} {program:?} {}", String::from_utf8_lossy(&o.stdout));
            }
        }
        fs::remove_file(made).unwrap();
    }
}

fn installed(program: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap()).any(|d| d.join(program).is_file())
}

/// Every kind another program can make here, read and unpacked as a whole and in part.
#[test]
fn many_kinds() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("s");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("a.txt"), "hello").unwrap();
    let big: String = (0..90_000).map(|n| format!("{} ", n * 7 % 1013)).collect();
    fs::write(src.join("sub/big.txt"), &big).unwrap();
    symlink("a.txt", src.join("link")).unwrap();
    // A name that would be a pattern.
    fs::write(src.join("sub/[a]*.txt"), "star").unwrap();
    let kinds = [
        ("lz4", "x.tar.lz4", "tar cf - s | lz4 -q - x.tar.lz4"),
        ("lz4", "y.tlz4", "tar cf - s | lz4 -q -BD --content-size -9 - y.tlz4"),
        ("lz4", "z.tar.lz4", "tar cf - s | lz4 -q -l - z.tar.lz4"),
        ("lzip", "x.tar.lz", "tar cf - s | lzip > x.tar.lz"),
        ("xz", "x.tar.lzma", "tar cf - s | xz --format=lzma > x.tar.lzma"),
        ("brotli", "x.tar.br", "tar cf - s | brotli > x.tar.br"),
        ("compress", "x.tar.Z", "tar cf - s | compress -c > x.tar.Z"),
        ("compress", "y.taz", "tar cf - s | compress -b 12 -c > y.taz"),
        ("bsdtar", "x.xar", "bsdtar --format=xar -cf x.xar s"),
        ("arj", "x.arj", "arj a -r x.arj s/a.txt s/sub"),
        ("mksquashfs", "x.squashfs", "mkdir o && ln -s ../s o/s && cp -a s o/t && mksquashfs s x.squashfs -keep-as-directory -quiet -no-progress"),
        ("wimcapture", "x.wim", "mkdir w && cp -a s w/s && wimcapture w x.wim"),
    ];
    for (program, name, line) in kinds {
        let reader = match name.rsplit('.').next().unwrap() { "xar" => "bsdtar", "arj" | "squashfs" | "wim" => "7z", _ => "sh" };
        if !installed(program) || !installed(reader) {
            continue;
        }
        let made = Command::new("sh").args(["-c", line]).current_dir(t.path()).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
        assert!(made.success(), "{name}");
        let file = t.path().join(name);
        assert!(is_archive(name) && !may_change(&file), "{name}");
        let rows = entries(&file, Path::new("s/sub")).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(rows.iter().find(|e| e.name == "big.txt").unwrap().size, big.len() as u64, "{name}");
        assert!(super::test(&file, &Cancel::default(), QUIET).unwrap().files >= 3, "{name}");
        let out = tempfile::tempdir().unwrap();
        let got = go(&file, out.path()).unwrap();
        assert!(got.skipped.is_empty(), "{name} {:?}", got.skipped);
        assert_eq!(fs::read_to_string(out.path().join("s/sub/big.txt")).unwrap(), big, "{name}");
        // arj keeps no links.
        if name != "x.arj" {
            assert_eq!(fs::read_link(out.path().join("s/link")).unwrap(), Path::new("a.txt"), "{name}");
        }
        let part = tempfile::tempdir().unwrap();
        extract(&file, Some(&["s/sub/[a]*.txt".into(), "s/a.txt".into()]), part.path(), &Cancel::default(), QUIET).unwrap();
        assert_eq!(listing(part.path()), ["[a]*.txt", "a.txt"], "{name}");
        // Cut short and mixed up, it says so or gives less, and always ends.
        let bytes = fs::read(&file).unwrap();
        let cut = t.path().join(format!("cut-{name}"));
        fs::write(&cut, &bytes[..bytes.len() * 2 / 3]).unwrap();
        let clean = super::test(&cut, &Cancel::default(), QUIET).is_ok();
        assert!(!clean, "{name} is cut and passes");
        for n in 1..12 {
            let mut bytes = bytes.clone();
            for k in 0..4 {
                let at = (n * 7919 * (k + 1)) % bytes.len().min(4000 * (k + 1));
                bytes[at] = bytes[at].wrapping_add((n * 31 + k) as u8);
            }
            fs::write(&cut, &bytes).unwrap();
            let _ = super::test(&cut, &Cancel::default(), QUIET);
        }
    }
    if installed("bsdtar") || installed("7z") {
        // One stored file, as the first lha wrote it.
        let (name, data) = (b"old.txt", b"from the eighties");
        let mut sum = 0u16;
        for &b in data {
            sum ^= u16::from(b);
            (0..8).for_each(|_| sum = if sum & 1 == 1 { sum >> 1 ^ 0xa001 } else { sum >> 1 });
        }
        let mut head = b"-lh0-".to_vec();
        head.extend([data.len() as u32, data.len() as u32, 0x1421_0000].iter().flat_map(|n| n.to_le_bytes()));
        head.extend([0x20, 0, name.len() as u8]);
        head.extend(name);
        head.extend(sum.to_le_bytes());
        let mut file = vec![head.len() as u8, head.iter().fold(0, |s: u8, b| s.wrapping_add(*b))];
        file.extend(head);
        file.extend(data);
        file.push(0);
        let at = t.path().join("x.lzh");
        fs::write(&at, file).unwrap();
        assert_eq!(fs::read(&go(&at, &src).unwrap().items[0]).unwrap(), data);
    }
    // A single file, and a frame behind another.
    if installed("lz4") {
        let ok = Command::new("sh").args(["-c", "lz4 -q s/a.txt one.lz4 && lz4 -q s/sub/big.txt two.lz4 && cat one.lz4 two.lz4 > notes.txt.lz4"]).current_dir(t.path()).status().unwrap();
        assert!(ok.success());
        let got = go(&t.path().join("notes.txt.lz4"), &src).unwrap();
        assert_eq!(fs::read_to_string(&got.items[0]).unwrap(), format!("hello{big}"));
    }
}

#[test]
fn links_out_of_other_kinds_are_left_out() {
    if !installed("mksquashfs") || !installed("7z") {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("s");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("a"), "x").unwrap();
    symlink("/etc/passwd", src.join("evil")).unwrap();
    symlink("../../up", src.join("up")).unwrap();
    symlink("a", src.join("good")).unwrap();
    assert!(Command::new("mksquashfs").args(["s", "x.squashfs", "-quiet", "-no-progress"]).current_dir(t.path()).stdout(Stdio::null()).status().unwrap().success());
    let got = go(&t.path().join("x.squashfs"), t.path()).unwrap();
    assert_eq!(listing(&got.items[0]), ["a", "good"]);
    assert_eq!(got.skipped.len(), 2, "{:?}", got.skipped);
}
