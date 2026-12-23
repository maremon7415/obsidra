use super::*;
use crate::search::How;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

fn names(index: &Index, query: &str, near: &Path, recent: &[PathBuf]) -> Vec<String> {
    let query = Query::parse(query, false, How::default()).unwrap();
    index.find(&query, near, recent, &Cancel::default()).iter().map(|h| index.path(h).strip_prefix(&index.plan.roots[0]).unwrap_or(&index.path(h)).display().to_string()).collect()
}

/// Name, whether it is a folder, size, date.
type Row = (&'static str, bool, u64, i64);

/// A disk that is only a table: folder to its date and what is in it.
#[derive(Default)]
struct Table {
    folders: BTreeMap<PathBuf, (i64, Vec<Row>)>,
    read: Mutex<Vec<PathBuf>>,
    /// Cancelled as soon as something is read.
    stop: Option<Cancel>,
    looked: AtomicBool,
}

impl Table {
    fn put(&mut self, dir: &str, time: i64, items: &[(&'static str, bool, u64, i64)]) {
        self.folders.insert(dir.into(), (time, items.to_vec()));
    }

    fn read(&self) -> Vec<String> {
        std::mem::take(&mut *self.read.lock().unwrap()).iter().map(|p| p.display().to_string()).collect()
    }
}

impl Disk for Table {
    fn changed(&self, dir: &Path) -> Option<i64> {
        self.folders.get(dir).map(|f| f.0)
    }

    fn list(&self, dir: &Path) -> Vec<Seen> {
        self.read.lock().unwrap().push(dir.into());
        self.stop.iter().for_each(|c| c.cancel());
        self.folders[dir].1.iter().map(|&(name, dir, size, time)| Seen { name: name.into(), dir, link: false, size, time }).collect()
    }

    fn look(&self, file: &Path) -> Option<(u64, i64)> {
        self.looked.store(true, Relaxed);
        let name = file.file_name()?.to_str()?;
        self.folders.get(file.parent()?)?.1.iter().find(|i| i.0 == name).map(|i| (i.2, i.3))
    }
}

fn table() -> Table {
    let mut t = Table::default();
    t.put("/h", 10, &[("work", true, 0, 5), ("Report.pdf", false, 3000, 5), (".secret", true, 0, 5), ("node_modules", true, 0, 5), ("drive", true, 0, 5), ("ÜBER.md", false, 1, 5)]);
    t.put("/h/work", 11, &[("deep", true, 0, 5), ("a report.txt", false, 10, 100), ("xreport", false, 10, 100), ("built", true, 0, 5)]);
    t.put("/h/work/deep", 12, &[("reports.txt", false, 5, 100), ("report.txt", false, 5, 100)]);
    t.put("/h/work/built", 13, &[(CACHE_MARK, false, 5, 100), ("report.o", false, 5, 100)]);
    t.put("/h/.secret", 14, &[("report.key", false, 5, 100)]);
    t.put("/h/node_modules", 15, &[("report.js", false, 5, 100)]);
    t.put("/h/drive", 16, &[("report.iso", false, 5, 100)]);
    t
}

fn plan() -> Plan {
    Plan { roots: vec!["/h".into()], skip: usual_skips() }
}

fn update(dir: &Path, disk: &Table, plan: &Plan) -> Done {
    refresh(dir, disk, plan, &HashSet::from(["/h/drive".into()]), false, &AtomicU64::new(0), &Cancel::default()).unwrap()
}

#[test]
fn finds_best_first() {
    let t = tempfile::tempdir().unwrap();
    assert_eq!(update(t.path(), &table(), &plan()), Done::New);
    let index = Index::read(t.path()).unwrap();
    let home = Path::new("/h");
    assert_eq!(names(&index, "report", home, &[]), ["Report.pdf", "work/deep/report.txt", "work/deep/reports.txt", "work/a report.txt", "work/xreport"]);
    assert_eq!(names(&index, "report", Path::new("/h/work/deep/further"), &[])[0], "work/deep/report.txt", "close by comes first");
    assert_eq!(names(&index, "report", home, &["/h/work/deep/report.txt".into(), "/h/gone".into()])[0], "work/deep/report.txt", "opened lately comes first");
    assert_eq!(names(&index, "report hidden:yes", home, &[]).len(), 6);
    assert_eq!(names(&index, "über", home, &[]), ["ÜBER.md"]);
    assert_eq!(names(&index, "type:folder", home, &[]), ["drive", "node_modules", "work", "work/built", "work/deep"]);
    assert_eq!(names(&index, "size:>2kb", home, &[]), ["Report.pdf"]);
    assert_eq!(names(&index, "*.txt modified:>30d", home, &[]).len(), 3);
}

#[test]
fn reads_only_what_changed() {
    let t = tempfile::tempdir().unwrap();
    let mut disk = table();
    update(t.path(), &disk, &plan());
    assert_eq!(disk.read().len(), 5);
    assert_eq!(update(t.path(), &disk, &plan()), Done::Same);
    assert!(disk.read().is_empty());

    disk.put("/h/work", 21, &[("deep", true, 0, 5), ("early", true, 0, 5), ("new report", false, 10, 100)]);
    disk.put("/h/work/early", 22, &[("bird", false, 1, 1)]);
    assert_eq!(update(t.path(), &disk, &plan()), Done::New);
    assert_eq!(disk.read(), ["/h/work", "/h/work/early"]);
    let index = Index::read(t.path()).unwrap();
    assert_eq!(names(&index, "report", Path::new("/h"), &[]), ["Report.pdf", "work/deep/report.txt", "work/deep/reports.txt", "work/new report"]);
    assert_eq!(names(&index, "bird", Path::new("/h"), &[]), ["work/early/bird"]);

    // Another list of what to skip starts afresh.
    let all = Plan { skip: vec!["deep".into()], ..plan() };
    update(t.path(), &disk, &all);
    assert_eq!(disk.read().len(), 5);
    assert_eq!(names(&Index::read(t.path()).unwrap(), "report", Path::new("/h"), &[]), ["Report.pdf", "node_modules/report.js", "work/new report"]);
}

#[test]
fn lately_changed_files_are_looked_at_again() {
    let t = tempfile::tempdir().unwrap();
    let mut disk = table();
    let now = seconds(SystemTime::now());
    disk.put("/h/work/deep", 12, &[("log", false, 5, now - 1000)]);
    update(t.path(), &disk, &plan());
    disk.put("/h/work/deep", 12, &[("log", false, 5000, now)]);
    assert_eq!(update(t.path(), &disk, &plan()), Done::New);
    assert_eq!(names(&Index::read(t.path()).unwrap(), "log size:>4kb", Path::new("/h"), &[]), ["work/deep/log"]);
    // A folder that changed within the last tick of the clock is not believed yet.
    disk.put("/h/work/deep", now * 1_000_000_000, &[]);
    update(t.path(), &disk, &plan());
    disk.read();
    update(t.path(), &disk, &plan());
    assert_eq!(disk.read(), ["/h/work/deep"]);
}

#[test]
fn damage_and_cancelling() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("index");
    let mut disk = table();
    update(&dir, &disk, &plan());
    let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&dir), mode(&dir.join(NAME))), (0o700, 0o600));
    let good = fs::read(dir.join(NAME)).unwrap();
    for at in (0..good.len()).step_by(7) {
        let mut bad = good.clone();
        bad[at] ^= 0x55;
        fs::write(dir.join(NAME), bad).unwrap();
        assert!(Index::read(&dir).is_none(), "byte {at}");
    }
    for len in [0, 7, HEAD, good.len() - 1] {
        fs::write(dir.join(NAME), &good[..len]).unwrap();
        assert!(Index::read(&dir).is_none());
    }
    assert_eq!(update(&dir, &disk, &plan()), Done::New, "it is made again");
    let before = fs::read(dir.join(NAME)).unwrap();
    let cancel = Cancel::default();
    disk.stop = Some(cancel.clone());
    let done = refresh(&dir, &disk, &plan(), &HashSet::new(), true, &AtomicU64::new(0), &cancel).unwrap();
    assert_eq!((done, fs::read(dir.join(NAME)).unwrap() == before), (Done::Cancelled, true));
    let other = File::open(dir.join("lock")).unwrap();
    other.lock().unwrap();
    assert_eq!(update(&dir, &disk, &plan()), Done::Busy);
}

