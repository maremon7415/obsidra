use super::*;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::LazyLock;

/// One trash for the whole test run; no real one is ever read or written.
static CAN: LazyLock<tempfile::TempDir> = LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: LazyLock runs this once, before any engine call of any test reads the variable.
    unsafe { std::env::set_var("OBSIDRA_TRASH_DIR", dir.path()) };
    // A static is never dropped.
    extern "C" fn empty() {
        let _ = fs::remove_dir_all(CAN.path());
    }
    // SAFETY: a plain function, at the end of the run.
    unsafe { libc::atexit(empty) };
    dir
});

pub(crate) fn dir() -> tempfile::TempDir {
    LazyLock::force(&CAN);
    tempfile::tempdir().unwrap()
}

/// A folder on another filesystem than `dir()`.
fn far() -> tempfile::TempDir {
    let near = dir();
    let far = tempfile::tempdir_in("/dev/shm").unwrap();
    assert_ne!(fs::metadata(near.path()).unwrap().dev(), fs::metadata(far.path()).unwrap().dev(), "the tests need two filesystems");
    far
}

fn put(path: &Path, text: &str) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    path.into()
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

/// Every path below, with contents: two equal strings are two equal trees. Unfinished files show up too.
fn tree(top: &Path) -> String {
    let mut out = vec![];
    let mut dirs = vec![top.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            let st = fs::symlink_metadata(&path).unwrap();
            let what = if st.is_dir() {
                dirs.push(path.clone());
                "/".into()
            } else if st.is_symlink() {
                format!(" -> {:?}", fs::read_link(&path).unwrap())
            } else {
                format!("={}", String::from_utf8_lossy(&fs::read(&path).unwrap()))
            };
            out.push(format!("{:?}{what}", path.strip_prefix(top).unwrap()));
        }
    }
    out.sort();
    out.join("\n")
}

fn never(c: &Conflict) -> Choice {
    panic!("unexpected question about {:?}", c.new.name)
}

fn always(answer: Answer) -> impl Fn(&Conflict) -> Choice {
    move |_| Choice { answer, for_all: false }
}

fn go(request: Request, ask: &dyn Fn(&Conflict) -> Choice) -> Report {
    run(&request, &Control::default(), ask)
}

fn good(report: Report) -> Report {
    assert!(report.failed.is_empty() && !report.cancelled, "{report:?}");
    report
}

/// Undo must bring back `before`, redo `after`, and that twice.
fn undo_and_redo(report: Report, places: &[&Path], before: &str) {
    let all = || places.iter().map(|p| tree(p)).collect::<Vec<_>>().join("\n--\n");
    let after = all();
    let mut record = report.undo.expect("can be undone");
    for _ in 0..2 {
        record = good(undo(&record, &Control::default())).undo.unwrap();
        assert_eq!(all(), before, "undo");
        record = good(undo(&record, &Control::default())).undo.unwrap();
        assert_eq!(all(), after, "redo");
    }
}

fn state(places: &[&Path]) -> String {
    places.iter().map(|p| tree(p)).collect::<Vec<_>>().join("\n--\n")
}

#[test]
fn copy_keeps_everything_about_a_tree() {
    for (from, to) in [(dir(), dir()), (dir(), far())] {
        let src = from.path().join("src");
        let deep = put(&src.join("a/b/deep.txt"), "deep");
        put(&src.join(OsStr::from_bytes(b"bad\xff\xfe name")), "odd");
        symlink("a/b", src.join("link")).unwrap();
        symlink("/nowhere/at all", src.join("dead")).unwrap();
        // A link to a parent must be copied as a link, not followed for ever.
        symlink("..", src.join("a/loop")).unwrap();
        // SAFETY: a NUL-terminated path.
        unsafe { libc::mkfifo(sys::c(&src.join("pipe")).unwrap().as_ptr(), 0o600) };
        fs::set_permissions(&deep, PermissionsExt::from_mode(0o640)).unwrap();
        fs::File::options().write(true).open(&deep).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::new(1_000_000_000, 5_000)).unwrap();
        fs::set_permissions(src.join("a/b"), PermissionsExt::from_mode(0o555)).unwrap();
        let r = good(go(Request::Copy { sources: vec![src.clone()], to: to.path().into() }, &never));
        let new = to.path().join("src");
        assert_eq!(r.made, std::slice::from_ref(&new));
        assert_eq!(fs::read_link(new.join("a/loop")).unwrap(), Path::new(".."));
        assert_eq!(fs::read_link(new.join("dead")).unwrap(), Path::new("/nowhere/at all"));
        assert!(!fs::symlink_metadata(new.join("pipe")).unwrap().is_file());
        fs::remove_file(new.join("pipe")).unwrap();
        fs::remove_file(src.join("pipe")).unwrap();
        assert_eq!(tree(&src), tree(&new));
        let (a, b) = (fs::metadata(&deep).unwrap(), fs::metadata(new.join("a/b/deep.txt")).unwrap());
        assert_eq!((a.mode(), a.modified().unwrap()), (b.mode(), b.modified().unwrap()));
        assert_eq!(fs::metadata(new.join("a/b")).unwrap().mode() & 0o777, 0o555);
        for t in [&src, &new] {
            fs::set_permissions(t.join("a/b"), PermissionsExt::from_mode(0o755)).unwrap();
        }
    }
}

