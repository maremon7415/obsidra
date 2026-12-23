//! SQLite databases, read with the system's own library, which is loaded when the first one is opened. Nothing is
//! ever written beside a database, no lock is taken that another program could wait for, and a file that sets traps
//! runs into limits.

use crate::Cancel;
use crate::doc::{Read, Trouble};
use crate::t;
use std::collections::VecDeque;
use std::ffi::{CString, c_char, c_int, c_void};
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// Rows that are read at once.
pub const PAGE: u32 = 128;
/// Letters of a cell that are shown. Copies have all of them.
const SHOWN: usize = 2000;
/// Rows of a view, or of a table without row numbers, which are kept as they come.
const MOST_KEPT: usize = 100_000;
const MOST_KEPT_BYTES: usize = 128 << 20;
const MOST_CACHED: usize = 48 << 20;
/// A database with changes in a file beside it is copied to be read, up to this size.
const MOST_COPIED: u64 = 1 << 30;
const MOST_TABLES: usize = 5000;

macro_rules! library {
    ($($name:ident: fn($($arg:ty),*) -> $out:ty;)*) => {
        #[allow(non_snake_case)]
        struct Lib {
            $($name: unsafe extern "C" fn($($arg),*) -> $out,)*
            config: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int,
        }

        impl Lib {
            fn load() -> Option<Lib> {
                // SAFETY: the types are those of sqlite3.h, which never change within version 3.
                unsafe {
                    let lib = libc::dlopen(c"libsqlite3.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                    if lib.is_null() {
                        return None;
                    }
                    $(let $name = libc::dlsym(lib, concat!("sqlite3_", stringify!($name), "\0").as_ptr().cast());
                    if $name.is_null() {
                        return None;
                    })*
                    let config = libc::dlsym(lib, c"sqlite3_db_config".as_ptr());
                    if config.is_null() {
                        return None;
                    }
                    Some(Lib { $($name: std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) -> $out>($name),)* config: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int>(config) })
                }
            }
        }
    };
}

type Progress = unsafe extern "C" fn(*mut c_void) -> c_int;

library! {
    open_v2: fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int;
    close_v2: fn(*mut c_void) -> c_int;
    prepare_v2: fn(*mut c_void, *const c_char, c_int, *mut *mut c_void, *mut *const c_char) -> c_int;
    step: fn(*mut c_void) -> c_int;
    finalize: fn(*mut c_void) -> c_int;
    bind_int64: fn(*mut c_void, c_int, i64) -> c_int;
    column_type: fn(*mut c_void, c_int) -> c_int;
    column_int64: fn(*mut c_void, c_int) -> i64;
    column_double: fn(*mut c_void, c_int) -> f64;
    column_text: fn(*mut c_void, c_int) -> *const u8;
    column_blob: fn(*mut c_void, c_int) -> *const u8;
    column_bytes: fn(*mut c_void, c_int) -> c_int;
    limit: fn(*mut c_void, c_int, c_int) -> c_int;
    progress_handler: fn(*mut c_void, c_int, Option<Progress>, *mut c_void) -> ();
}

fn lib() -> Read<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(Lib::load).as_ref().ok_or(Trouble::NoLibrary)
}

/// What stops a query: the user, who went on, or the clock.
struct Watch {
    stop: Cancel,
    until: Mutex<Option<Instant>>,
}

unsafe extern "C" fn watch(on: *mut c_void) -> c_int {
    // SAFETY: the connection that calls this owns the box behind the pointer.
    let watch = unsafe { &*on.cast::<Watch>() };
    let late = watch.until.lock().is_ok_and(|u| u.is_some_and(|u| Instant::now() > u));
    c_int::from(watch.stop.is_cancelled() || late)
}

struct Connection {
    lib: &'static Lib,
    db: *mut c_void,
    watch: Box<Watch>,
}

// SAFETY: opened with SQLITE_OPEN_FULLMUTEX, and used by one thread at a time all the same.
unsafe impl Send for Connection {}

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: every statement borrows the connection, so none is left.
        unsafe { (self.lib.close_v2)(self.db) };
    }
}

struct Statement<'a> {
    on: &'a Connection,
    raw: *mut c_void,
}

impl Drop for Statement<'_> {
    fn drop(&mut self) {
        // SAFETY: made by prepare and finalized once.
        unsafe { (self.on.lib.finalize)(self.raw) };
    }
}