#[test]
fn the_real_disk() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    fs::create_dir_all(home.join("a/b")).unwrap();
    fs::write(home.join("a/b/tea.txt"), "123").unwrap();
    fs::write(home.join("a").join(OsStr::from_bytes(b"odd\xFF")), "").unwrap();
    std::os::unix::fs::symlink("..", home.join("a/up")).unwrap();
    let plan = Plan { roots: vec![home.clone(), t.path().join("gone")], skip: vec![] };
    let go = || refresh(&t.path().join("index"), &Real, &plan, &HashSet::new(), false, &AtomicU64::new(0), &Cancel::default()).unwrap();
    go();
    let index = Index::read(&t.path().join("index")).unwrap();
    assert_eq!(index.entries, 5);
    assert_eq!(names(&index, "tea size:<1kb", &home, &[]), ["a/b/tea.txt"]);
    assert!(index.entry_of(&home.join("a").join(OsStr::from_bytes(b"odd\xFF"))).is_some());
    fs::remove_file(home.join("a/b/tea.txt")).unwrap();
    go();
    assert_eq!(names(&Index::read(&t.path().join("index")).unwrap(), "tea", &home, &[]), Vec::<String>::new());
}

#[test]
fn drives_from_the_table() {
    let table = "/dev/n1 / btrfs rw 0 0\n/dev/n1 /home btrfs rw 0 0\n/dev/n1 /mnt/snapshots btrfs rw 0 0\n/dev/n0 /boot vfat rw 0 0\n/dev/sdb1 /data\\040two ext4 rw 0 0\n/dev/sdc1 /run/media/me/STICK vfat rw 0 0\n\
        nas:/x /srv/nas nfs4 rw 0 0\nproc /proc proc rw 0 0\ntmpfs /tmp tmpfs rw 0 0\n/dev/loop1 /snap/x squashfs ro 0 0";
    let (places, stop) = from_table(table, Path::new("/home/me"), |d| d == "/dev/sdc1");
    let found: Vec<_> = places.iter().map(|p| (p.path.to_str().unwrap(), p.kind)).collect();
    assert_eq!(found, [("/home/me", PlaceKind::Home), ("/data two", PlaceKind::Drive), ("/run/media/me/STICK", PlaceKind::Removable), ("/srv/nas", PlaceKind::Network)]);
    assert!(stop.contains(Path::new("/proc")) && stop.contains(Path::new("/data two")));
}