#[test]
fn copy_to_the_same_folder_keeps_both() {
    let t = dir();
    let a = put(&t.path().join("a (copy).tar.gz"), "x");
    let before = state(&[t.path()]);
    let r = good(go(Request::Copy { sources: vec![a.clone()], to: t.path().into() }, &never));
    assert_eq!(r.made, [t.path().canonicalize().unwrap().join("a (copy 2).tar.gz")]);
    undo_and_redo(r, &[t.path()], &before);
    good(go(Request::Duplicate(vec![a.clone()]), &never));
    assert_eq!(read(t.path().join("a (copy 3).tar.gz")), "x");
    // Through a linked folder it is still the same folder.
    symlink(t.path(), t.path().join("me")).unwrap();
    good(go(Request::Copy { sources: vec![a.clone()], to: t.path().join("me") }, &never));
    assert_eq!(read(t.path().join("a (copy 4).tar.gz")), "x");
    // A move to where it is does nothing.
    let r = good(go(Request::Move { sources: vec![a.clone()], to: t.path().join("me") }, &never));
    assert!(r.undo.is_none() && a.exists());
}

#[test]
fn conflicts_do_what_was_answered() {
    for moving in [false, true] {
        for other_drive in [false, true] {
            for answer in [Answer::Replace, Answer::Skip, Answer::KeepBoth, Answer::Cancel] {
                let from = dir();
                let to = if other_drive { far() } else { dir() };
                let a = put(&from.path().join("a.txt"), "new");
                put(&to.path().join("a.txt"), "old");
                let before = state(&[from.path(), to.path()]);
                let (sources, dir) = (vec![a.clone()], to.path().to_path_buf());
                let r = go(if moving { Request::Move { sources, to: dir } } else { Request::Copy { sources, to: dir } }, &always(answer));
                assert!(r.failed.is_empty(), "{r:?}");
                let old = read(to.path().join("a.txt"));
                match answer {
                    Answer::Replace => assert_eq!(old, "new"),
                    Answer::KeepBoth => assert_eq!((old.as_str(), read(to.path().join("a (2).txt")).as_str()), ("old", "new")),
                    _ => {
                        assert_eq!(state(&[from.path(), to.path()]), before);
                        assert_eq!((r.skipped, r.cancelled), if answer == Answer::Skip { (1, false) } else { (0, true) });
                        continue;
                    }
                }
                assert_eq!(a.exists(), !moving);
                undo_and_redo(r, &[from.path(), to.path()], &before);
            }
        }
    }
}

#[test]
fn folders_merge_and_come_apart_again() {
    for moving in [false, true] {
        for other_drive in [false, true] {
            let from = dir();
            let to = if other_drive { far() } else { dir() };
            put(&from.path().join("d/same"), "new");
            put(&from.path().join("d/sub/only-new"), "1");
            put(&from.path().join("d/other/x"), "2");
            put(&to.path().join("d/same"), "old");
            put(&to.path().join("d/sub/only-old"), "3");
            let before = state(&[from.path(), to.path()]);
            let asked = Mutex::new(vec![]);
            let ask = |c: &Conflict| {
                asked.lock().unwrap().push(c.new.name.clone());
                if c.can_merge() { Choice { answer: Answer::Merge, for_all: true } } else { Choice { answer: Answer::Replace, for_all: false } }
            };
            let (sources, dir) = (vec![from.path().join("d")], to.path().to_path_buf());
            let r = good(go(if moving { Request::Move { sources, to: dir } } else { Request::Copy { sources, to: dir } }, &ask));
            assert_eq!(*asked.lock().unwrap(), ["d", "same"], "\"sub\" was covered by \"merge all\"");
            assert_eq!(tree(&to.path().join("d")), "\"other\"/\n\"other/x\"=2\n\"same\"=new\n\"sub\"/\n\"sub/only-new\"=1\n\"sub/only-old\"=3");
            assert_eq!(from.path().join("d").exists(), !moving);
            undo_and_redo(r, &[from.path(), to.path()], &before);
        }
    }
}

#[test]
fn replacing_a_folder_never_eats_its_own_source() {
    let t = dir();
    put(&t.path().join("a/a/file"), "x");
    let before = tree(t.path());
    for request in [
        Request::Move { sources: vec![t.path().join("a/a")], to: t.path().into() },
        Request::Copy { sources: vec![t.path().join("a/a")], to: t.path().into() },
        Request::Move { sources: vec![t.path().join("a")], to: t.path().join("a/a") },
        Request::Copy { sources: vec![t.path().join("a")], to: t.path().join("a") },
    ] {
        let r = go(request, &always(Answer::Replace));
        assert_eq!(r.failed.len(), 1, "{r:?}");
        assert_eq!(tree(t.path()), before);
    }
    // A name that only starts the same is a different folder.
    fs::create_dir(t.path().join("ab")).unwrap();
    good(go(Request::Copy { sources: vec![t.path().join("a")], to: t.path().join("ab") }, &never));
}