/// How it went on: another row, the end, or an error.
#[derive(PartialEq, Clone, Copy)]
enum Step {
    Row,
    End,
    Wrong,
}

impl Connection {
    fn open(place: &Place, stop: Cancel) -> Read<Connection> {
        let lib = lib()?;
        let mut uri = b"file:".to_vec();
        for &b in place.file.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { uri.push(b) } else { uri.extend(format!("%{b:02X}").bytes()) }
        }
        // Immutable: no locks, no journal, no shared memory. When another program writes just then, a page may make no
        // sense, which is an error, and the window offers to read it again. A copy of our own may have all of that.
        uri.extend(if place.copy.is_some() { &b"?mode=rw"[..] } else { b"?mode=ro&immutable=1" });
        let uri = CString::new(uri).map_err(|_| Trouble::Missing)?;
        let flags = if place.copy.is_some() { 0x2 } else { 0x1 } | 0x40 | 0x1_0000;
        let mut db = std::ptr::null_mut();
        // SAFETY: plain C calls with pointers that live long enough; `db` is closed on drop even after an error.
        unsafe {
            let code = (lib.open_v2)(uri.as_ptr(), &mut db, flags, std::ptr::null());
            let made = Connection { lib, db, watch: Box::new(Watch { stop, until: Mutex::new(None) }) };
            if code != 0 || db.is_null() {
                return Err(Trouble::Missing);
            }
            // No extensions, no functions with side effects out of the schema, no writing to it.
            for (what, on) in [(1005, 0), (1010, 1), (1017, 0)] {
                (lib.config)(db, what, on as c_int, std::ptr::null_mut::<c_int>());
            }
            // Length, SQL, depth of expressions, attached files, workers.
            for (what, most) in [(0, 256 << 20), (1, 4 << 20), (3, 200), (7, 0), (11, 0)] {
                (lib.limit)(db, what, most);
            }
            (lib.progress_handler)(db, 2000, Some(watch), (&raw const *made.watch).cast_mut().cast());
            // Mapped memory would crash us when another program shortens the file.
            for pragma in ["mmap_size=0", "query_only=1", "cell_size_check=1", "cache_size=-8000", "temp_store=2"] {
                made.each(&format!("PRAGMA {pragma}"), |_| true)?;
            }
            Ok(made)
        }
    }

    fn within(&self, time: Option<Duration>) {
        if let Ok(mut until) = self.watch.until.lock() {
            *until = time.map(|t| Instant::now() + t);
        }
    }

    fn prepare(&self, sql: &str) -> Read<Statement<'_>> {
        let sql = CString::new(sql).map_err(|_| Trouble::Damaged)?;
        let mut raw = std::ptr::null_mut();
        // SAFETY: the text ends with a zero; the statement is finalized on drop.
        let code = unsafe { (self.lib.prepare_v2)(self.db, sql.as_ptr(), -1, &mut raw, std::ptr::null_mut()) };
        if code != 0 || raw.is_null() { Err(Trouble::Damaged) } else { Ok(Statement { on: self, raw }) }
    }

    /// Every row until the visitor has enough.
    fn each(&self, sql: &str, mut visit: impl FnMut(&Statement) -> bool) -> Read<()> {
        let statement = self.prepare(sql)?;
        loop {
            match statement.step() {
                Step::Row => if !visit(&statement) {
                    return Ok(());
                },
                Step::End => return Ok(()),
                Step::Wrong => return Err(Trouble::Damaged),
            }
        }
    }
}