#[test]
fn two_sources_with_one_name_both_arrive() {
    let (t, to) = (dir(), dir());
    let sources = vec![put(&t.path().join("1/a.txt"), "1"), put(&t.path().join("2/a.txt"), "2")];
    good(go(Request::Copy { sources, to: to.path().into() }, &never));
    assert_eq!(tree(to.path()), "\"a (2).txt\"=2\n\"a.txt\"=1");
}

#[test]
fn move_between_drives() {
    let (from, to) = (dir(), far());
    put(&from.path().join("d/x/y"), "y");
    symlink("x", from.path().join("d/l")).unwrap();
    fs::set_permissions(from.path().join("d/x"), PermissionsExt::from_mode(0o555)).unwrap();
    let before = state(&[from.path(), to.path()]);
    let r = good(go(Request::Move { sources: vec![from.path().join("d")], to: to.path().into() }, &never));
    assert_eq!(tree(from.path()), "");
    undo_and_redo(r, &[from.path(), to.path()], &before);
    fs::set_permissions(to.path().join("d/x"), PermissionsExt::from_mode(0o755)).unwrap();
}

#[test]
fn what_can_not_be_read_stays_and_the_rest_is_copied() {
    if sys::uid() == 0 {
        return;
    }
    let (from, to) = (dir(), far());
    let src = from.path().join("d");
    put(&src.join("ok"), "ok");
    let secret = put(&src.join("secret"), "s");
    fs::set_permissions(&secret, PermissionsExt::from_mode(0o0)).unwrap();
    let r = go(Request::Copy { sources: vec![src.clone()], to: to.path().into() }, &never);
    assert_eq!(r.failed.len(), 1);
    assert_eq!(r.failed[0].path, secret);
    assert_eq!(tree(to.path()), "\"d\"/\n\"d/ok\"=ok");
    fs::set_permissions(&secret, PermissionsExt::from_mode(0o600)).unwrap();
    // "Try again" copies just the one that failed, into the right folder.
    assert_eq!(r.retry.len(), 1);
    good(go(r.retry[0].clone(), &never));
    assert_eq!(tree(&to.path().join("d")), tree(&src));

    // A move is all or nothing.
    fs::remove_dir_all(to.path().join("d")).unwrap();
    fs::set_permissions(&secret, PermissionsExt::from_mode(0o0)).unwrap();
    let r = go(Request::Move { sources: vec![src.clone()], to: to.path().into() }, &never);
    assert_eq!(r.failed.len(), 1);
    assert!(r.undo.is_none());
    assert_eq!(tree(to.path()), "");
    assert!(src.join("ok").exists() && secret.exists());

    // And a folder that takes no files says so.
    let locked = from.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, PermissionsExt::from_mode(0o555)).unwrap();
    let r = go(Request::Copy { sources: vec![src.join("ok")], to: locked }, &never);
    assert!(r.failed[0].why.contains("permission"), "{r:?}");
}

/// Runs a request, waits until it is under way, pauses it to be sure, cancels it.
fn cancel_midway(request: Request) -> Report {
    let ctl = Control::default();
    std::thread::scope(|s| {
        let job = s.spawn(|| run(&request, &ctl, &always(Answer::Replace)));
        while ctl.progress().bytes == 0 {
            assert!(!job.is_finished(), "too quick to cancel");
            std::thread::yield_now();
        }
        ctl.pause(true);
        std::thread::sleep(Duration::from_millis(80));
        let one = ctl.progress().bytes;
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(one, ctl.progress().bytes, "paused");
        assert!(one < ctl.progress().bytes_total);
        ctl.cancel();
        job.join().unwrap()
    })
}

#[test]
fn cancel_leaves_no_half_file_and_no_lost_file() {
    let (from, to) = (dir(), far());
    let big = from.path().join("d/big");
    put(&big, "");
    fs::write(&big, vec![7u8; 600 << 20]).unwrap();
    put(&to.path().join("big"), "old");
    put(&to.path().join("d/keep"), "keep");
    let before = tree(to.path());
    for request in [
        Request::Copy { sources: vec![big.clone()], to: to.path().into() },
        Request::Move { sources: vec![big.clone()], to: to.path().into() },
        Request::Move { sources: vec![from.path().join("d")], to: to.path().into() },
    ] {
        let r = cancel_midway(request);
        assert!(r.cancelled && r.failed.is_empty() && r.undo.is_none(), "{r:?}");
        assert_eq!(tree(to.path()), before);
        assert_eq!(fs::metadata(&big).unwrap().len(), 600 << 20);
    }
}

#[test]
fn a_file_changed_during_a_move_is_kept() {
    let (from, to) = (dir(), far());
    let a = put(&from.path().join("d/a"), "one");
    put(&from.path().join("d/b"), "b");
    let ctl = Control::default();
    let cx = Cx::new(&ctl);
    let top = from.path().join("d");
    let scan = || copy::scan(&top, &cx, false).unwrap();
    let seen = scan();
    copy::copy_tree(&top, &seen, &to.path().join("d"), &cx, true).unwrap();
    fs::write(&a, "two").unwrap();
    let (gone, failed) = copy::remove_moved(&top, seen);
    assert!(!gone && failed.len() == 1);
    assert_eq!(tree(&top), "\"a\"=two\n\"b\"=b");
    // A file that arrived after the scan keeps its folder.
    let seen = scan();
    put(&top.join("late"), "late");
    let (_, failed) = copy::remove_moved(&top, seen);
    assert_eq!(failed.len(), 1);
    assert_eq!(tree(&top), "\"late\"=late");
}

#[test]
fn many_threads_delete_all_of_it_and_nothing_else() {
    let place = dir();
    let top = place.path().join("d");
    for i in 0..300 {
        put(&top.join(format!("{}/{}/{i}", i % 7, i % 5)), "x");
    }
    put(&top.join("3/3/fixed"), "x");
    fs::set_permissions(top.join("3/3"), PermissionsExt::from_mode(0o500)).unwrap();
    fs::hard_link(top.join("0/0/0"), top.join("0/twin")).unwrap();
    let other = put(&place.path().join("other"), "stays");
    std::os::unix::fs::symlink(&other, top.join("1/link")).unwrap();
    let ctl = Control::default();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap();
    let cx = Cx::new(&ctl);
    // The same in any order of the threads, and the same as with one.
    let seen = copy::scan(&top, &cx, false).unwrap();
    let again = pool.install(|| copy::scan(&top, &cx, false)).unwrap();
    let names = |t: &Tree| t.dirs.iter().chain(&t.files).map(|n| n.rel.clone()).collect::<Vec<_>>();
    assert_eq!(names(&seen), names(&again));
    assert_eq!((seen.dirs.len(), seen.files.len(), seen.twins.len()), (1 + 7 + 35, 302, 1));
    assert!(pool.install(|| copy::delete(&top, &cx)).is_empty());
    assert_eq!(tree(place.path()), "\"other\"=stays");
    assert_eq!(ctl.progress().files, seen.count());
    ctl.canceller().cancel();
    let failed = pool.install(|| copy::delete(&other, &cx));
    assert!(copy::is_cancelled(&failed.last().unwrap().1) && other.exists());
}

#[test]
fn a_slow_drive_gets_the_same_bytes() {
    let (from, to) = (dir(), dir());
    let ctl = Control::default();
    let cx = Cx::new(&ctl);
    cx.behind.store(true, Relaxed);
    let bytes: Vec<u8> = (0..(27usize << 20) + 5).map(|i| (i / 4096) as u8).collect();
    let source = from.path().join("a");
    fs::write(&source, &bytes).unwrap();
    let seen = copy::scan(&source, &cx, false).unwrap();
    let target = to.path().join("a");
    copy::copy_tree(&source, &seen, &target, &cx, false).unwrap();
    assert!(fs::read(&target).unwrap() == bytes);
    sys::sync_few(to.path(), &[target, to.path().into(), "/proc/self/exe".into()]).unwrap();
}

#[test]
fn sparse_and_strange_sizes() {
    let (from, to) = (dir(), far());
    let sparse = from.path().join("sparse");
    let f = fs::File::create(&sparse).unwrap();
    f.set_len(50 << 20).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&f, b"middle", 20 << 20).unwrap();
    let holes = from.path().join("holes");
    fs::File::create(&holes).unwrap().set_len(5 << 20).unwrap();
    let little = from.path().join("little");
    fs::File::create(&little).unwrap().set_len(300 << 10).unwrap();
    good(go(Request::Copy { sources: vec![sparse.clone(), holes.clone(), little, "/proc/version".into()], to: to.path().into() }, &never));
    assert_eq!(fs::metadata(to.path().join("little")).unwrap().blocks(), 0);
    assert!(fs::read(&sparse).unwrap() == fs::read(to.path().join("sparse")).unwrap());
    assert!(fs::metadata(to.path().join("sparse")).unwrap().blocks() * 512 < 1 << 20, "still sparse");
    assert_eq!(fs::metadata(to.path().join("holes")).unwrap().len(), 5 << 20);
    // Files that claim to be empty are read to the end.
    assert_eq!(read("/proc/version"), read(to.path().join("version")));
}