impl Statement<'_> {
    fn step(&self) -> Step {
        // SAFETY: a live statement.
        match unsafe { (self.on.lib.step)(self.raw) } { 100 => Step::Row, 101 => Step::End, _ => Step::Wrong }
    }

    fn bind(&self, at: c_int, n: i64) {
        // SAFETY: a live statement; a wrong place is only an error code.
        unsafe { (self.on.lib.bind_int64)(self.raw, at, n) };
    }

    fn number(&self, column: usize) -> i64 {
        // SAFETY: a live statement that stands on a row, as below.
        unsafe { (self.on.lib.column_int64)(self.raw, column as c_int) }
    }

    fn bytes(&self, column: usize, text: bool) -> &[u8] {
        let (lib, column) = (self.on.lib, column as c_int);
        // SAFETY: the pointer first, then the length, as the manual says; both hold until the next step.
        unsafe {
            let at = if text { (lib.column_text)(self.raw, column) } else { (lib.column_blob)(self.raw, column) };
            let len = (lib.column_bytes)(self.raw, column).max(0) as usize;
            if at.is_null() || len == 0 { &[] } else { std::slice::from_raw_parts(at, len) }
        }
    }

    fn text(&self, column: usize) -> String {
        String::from_utf8_lossy(self.bytes(column, true)).into_owned()
    }

    fn cell(&self, column: usize) -> Cell {
        let (lib, at) = (self.on.lib, column as c_int);
        // SAFETY: as above. The length of a blob alone does not fill it in.
        unsafe {
            match (lib.column_type)(self.raw, at) {
                1 => Cell::Whole((lib.column_int64)(self.raw, at)),
                2 => Cell::Real((lib.column_double)(self.raw, at)),
                3 => Cell::Text(self.text(column).into()),
                4 => Cell::Data((lib.column_bytes)(self.raw, at).max(0) as u64),
                _ => Cell::Null,
            }
        }
    }
}

/// The value of a cell. Of data only the length is ever read.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Whole(i64),
    Real(f64),
    Text(Arc<str>),
    Data(u64),
}

impl Cell {
    pub fn text(&self) -> String {
        match self {
            Cell::Null | Cell::Data(_) => String::new(),
            Cell::Whole(n) => n.to_string(),
            // What is behind the 15th digit is noise: 2.22, not 2.2199999999999998.
            Cell::Real(n) => format!("{n:.14e}").parse::<f64>().unwrap_or(*n).to_string(),
            Cell::Text(t) => t.to_string(),
        }
    }

    pub fn number(&self) -> Option<f64> {
        match self { Cell::Whole(n) => Some(*n as f64), Cell::Real(n) => Some(*n), _ => None }
    }

    fn weight(&self) -> usize {
        24 + if let Cell::Text(t) = self { t.len() } else { 0 }
    }
}