#[test]
fn renames_swap_and_cycle() {
    let t = dir();
    let p = |n: &str| t.path().join(n);
    for n in ["a", "b", "c", "1", "x", "taken"] {
        put(&p(n), n);
    }
    let before = tree(t.path());
    let r = go(
        Request::Rename(vec![
            (p("a"), p("b")), (p("b"), p("c")), (p("c"), p("a")), // a cycle
            (p("1"), p("2")),
            (p("x"), p("taken")), // never replaces
            (p("taken"), p("no/slash")),
        ]),
        &never,
    );
    assert_eq!(r.failed.len(), 2, "{r:?}");
    assert_eq!(tree(t.path()), "\"2\"=1\n\"a\"=c\n\"b\"=a\n\"c\"=b\n\"taken\"=taken\n\"x\"=x");
    undo_and_redo(r, &[t.path()], &before);

    // A chain whose last link fails is put back whole.
    let r = go(Request::Rename(vec![(p("a"), p("b")), (p("b"), p("taken"))]), &never);
    assert_eq!(r.failed.len(), 1);
    assert_eq!((read(p("a")), read(p("b"))), ("c".into(), "a".into()));

    // A folder and what is in it, in one go; and two items that want the same name.
    put(&p("dir/in"), "in");
    good(go(Request::Rename(vec![(p("dir"), p("DIR")), (p("dir/in"), p("dir/IN"))]), &never));
    assert_eq!(read(p("DIR/IN")), "in");
    let r = go(Request::Rename(vec![(p("a"), p("z")), (p("b"), p("z"))]), &never);
    assert_eq!((r.failed.len(), r.made.len()), (1, 1));
    assert!(p("b").exists());
}

#[test]
fn trash_and_back() {
    for t in [dir(), far()] {
        let odd = put(&t.path().join(OsStr::from_bytes(b"d/od\xffd 100%.txt")), "odd");
        let twin = put(&t.path().join(OsStr::from_bytes(b"e/od\xffd 100%.txt")), "twin");
        put(&t.path().join("locked/x"), "x");
        fs::set_permissions(t.path().join("locked"), PermissionsExt::from_mode(0o555)).unwrap();
        let before = tree(t.path());
        let r = good(go(Request::Trash(vec![odd.clone(), twin.clone(), t.path().join("locked")]), &never));
        let Step::Trashed { file, .. } = r.undo.as_ref().unwrap().steps[1].clone() else { panic!() };
        assert_eq!(read(&file), "twin");
        let info = trash::info(&file).unwrap();
        assert_eq!(info.original, twin.canonicalize().unwrap_or(twin.clone()));
        assert!(trash::has_some() && trash::entries().unwrap().iter().any(|e| e.path() == file));
        undo_and_redo(r, &[t.path()], &before);

        // Restore, although its folder is gone; with something else in its place, ask.
        let find = |original: &Path| trash::entries().unwrap().iter().map(Entry::path).find(|p| trash::info(p).is_some_and(|i| i.original == original)).unwrap();
        fs::remove_dir(t.path().join("e")).unwrap();
        let file = find(&twin);
        let r = good(go(Request::Restore(vec![file.clone()]), &never));
        assert_eq!(read(&twin), "twin");
        assert!(trash::info(&file).is_none() && !sys::exists(&file));
        let r = good(undo(&r.undo.unwrap(), &Control::default()));
        assert!(!sys::exists(&twin));
        good(undo(&r.undo.unwrap(), &Control::default()));
        put(&odd, "in the way");
        good(go(Request::Restore(vec![find(&odd)]), &always(Answer::KeepBoth)));
        assert_eq!(read(&odd), "in the way");
        assert_eq!(tree(&t.path().join("d")).lines().count(), 2);

        // Delete one for good, record and all.
        let locked = find(&t.path().join("locked"));
        good(go(Request::Delete(vec![locked.clone()]), &never));
        assert!(!sys::exists(&locked) && trash::info(&locked).is_none());
    }
}

#[test]
fn delete_stays_out_of_links_and_home() {
    let t = dir();
    put(&t.path().join("keep/file"), "keep");
    put(&t.path().join("gone/ro/x"), "");
    symlink("../keep", t.path().join("gone/link")).unwrap();
    fs::set_permissions(t.path().join("gone/ro"), PermissionsExt::from_mode(0o555)).unwrap();
    good(go(Request::Delete(vec![t.path().join("gone")]), &never));
    assert_eq!(tree(t.path()), "\"keep\"/\n\"keep/file\"=keep");
    // A folder with a drive mounted inside: /dev/shm is one on /dev.
    let guarded = |p: &str| guard(Path::new(p)).is_err();
    assert!(guarded("/") && guarded("/home") && guarded(&std::env::var("HOME").unwrap()));
    let ctl = Control::default();
    let seen = copy::scan(Path::new("/dev"), &Cx::new(&ctl), true).unwrap();
    assert!(seen.failed.iter().any(|(rel, _)| rel == Path::new("shm")));
    assert!(!seen.dirs.iter().chain(&seen.files).any(|n| n.rel.starts_with("shm")));
}

#[test]
fn new_things_and_links() {
    let t = dir();
    let before = tree(t.path());
    let r = good(go(Request::NewFolder(t.path().join("n")), &never));
    undo_and_redo(r, &[t.path()], &before);
    assert_eq!(go(Request::NewFolder(t.path().join("n")), &never).failed.len(), 1);
    let file = t.path().join("f.txt");
    good(go(Request::NewFile { path: file.clone(), contents: b"hi".into() }, &never));
    assert_eq!(go(Request::NewFile { path: file.clone(), contents: vec![] }, &never).failed.len(), 1);
    assert_eq!(read(&file), "hi");
    good(go(Request::Link { sources: vec![file.clone()], to: t.path().into() }, &never));
    good(go(Request::Link { sources: vec![file.clone()], to: t.path().join("n") }, &never));
    assert_eq!(read(t.path().join("Link to f.txt")), "hi");
    assert_eq!(read(t.path().join("n/f.txt")), "hi");
}

#[test]
fn the_middle_of_a_big_batch_can_fail() {
    let (from, to) = (dir(), dir());
    let mut sources: Vec<_> = (0..500).map(|i| put(&from.path().join(format!("{i:03}")), &i.to_string())).collect();
    sources[250] = from.path().join("missing");
    let r = go(Request::Copy { sources, to: to.path().into() }, &never);
    assert_eq!((r.made.len(), r.failed.len()), (499, 1));
    assert_eq!(r.made[0], to.path().canonicalize().unwrap().join("000"));
}

#[test]
fn a_cancelled_undo_can_go_on() {
    let t = dir();
    let files: Vec<_> = (0..3).map(|i| put(&t.path().join(i.to_string()), "x")).collect();
    let r = good(go(Request::Trash(files), &never));
    let ctl = Control::default();
    ctl.cancel();
    let stopped = undo(&r.undo.unwrap(), &ctl);
    assert!(stopped.cancelled && stopped.undo.is_none());
    good(undo(&stopped.left.unwrap(), &Control::default()));
    assert_eq!(tree(t.path()).lines().count(), 3);
}

#[test]
fn links_of_every_kind() {
    let t = dir();
    let file = put(&t.path().join("a/b/f.txt"), "hi");
    let to = t.path().join("c");
    fs::create_dir(&to).unwrap();
    let before = tree(t.path());
    let r = good(go(Request::RelativeLink { sources: vec![file.clone()], to: to.clone() }, &never));
    assert_eq!(fs::read_link(to.join("f.txt")).unwrap(), Path::new("../a/b/f.txt"));
    assert_eq!(read(to.join("f.txt")), "hi");
    undo_and_redo(r, &[t.path()], &before);
    good(go(Request::HardLink { sources: vec![file.clone()], to: to.clone() }, &never));
    assert_eq!(fs::metadata(to.join("f (2).txt")).unwrap().ino(), fs::metadata(&file).unwrap().ino());
    let r = go(Request::HardLink { sources: vec![t.path().join("a"), file.clone()], to: far().path().into() }, &never);
    assert_eq!(r.failed.len(), 2, "no folders, and not to another drive: {r:?}");
    assert_eq!(relative(Path::new("/a/x"), Path::new("/a/y")), Path::new("x"));
}

#[test]
fn hard_links_in_a_tree_stay_together() {
    for (from, to) in [(dir(), dir()), (dir(), far())] {
        let one = put(&from.path().join("d/one"), "same");
        fs::create_dir(from.path().join("d/sub")).unwrap();
        fs::hard_link(&one, from.path().join("d/sub/two")).unwrap();
        fs::hard_link(&one, from.path().join("outside")).unwrap();
        good(go(Request::Copy { sources: vec![from.path().join("d")], to: to.path().into() }, &never));
        let st = |p: &str| fs::metadata(to.path().join(p)).unwrap();
        assert_eq!((st("d/one").ino(), st("d/one").nlink()), (st("d/sub/two").ino(), 2));
        assert_eq!(read(to.path().join("d/sub/two")), "same");
        let away = if to.path().starts_with("/dev/shm") { dir() } else { far() };
        good(go(Request::Move { sources: vec![to.path().join("d")], to: away.path().into() }, &never));
        assert_eq!(fs::metadata(away.path().join("d/one")).unwrap().nlink(), 2);
        assert_eq!(tree(to.path()), "");
    }
}

#[test]
fn a_broken_copy_goes_on_where_it_stopped() {
    let (from, to) = (dir(), far());
    let big = from.path().join("big");
    let data: Vec<u8> = (0..40u32 << 20).map(|i| (i >> 12) as u8).collect();
    fs::write(&big, &data).unwrap();
    let ctl = Control::default();
    let cx = Cx::new(&ctl);
    let seen = copy::scan(&big, &cx, false).unwrap();
    let (partial, had) = copy::partial(to.path(), &big, &seen).unwrap();
    assert_eq!(had, 0);
    // 20 MB arrived, and the last part of that is rubbish, as after a power cut.
    let mut half = data[..20 << 20].to_vec();
    half[19 << 20..].fill(0xEE);
    fs::write(&partial, &half).unwrap();
    let inode = fs::metadata(&partial).unwrap().ino();
    assert_eq!(leftovers(to.path(), 1).len(), 1);
    assert_eq!(leftovers(to.path(), 1)[0].0, partial);
    let r = good(go(Request::Copy { sources: vec![big.clone()], to: to.path().into() }, &never));
    assert!(fs::read(&r.made[0]).unwrap() == data);
    assert_eq!(fs::metadata(&r.made[0]).unwrap().ino(), inode, "went on in the same file");
    assert!(leftovers(to.path(), 1).is_empty());

    // A changed source has another name for its unfinished copy, so nothing is mixed up.
    fs::write(&partial, &half).unwrap();
    fs::write(&big, &data[1..]).unwrap();
    let seen = copy::scan(&big, &cx, false).unwrap();
    assert_ne!(copy::partial(to.path(), &big, &seen).unwrap().0, partial);
    // One that is being written is no leftover.
    let busy = fs::File::open(&partial).unwrap();
    assert_eq!(unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&busy), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    assert!(leftovers(to.path(), 1).is_empty());
}