/// Where the database is read from: itself, or a private copy together with the changes beside it.
#[derive(Debug)]
struct Place {
    file: PathBuf,
    copy: Option<PathBuf>,
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Some(dir) = &self.copy {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Column {
    pub name: String,
    pub kind: String,
    pub key: bool,
    pub needed: bool,
    pub usual: String,
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    pub name: String,
    pub view: bool,
    /// How it was made, with its indexes.
    pub sql: Vec<String>,
}

#[derive(Debug)]
pub struct Database {
    place: Arc<Place>,
    pub tables: Vec<Table>,
    /// What the user should know about what is seen.
    pub note: Option<&'static str>,
}

/// A name in SQL, whatever is in it.
fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// Whether a file is a database, by its first bytes.
pub fn is_database(path: &Path) -> bool {
    super::head(path, 16).is_ok_and(|h| h == b"SQLite format 3\0")
}

fn place(path: &Path) -> (Place, Option<&'static str>) {
    let state = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.len(), m.modified().ok()));
    let here = Place { file: path.into(), copy: None };
    let journal = beside(path, "-journal");
    if state(&journal).is_some_and(|s| s.0 > 512) {
        return (here, Some(t!("Another app is changing this database, or was stopped while it did. What is shown may not fit together.")));
    }
    let log = beside(path, "-wal");
    let Some(size) = state(&log).filter(|s| s.0 > 32).zip(state(path)).map(|(a, b)| a.0 + b.0) else { return (here, None) };
    let late = Some(t!("The newest changes are still in a file beside this database, and are not shown."));
    if size > MOST_COPIED {
        return (here, late);
    }
    // The library would make files beside the user's to read these changes. So it gets a copy.
    for _ in 0..4 {
        let before = (state(path), state(&log));
        let Ok(copy) = crate::archive::cache_file("db", b"") else { break };
        let made = Place { copy: copy.parent().map(Into::into), file: copy };
        let done = std::fs::copy(path, &made.file).and_then(|_| std::fs::copy(&log, beside(&made.file, "-wal")));
        if done.is_err() {
            break;
        }
        if before == (state(path), state(&log)) {
            return (made, None);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    (here, late)
}

impl Database {
    pub fn open(path: &Path) -> Read<Database> {
        if super::head(path, 16)? != b"SQLite format 3\0" {
            return Err(Trouble::Damaged);
        }
        let (place, note) = place(path);
        let place = Arc::new(place);
        let on = Connection::open(&place, Cancel::default())?;
        on.within(Some(Duration::from_secs(10)));
        let mut tables: Vec<Table> = vec![];
        on.each("SELECT type, name, sql FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'", |row| {
            tables.push(Table { view: row.text(0) == "view", name: row.text(1), sql: vec![row.text(2)] });
            tables.len() < MOST_TABLES
        })?;
        tables.sort_by_cached_key(|t| (t.view, t.name.to_lowercase()));
        let mut left = 20_000;
        on.each("SELECT tbl_name, sql FROM sqlite_master WHERE type IN ('index', 'trigger') AND sql IS NOT NULL", |row| {
            let of = row.text(0);
            if let Some(table) = tables.iter_mut().find(|t| t.name == of) {
                table.sql.push(row.text(1));
            }
            left -= 1;
            left > 0
        })?;
        Ok(Database { place, tables, note })
    }

    /// How many rows each table has, one after the other. A view may take for ever to count, so it is left out.
    pub fn count(&self, stop: &Cancel, mut tell: impl FnMut(usize, u64)) {
        let Ok(on) = Connection::open(&self.place, stop.clone()) else { return };
        for (i, table) in self.tables.iter().enumerate().filter(|t| !t.1.view) {
            let _ = on.each(&format!("SELECT count(*) FROM {}", name(&table.name)), |row| {
                tell(i, row.number(0) as u64);
                false
            });
            if stop.is_cancelled() {
                return;
            }
        }
    }

    pub fn columns(&self, table: usize) -> Read<Vec<Column>> {
        columns(&Connection::open(&self.place, Cancel::default())?, &self.tables.get(table).ok_or(Trouble::Missing)?.name)
    }

    pub fn rows(&self, table: usize) -> Read<Arc<Rows>> {
        let Table { name: table, view, .. } = self.tables.get(table).ok_or(Trouble::Missing)?.clone();
        let on = Connection::open(&self.place, Cancel::default())?;
        on.within(Some(Duration::from_secs(10)));
        let columns: Vec<String> = columns(&on, &table)?.into_iter().map(|c| c.name).collect();
        if columns.is_empty() {
            return Err(Trouble::Damaged);
        }
        // A column may have the name of the row number; one of the three is always free, or there is none.
        // A view has none, though older libraries say NULL instead of that.
        let free = |id: &&str| !view && !columns.iter().any(|c| c.eq_ignore_ascii_case(id));
        let id = ["rowid", "_rowid_", "oid"].into_iter().find(free).filter(|id| on.prepare(&format!("SELECT {id} FROM {}", name(&table))).is_ok());
        let mut plain = String::from(if view { "" } else { "NOT INDEXED" });
        if id.is_none() && !view {
            // Its rows lie in the order of its key, but some versions of SQLite read them in that of an index.
            let mut key = vec![];
            on.each(&format!("PRAGMA table_info({})", name(&table)), |row| {
                key.extend((row.number(5) > 0).then(|| (row.number(5), name(&row.text(1)))));
                true
            })?;
            key.sort();
            if !key.is_empty() {
                plain += " ORDER BY ";
                plain += &key.into_iter().map(|k| k.1).collect::<Vec<_>>().join(", ");
            }
        }
        Ok(Arc::new(Rows { place: self.place.clone(), table, columns, id, plain, on: Mutex::new(on), marks: RwLock::default(), kept: RwLock::default(), tall: AtomicU32::new(0), done: AtomicBool::new(false), state: RwLock::new(None), cache: Mutex::default() }))
    }
}

fn columns(on: &Connection, table: &str) -> Read<Vec<Column>> {
    let mut all = vec![];
    on.each(&format!("PRAGMA table_xinfo({})", name(table)), |row| {
        // 1 is a hidden column of a table that a module makes up.
        if row.number(6) != 1 {
            all.push(Column { name: row.text(1), kind: row.text(2), needed: row.number(3) != 0, usual: row.text(4), key: row.number(5) != 0 });
        }
        all.len() < 2000
    })?;
    Ok(all)
}

type Page = Arc<Vec<Vec<Cell>>>;

#[derive(Default)]
struct Cache {
    /// The newest last.
    pages: VecDeque<(u32, Page, usize)>,
    weight: usize,
}

/// The rows of a table or view, of which only those that are looked at are in memory.
pub struct Rows {
    place: Arc<Place>,
    pub table: String,
    pub columns: Vec<String>,
    /// What the row number is called, where there is one.
    id: Option<&'static str>,
    /// Keeps to the order of the table, which an index would change. Views have none.
    plain: String,
    on: Mutex<Connection>,
    /// The number of the first row of every page.
    marks: RwLock<Vec<i64>>,
    /// All rows, where they have no numbers.
    kept: RwLock<Vec<Vec<Cell>>>,
    tall: AtomicU32,
    done: AtomicBool,
    state: RwLock<Option<&'static str>>,
    cache: Mutex<Cache>,
}

impl Rows {
    pub fn tall(&self) -> u32 {
        self.tall.load(Relaxed)
    }

    pub fn done(&self) -> bool {
        self.done.load(Relaxed)
    }

    /// Why not all rows are there.
    pub fn trouble(&self) -> Option<&'static str> {
        *self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn list(&self, columns: std::ops::Range<usize>, whole: bool) -> String {
        // Data can be large, and nobody reads it here: zeros of the same length take no memory.
        self.columns[columns].iter().map(|c| {
            let c = name(c);
            let text = if whole { c.clone() } else { format!("substr({c}, 1, {SHOWN})") };
            format!("CASE typeof({c}) WHEN 'blob' THEN zeroblob(length({c})) WHEN 'text' THEN {text} ELSE {c} END")
        }).collect::<Vec<_>>().join(", ")
    }

    /// Finds out how many rows there are, and where they begin. Tells about it now and then.
    pub fn look(&self, stop: &Cancel, mut tell: impl FnMut()) {
        let Ok(on) = Connection::open(&self.place, stop.clone()) else { return };
        let (mut n, mut told) = (0u32, Instant::now());
        // The first screen at once, then not more often than anyone can see.
        let mut grown = |n: u32| {
            self.tall.store(n, Relaxed);
            if n <= PAGE || told.elapsed() > Duration::from_millis(100) {
                told = Instant::now();
                tell();
            }
        };
        let read = match self.id {
            Some(id) => on.each(&format!("SELECT {id} FROM {} {} ORDER BY {id}", name(&self.table), self.plain), |row| {
                if n.is_multiple_of(PAGE) {
                    self.marks.write().unwrap_or_else(|e| e.into_inner()).push(row.number(0));
                    if n > 0 {
                        grown(n);
                    }
                }
                n += 1;
                n < u32::MAX / 2
            }),
            None => {
                let mut weight = 0;
                on.within(Some(Duration::from_secs(60)));
                let mut full = false;
                let read = on.each(&format!("SELECT {} FROM {} {}", self.list(0..self.columns.len(), false), name(&self.table), self.plain), |row| {
                    let cells: Vec<Cell> = (0..self.columns.len()).map(|c| row.cell(c)).collect();
                    weight += cells.iter().map(Cell::weight).sum::<usize>();
                    self.kept.write().unwrap_or_else(|e| e.into_inner()).push(cells);
                    n += 1;
                    if n.is_multiple_of(PAGE) {
                        grown(n);
                    }
                    full = n as usize >= MOST_KEPT || weight > MOST_KEPT_BYTES;
                    !full
                });
                if full {
                    self.say(t!("Only the first rows are shown. There are more than can be kept at once."));
                }
                read
            }
        };
        self.tall.store(n, Relaxed);
        if read.is_err() && !stop.is_cancelled() {
            self.say(if n > 0 { t!("Only the first rows are shown. The rest can’t be read, or takes too long.") } else { t!("These rows can’t be read.") });
        }
        self.done.store(true, Relaxed);
        tell();
    }

    fn say(&self, text: &'static str) {
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = Some(text);
    }

    /// A row that is in memory.
    pub fn ready(&self, row: u32) -> Option<Vec<Cell>> {
        if self.id.is_none() {
            return self.kept.read().unwrap_or_else(|e| e.into_inner()).get(row as usize).cloned();
        }
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let at = cache.pages.iter().position(|p| p.0 == row / PAGE)?;
        let page = cache.pages.remove(at)?;
        let cells = page.1.get((row % PAGE) as usize).cloned();
        cache.pages.push_back(page);
        cells
    }

    /// Reads the page of a row into memory.
    pub fn fetch(&self, row: u32) {
        let n = row / PAGE;
        let Some(id) = self.id else { return };
        let Some(mark) = self.marks.read().unwrap_or_else(|e| e.into_inner()).get(n as usize).copied() else { return };
        let mut rows = vec![];
        {
            let on = self.on.lock().unwrap_or_else(|e| e.into_inner());
            on.within(Some(Duration::from_secs(10)));
            if let Ok(s) = on.prepare(&format!("SELECT {} FROM {} WHERE {id} >= ?1 ORDER BY {id} LIMIT {PAGE}", self.list(0..self.columns.len(), false), name(&self.table))) {
                s.bind(1, mark);
                while s.step() == Step::Row {
                    rows.push((0..self.columns.len()).map(|c| s.cell(c)).collect::<Vec<_>>());
                }
            }
        }
        // Rows that could not be read are empty, so that nobody asks for them for ever.
        rows.resize(PAGE as usize, vec![]);
        let weight = rows.iter().flatten().map(Cell::weight).sum::<usize>() + 1;
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.pages.retain(|p| p.0 != n);
        cache.pages.push_back((n, Arc::new(rows), weight));
        cache.weight = cache.pages.iter().map(|p| p.2).sum();
        while cache.weight > MOST_CACHED && cache.pages.len() > 2 {
            cache.weight -= cache.pages.pop_front().map_or(0, |p| p.2);
        }
    }

    /// These columns of these rows, with all their letters. The first number is the place in `rows`.
    pub fn each(&self, rows: impl Iterator<Item = u32>, columns: std::ops::Range<usize>, stop: &Cancel, mut visit: impl FnMut(u32, usize, &Cell)) {
        let mut rows = rows.enumerate().peekable();
        let from = columns.start.min(self.columns.len());
        let columns = from..columns.end.clamp(from, self.columns.len());
        let Some(id) = self.id else {
            let kept = self.kept.read().unwrap_or_else(|e| e.into_inner());
            for (at, row) in rows {
                if stop.is_cancelled() {
                    return;
                }
                kept.get(row as usize).into_iter().flatten().enumerate().skip(columns.start).take(columns.len()).for_each(|(c, cell)| visit(at as u32, c, cell));
            }
            return;
        };
        let Ok(on) = Connection::open(&self.place, stop.clone()) else { return };
        let sql = format!("SELECT {} FROM {} WHERE {id} >= ?1 ORDER BY {id} LIMIT -1 OFFSET ?2", self.list(columns.clone(), true), name(&self.table));
        while let Some((_, first)) = rows.peek().copied() {
            let Some(mark) = self.marks.read().unwrap_or_else(|e| e.into_inner()).get((first / PAGE) as usize).copied() else { return };
            let Ok(s) = on.prepare(&sql) else { return };
            s.bind(1, mark);
            s.bind(2, (first % PAGE) as i64);
            let mut next = first;
            while let Some((at, _)) = rows.next_if(|r| r.1 == next) {
                if stop.is_cancelled() || s.step() != Step::Row {
                    return;
                }
                columns.clone().for_each(|c| visit(at as u32, c, &s.cell(c - columns.start)));
                next += 1;
            }
        }
    }

    /// Writes the table as text with commas. NULL is empty, an empty text has its quotes, data is written as x'…'.
    pub fn export(&self, to: &Path, stop: &Cancel) -> anyhow::Result<()> {
        let on = Connection::open(&self.place, stop.clone())?;
        let part = to.with_file_name(format!(".obsidra-{}.part", std::process::id()));
        let write = || -> anyhow::Result<()> {
            let mut out = std::io::BufWriter::with_capacity(1 << 18, std::fs::OpenOptions::new().write(true).create_new(true).open(&part)?);
            let quote = |out: &mut Vec<u8>, text: &[u8]| {
                if text.is_empty() || text.iter().any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r')) || text.starts_with(b" ") || text.ends_with(b" ") {
                    out.push(b'"');
                    text.iter().for_each(|b| out.extend(if *b == b'"' { &b"\"\""[..] } else { std::slice::from_ref(b) }));
                    out.push(b'"');
                } else {
                    out.extend(text);
                }
            };
            let mut line = vec![];
            for (i, c) in self.columns.iter().enumerate() {
                line.extend((i > 0).then_some(b','));
                quote(&mut line, c.as_bytes());
            }
            line.extend(b"\r\n");
            out.write_all(&line)?;
            let mut wrong = None;
            let names = self.columns.iter().map(|c| name(c)).collect::<Vec<_>>().join(", ");
            let order = self.id.map(|id| format!(" ORDER BY {id}")).unwrap_or_default();
            let read = on.each(&format!("SELECT {names} FROM {} {}{order}", name(&self.table), self.plain), |row| {
                line.clear();
                for c in 0..self.columns.len() {
                    line.extend((c > 0).then_some(b','));
                    match row.cell(c) {
                        Cell::Null => {}
                        Cell::Text(_) => quote(&mut line, row.bytes(c, true)),
                        Cell::Data(_) => {
                            line.extend(b"x'");
                            row.bytes(c, false).iter().for_each(|b| line.extend([b"0123456789abcdef"[(b >> 4) as usize], b"0123456789abcdef"[(b & 15) as usize]]));
                            line.push(b'\'');
                        }
                        Cell::Real(n) => line.extend(n.to_string().bytes()),
                        number => line.extend(number.text().bytes()),
                    }
                }
                line.extend(b"\r\n");
                wrong = out.write_all(&line).err();
                wrong.is_none()
            });
            if let Some(wrong) = wrong {
                return Err(wrong.into());
            }
            read?;
            out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
            Ok(std::fs::rename(&part, to)?)
        };
        write().inspect_err(|_| _ = std::fs::remove_file(&part))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs SQL on a new file with the same library.
    fn make(path: &Path, sql: &str) -> bool {
        let Ok(lib) = lib() else { return false };
        let file = CString::new(path.as_os_str().as_bytes()).unwrap();
        let mut db = std::ptr::null_mut();
        unsafe { assert_eq!((lib.open_v2)(file.as_ptr(), &mut db, 0x6, std::ptr::null()), 0) };
        let on = Connection { lib, db, watch: Box::new(Watch { stop: Cancel::default(), until: Mutex::new(None) }) };
        for one in sql.split(";;") {
            on.each(one, |_| true).unwrap_or_else(|_| panic!("{one}"));
        }
        true
    }

    fn all(rows: &Rows) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        rows.each(0..rows.tall(), 0..99, &Cancel::default(), |r, _, c| {
            out.resize(r as usize + 1, String::new());
            out[r as usize] += &format!("{c:?}|");
        });
        out
    }

    #[test]
    fn tables_and_views() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a b?%.db");
        if !make(&path, "CREATE TABLE \"od\"\"d\"(rowid TEXT, \"b,c\" INTEGER PRIMARY KEY, d DEFAULT 'x' NOT NULL);;INSERT INTO \"od\"\"d\" VALUES('é', 5, x'0001ff'), (NULL, -9, 1.5), ('', 7, 'a\"b\nc');;CREATE VIEW v AS SELECT d FROM \"od\"\"d\";;CREATE TABLE w(k TEXT PRIMARY KEY, n) WITHOUT ROWID;;INSERT INTO w VALUES('b', 1), ('a', 2);;CREATE INDEX i ON w(n);;CREATE TABLE many(id INTEGER PRIMARY KEY, t);;WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 1000) INSERT INTO many SELECT x*3, 'row ' || x FROM c") {
            return;
        }
        let before: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        let db = Database::open(&path).unwrap();
        assert_eq!(db.tables.iter().map(|t| (t.name.as_str(), t.view, t.sql.len())).collect::<Vec<_>>(), [("many", false, 1), ("od\"d", false, 1), ("w", false, 2), ("v", true, 1)]);
        let columns = db.columns(1).unwrap();
        assert_eq!((columns[1].key, columns[2].needed, columns[2].usual.as_str()), (true, true, "'x'"));
        let mut counts = vec![];
        db.count(&Cancel::default(), |i, n| counts.push((i, n)));
        assert_eq!(counts, [(0, 1000), (1, 3), (2, 2)]);
        let rows = |i: usize| {
            let rows = db.rows(i).unwrap();
            rows.look(&Cancel::default(), || {});
            assert!(rows.done() && rows.trouble().is_none());
            rows
        };
        let odd = rows(1);
        assert_eq!(all(&odd), ["Null|Whole(-9)|Real(1.5)|", "Text(\"é\")|Whole(5)|Data(3)|", "Text(\"\")|Whole(7)|Text(\"a\\\"b\\nc\")|"]);
        assert_eq!(all(&rows(2)), ["Text(\"a\")|Whole(2)|", "Text(\"b\")|Whole(1)|"]);
        assert_eq!(rows(3).tall(), 3);
        let many = rows(0);
        assert_eq!((many.tall(), many.ready(999)), (1000, None));
        many.fetch(999);
        assert_eq!(many.ready(999).unwrap()[1], Cell::Text("row 1000".into()));
        let mut some = vec![];
        many.each([500, 501, 3].into_iter(), 0..1, &Cancel::default(), |at, _, v| some.push((at, v.text())));
        assert_eq!(some, [(0, "1503".into()), (1, "1506".into()), (2, "12".into())]);
        let out = t.path().join("out.csv");
        odd.export(&out, &Cancel::default()).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "rowid,\"b,c\",d\r\n,-9,1.5\r\né,5,x'0001ff'\r\n\"\",7,\"a\"\"b\nc\"\r\n");
        std::fs::remove_file(&out).unwrap();
        let after: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(before, after, "nothing is written beside the database");
    }

    #[test]
    fn hostile_databases() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.db");
        if !make(&path, "CREATE TABLE t(a, b);;WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 3000) INSERT INTO t SELECT x, hex(randomblob(20)) FROM c;;CREATE VIEW endless AS WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c) SELECT x FROM c WHERE x < 0;;CREATE VIEW extension AS SELECT load_extension('/tmp/x.so')") {
            return;
        }
        let db = Database::open(&path).unwrap();
        let at = |name: &str| db.tables.iter().position(|t| t.name == name).unwrap();
        // A query without an end stops when it is told to.
        let (rows, stop) = (db.rows(at("endless")), Cancel::default());
        stop.cancel();
        if let Ok(rows) = rows {
            rows.look(&stop, || {});
            assert_eq!(rows.tall(), 0);
        }
        if let Ok(rows) = db.rows(at("extension")) {
            rows.look(&Cancel::default(), || {});
            assert!(rows.tall() == 0 && rows.trouble().is_some());
        }
        // Damage anywhere is an error or fewer rows, never more.
        let good = std::fs::read(&path).unwrap();
        for seed in 1..60usize {
            let mut bad = good.clone();
            for k in 0..40 {
                let at = 16 + (seed * 7919 + k * 104_729) % (bad.len() - 16);
                bad[at] = (seed * 31 + k * 17) as u8;
            }
            if seed % 7 == 0 {
                bad.truncate(bad.len() / 2);
            }
            let path = t.path().join("bad.db");
            std::fs::write(&path, bad).unwrap();
            let Ok(db) = Database::open(&path) else { continue };
            for i in 0..db.tables.len().min(1) {
                let Ok(rows) = db.rows(i) else { continue };
                rows.look(&Cancel::default(), || {});
                rows.fetch(0);
                all(&rows);
            }
        }
        std::fs::write(&path, "SQLite format 3").unwrap();
        assert_eq!(Database::open(&path).unwrap_err(), Trouble::Damaged);
    }

    #[test]
    fn changes_beside_the_file() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.db");
        let Ok(lib) = lib() else { return };
        // A program that has the database open, with changes in its log.
        let file = CString::new(path.as_os_str().as_bytes()).unwrap();
        let mut db = std::ptr::null_mut();
        unsafe { (lib.open_v2)(file.as_ptr(), &mut db, 0x6, std::ptr::null()) };
        let on = Connection { lib, db, watch: Box::new(Watch { stop: Cancel::default(), until: Mutex::new(None) }) };
        for sql in ["PRAGMA journal_mode=WAL", "PRAGMA wal_autocheckpoint=0", "CREATE TABLE t(a)", "INSERT INTO t VALUES(1), (2)"] {
            on.each(sql, |_| true).unwrap();
        }
        let read = Database::open(&path).unwrap();
        let rows = read.rows(0).unwrap();
        rows.look(&Cancel::default(), || {});
        assert_eq!((rows.tall(), read.note), (2, None));
        // The other program can go on writing meanwhile.
        on.each("INSERT INTO t VALUES(3)", |_| true).unwrap();
        let copy = read.place.copy.clone().unwrap();
        drop((rows, read));
        assert!(!copy.exists(), "the copy is gone with the reader");
    }
}