#[test]
fn verified_copies_and_the_gate() {
    let (from, to) = (dir(), far());
    let a = put(&from.path().join("a"), &"x".repeat(3 << 20));
    let ctl = Control::default();
    ctl.verify(true);
    let asked = Arc::new(Mutex::new(vec![]));
    let list = asked.clone();
    ctl.hold_at(move |s| {
        list.lock().unwrap().push(s.bytes);
        true
    });
    good(run(&Request::Copy { sources: vec![a.clone()], to: to.path().into() }, &ctl, &never));
    assert_eq!(*asked.lock().unwrap(), [3 << 20]);
    let p = ctl.progress();
    assert_eq!((p.bytes, p.bytes_total), (6 << 20, 6 << 20));
    // A job cancelled in the queue does nothing.
    let stopped = Control::default();
    let inner = stopped.clone();
    stopped.hold_at(move |_| {
        inner.cancel();
        true
    });
    let r = run(&Request::Copy { sources: vec![a], to: to.path().into() }, &stopped, &always(Answer::KeepBoth));
    assert!(r.cancelled && r.made.is_empty(), "{r:?}");
    assert_eq!(fs::read_dir(to.path()).unwrap().count(), 1);
}

#[test]
fn sorting_into_folders_and_back() {
    let t = dir();
    let p = t.path();
    for f in ["a.pdf", "b.pdf", "c.txt", "d.jpg"] {
        put(&p.join(f), f);
    }
    put(&p.join("pdf/a.pdf"), "older");
    put(&p.join("jpg"), "a file in the way");
    let before = tree(p);
    let pairs: Vec<_> = [("a.pdf", "pdf"), ("b.pdf", "pdf"), ("c.txt", "txt"), ("gone.md", "md"), ("d.jpg", "jpg")].map(|(f, d)| (p.join(f), p.join(d).join(f))).into();
    let r = go(Request::Sort(pairs[..4].to_vec()), &always(Answer::KeepBoth));
    assert_eq!((r.made.len(), r.failed.len()), (3, 1), "{r:?}");
    assert_eq!(read(p.join("pdf/a.pdf")), "older");
    assert_eq!(read(p.join("txt/c.txt")), "c.txt");
    let after = tree(p);
    let back = undo(&r.undo.unwrap(), &Control::default());
    fs::remove_dir(p.join("md")).ok();
    assert_eq!(tree(p), before);
    let again = undo(&back.undo.unwrap(), &Control::default());
    fs::create_dir(p.join("md")).ok();
    assert_eq!(tree(p), after);
    undo(&again.undo.unwrap(), &Control::default());
    fs::remove_dir(p.join("md")).ok();
    // A file has the name of the folder: it and its pictures stay as they are.
    let r = go(Request::Sort(pairs[4..].to_vec()), &never);
    assert!(r.made.is_empty() && !r.failed.is_empty() && r.undo.is_none());
    // Cancelled or skipped: no empty folder stays behind.
    let r = go(Request::Sort(vec![(p.join("a.pdf"), p.join("pdf/a.pdf")), (p.join("c.txt"), p.join("txt/c.txt"))]), &always(Answer::Cancel));
    assert!(r.cancelled);
    assert_eq!(tree(p), before);
}

#[test]
fn a_speed_limit_holds_and_can_be_lifted() {
    let (from, to) = (dir(), far());
    let a = put(&from.path().join("a"), &"x".repeat(6 << 20));
    let copy = || {
        let started = Instant::now();
        good(run(&Request::Copy { sources: vec![a.clone()], to: to.path().into() }, &Control::default(), &always(Answer::Replace)));
        started.elapsed()
    };
    limit_speed(12 << 20);
    let slow = copy();
    // A second one that would take minutes is let go half way.
    limit_speed(32 << 10);
    let later = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(300));
        limit_speed(0);
    });
    let freed = copy();
    later.join().unwrap();
    assert!(slow > Duration::from_millis(400), "{slow:?}");
    assert!(freed < Duration::from_secs(20), "{freed:?}");
    assert_eq!(fs::metadata(to.path().join("a")).unwrap().len(), 6 << 20);
}

#[test]
fn checking_can_begin_in_the_middle() {
    let ctl = Control::default();
    ctl.verify_the_rest(true);
    assert!(!ctl.is_verifying(), "a job that can not check does not say it does");
    ctl.verify(false);
    ctl.add_total(2, 100);
    ctl.advance(1, 40);
    ctl.verify_the_rest(true);
    ctl.verify_the_rest(true);
    assert_eq!((ctl.is_verifying(), ctl.progress().bytes_total), (true, 160));
    ctl.verify_the_rest(false);
    assert_eq!((ctl.is_verifying(), ctl.progress().bytes_total), (false, 100));
}

/// Runs again inside a namespace of its own, where an ordinary user may mount a tiny drive.
#[test]
fn a_full_drive_loses_nothing() {
    if let Some(small) = std::env::var_os("OBSIDRA_SMALL_DRIVE") {
        let small = Path::new(&small);
        let from = tempfile::tempdir_in("/tmp").unwrap();
        put(&small.join("old"), "precious");
        put(&from.path().join("d/first"), "1");
        fs::write(from.path().join("d/big"), vec![7u8; 12 << 20]).unwrap();
        fs::write(from.path().join("old"), vec![7u8; 12 << 20]).unwrap();
        let before = tree(small);
        // Refused up front when the size is known.
        let r = go(Request::Copy { sources: vec![from.path().join("d")], to: small.into() }, &never);
        assert!(r.failed[0].why.contains("not enough space") && r.failed[0].path.ends_with("d") && tree(small) == before, "{r:?}");
        // And when it fills up half way: nothing half, nothing lost, whatever was to be replaced still there.
        let ctl = Control::default();
        let cx = Cx::new(&ctl);
        for (name, moving) in [("d", false), ("d", true), ("old", false)] {
            let from = from.path().join(name);
            let mut item = Item { from: from.clone(), to: small.join(name), replace: true, tree: Some(copy::scan(&from, &cx, false).unwrap()), had: 0 };
            let out = Cx::new(&ctl).do_item(&mut item, moving);
            assert!(out.failed.last().unwrap().1.to_string().contains("full") || sys::is(&out.failed.last().unwrap().1, &[libc::ENOSPC]), "{:?}", out.failed);
            assert!(out.made.is_none() && from.exists());
            assert_eq!(tree(small), before);
        }
        println!("really ran");
        return;
    }
    let small = dir();
    let me = std::env::current_exe().unwrap();
    let script = "mount -t tmpfs -o size=8m none \"$1\" && OBSIDRA_SMALL_DRIVE=\"$1\" exec \"$2\" --exact ops::tests::a_full_drive_loses_nothing --nocapture";
    let out = std::process::Command::new("unshare").args(["-Urm", "sh", "-c", script, "sh"]).arg(small.path()).arg(me).output();
    // Not every system lets users do this.
    let Ok(out) = out else { return };
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() || text.contains("not permitted") || text.contains("unshare"), "{text}");
}

#[test]
fn links_lead_elsewhere_and_back() {
    let t = dir();
    let (link, file) = (t.path().join("link"), put(&t.path().join("file"), "x"));
    std::os::unix::fs::symlink("gone", &link).unwrap();
    let never = |_: &Conflict| -> Choice { panic!("nothing to ask") };
    let r = run(&Request::Relink { path: link.clone(), to: "file".into() }, &Control::default(), &never);
    assert_eq!(fs::read_to_string(&link).unwrap(), "x");
    undo(&r.undo.unwrap(), &Control::default());
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("gone"));
    // A file is no link, and stays what it is.
    assert_eq!(run(&Request::Relink { path: file.clone(), to: "gone".into() }, &Control::default(), &never).failed.len(), 1);
    assert_eq!((fs::read_to_string(&file).unwrap().as_str(), fs::read_dir(t.path()).unwrap().count()), ("x", 2));
}

#[test]
fn dates_there_and_back() {
    use super::info::When;
    let t = dir();
    let p = t.path();
    let (a, b) = (put(&p.join("a"), "a"), put(&p.join("b"), "b"));
    std::os::unix::fs::symlink("a", p.join("link")).unwrap();
    sys::put_times(&a, (1_000_000, 5), (2_000_000, 7)).unwrap();
    sys::put_times(&b, (3_000_000, 0), (4_000_000, 0)).unwrap();
    let times = |f: &Path| fs::metadata(f).map(|m| (m.mtime(), m.mtime_nsec(), m.atime())).unwrap();
    let never = |_: &Conflict| -> Choice { panic!("nothing to ask") };
    // The link and its file are one, and are shifted once.
    let shift = Request::Dates { paths: vec![a.clone(), p.join("link"), b.clone(), p.join("gone")], modified: Some(When::Shift(-3600)), opened: None };
    let r = run(&shift, &Control::default(), &never);
    assert_eq!((times(&a), times(&b)), ((996_400, 5, 2_000_000), (2_996_400, 0, 4_000_000)));
    assert_eq!((r.failed.len(), r.retry.len()), (1, 1));
    let back = undo(&r.undo.unwrap(), &Control::default());
    assert_eq!((times(&a), times(&b)), ((1_000_000, 5, 2_000_000), (3_000_000, 0, 4_000_000)));
    undo(&back.undo.unwrap(), &Control::default());
    assert_eq!(times(&a).0, 996_400);
    run(&Request::Dates { paths: vec![a.clone()], modified: Some(When::At(77)), opened: Some(When::At(88)) }, &Control::default(), &never);
    assert_eq!(times(&a), (77, 0, 88));
}
