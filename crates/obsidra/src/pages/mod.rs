//! Files made of pages: PDF, comics, DjVu, PostScript and XPS. The file is read and its pages are drawn in processes of
//! our own in the sandbox, so one made to hurt costs a page and not the window. They stay warm while a `Book` is open and
//! are gone with it.

mod comic;
pub mod layout;
pub mod notes;
mod pdf;
mod tools;
pub mod view;
pub mod words;
pub mod worker;
pub mod write;

use crate::thumbs::sandbox::{Desk, end};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Left, top, width and height; in points from the top left of the page as it is turned.
pub type Rect = [f32; 4];

/// A part of a page, in pixels at the size it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Put {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Ask {
    Open { password: String },
    More,
    /// `scale` is pixels for a point.
    Draw { page: usize, turn: u8, scale: f32, put: Put },
    Text { page: usize, turn: u8 },
    /// The marks on a page.
    Notes { page: usize },
    /// The fields of a form.
    Fields,
    /// In these pages, the second not included.
    Find { from: usize, to: usize, turn: u8, words: String },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Opened(Opened),
    More(More),
    /// The pixels follow, three bytes each. `poor` when something on the page could not be drawn.
    Picture { w: u32, h: u32, poor: bool },
    Text(Text),
    Notes(Vec<notes::Seen>),
    Fields(Vec<notes::Field>),
    /// For each page, for each match, its boxes.
    Found(Vec<Vec<Vec<Rect>>>),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Opened {
    /// The width and height of every page in points.
    Ready(Vec<[f32; 2]>),
    Locked { wrong: bool },
    Broken,
    /// What to install, in words.
    Missing(String),
}

/// What is not needed for the first page.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct More {
    /// Empty when pages are only counted.
    pub labels: Vec<String>,
    pub outline: Vec<Mark>,
    pub facts: Vec<(String, String)>,
    /// The sizes, where only reading the whole file tells them.
    pub sizes: Vec<[f32; 2]>,
    /// Whether there are words to find and copy.
    pub text: bool,
    /// Why its pages can’t be changed.
    pub fixed: Option<String>,
    /// Whether marks can be put on them.
    pub marks: bool,
    /// Whether there is a form that can be filled in.
    pub form: bool,
    /// Somebody has signed it as it is.
    pub signed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub title: String,
    pub depth: u8,
    pub page: Option<usize>,
    pub y: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Text {
    pub text: String,
    /// One for each character.
    pub boxes: Vec<Rect>,
    pub links: Vec<Link>,
    /// Photos and such on the page, which keep their colours on dark paper.
    pub pictures: Vec<Rect>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub area: Rect,
    pub to: Target,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Target {
    Page { page: usize, y: f32 },
    Web(String),
}

pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
    pub poor: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Comic,
    Djvu,
    /// Turned into a PDF first.
    Print,
}

impl Kind {
    pub fn of(name: &str, mime: &str) -> Option<Kind> {
        let ending = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        Some(match (ending.as_str(), mime) {
            ("cbz" | "cbr" | "cb7" | "cbt", _) => Kind::Comic,
            ("djvu" | "djv", _) => Kind::Djvu,
            // Drawings of Illustrator have a PDF inside since 2000. Adobe reads something else in them, so they are only shown.
            ("ps" | "eps" | "ai" | "xps" | "oxps", _) => Kind::Print,
            ("pdf", _) | (_, "application/pdf") => Kind::Pdf,
            (_, "application/postscript") => Kind::Print,
            _ => return None,
        })
    }

    /// What it really is, from how it begins.
    pub fn look_at(self, file: &Path) -> Kind {
        if !matches!(self, Kind::Pdf | Kind::Print) {
            return self;
        }
        let mut head = [0; 8];
        let _ = std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut head));
        match &head {
            _ if head.starts_with(b"%PDF") => Kind::Pdf,
            _ if head.starts_with(b"%!PS") => Kind::Print,
            b"AT&TFORM" => Kind::Djvu,
            _ => self,
        }
    }
}

/// The first page of a file our own way does not read, for a thumbnail. An error when a program for it is missing.
pub fn first_by_tool(desk: &Desk, file: &Path, kind: Kind, px: i32) -> Result<Option<PathBuf>, ()> {
    match kind {
        Kind::Djvu => tools::djvu_first(desk, file, px),
        Kind::Print => match tools::to_pdf(desk, file, true, &|| false) {
            Ok(made) => Ok(Some(made)),
            Err(Opened::Missing(_)) => Err(()),
            Err(_) => Ok(None),
        },
        Kind::Pdf | Kind::Comic => Ok(None),
    }
}

/// A page that takes longer is given to the other program, or up.
const DRAW: Duration = Duration::from_secs(12);
const OPEN: Duration = Duration::from_secs(30);
/// Reading a whole comic or searching a stretch of pages.
const LONG: Duration = Duration::from_secs(60);
/// A drawing nobody waits for any more may still go on for this long.
const LEFT: Duration = Duration::from_millis(800);
/// The longest answer in words.
const SAID: usize = 64 << 20;
/// More pixels than this are not drawn at once.
pub const PIXELS: u64 = 40_000_000;

/// An open file of pages. Everything in it happens on threads of its own.
pub struct Book(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    bell: Condvar,
    desk: Option<Desk>,
}

struct State {
    file: PathBuf,
    kind: Kind,
    /// Kept in memory only, for a process that has to start again.
    password: String,
    jobs: Vec<Task>,
    closed: bool,
    /// Whether the worker processes can read it; else only the other program can.
    plain: bool,
    /// Sizes before turning, for the programs that draw a part of a page.
    sizes: Vec<[f32; 2]>,
    /// Pages the other program draws better.
    poor: HashSet<usize>,
}

struct Task {
    rank: Arc<AtomicI32>,
    ask: Ask,
    done: async_channel::Sender<(Answer, Vec<u8>)>,
}

/// The words of a PDF, for a search inside files. At most two at a time: each has processes of its own.
pub fn words_of(file: &Path, cancel: &obsidra_core::Cancel) -> Option<String> {
    const TIME: Duration = Duration::from_secs(10);
    static BUSY: Mutex<u8> = Mutex::new(0);
    static FREE: Condvar = Condvar::new();
    struct Turn;
    impl Drop for Turn {
        fn drop(&mut self) {
            *BUSY.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
            FREE.notify_one();
        }
    }
    *FREE.wait_while(BUSY.lock().unwrap_or_else(|e| e.into_inner()), |n| *n >= 2).unwrap_or_else(|e| e.into_inner()) += 1;
    let _turn = Turn;
    let until = Instant::now() + TIME;
    let gone = || cancel.is_cancelled() || Instant::now() > until;
    let book = Book::new(file, Kind::Pdf, None);
    let Opened::Ready(sizes) = book.open_now(&gone) else { return None };
    let words = book.read_now(sizes.len(), &gone);
    (!cancel.is_cancelled()).then_some(words)
}

/// Something asked for. Dropping it takes the question back.
pub struct Job {
    /// The lowest is next.
    pub rank: Arc<AtomicI32>,
    done: async_channel::Receiver<(Answer, Vec<u8>)>,
}

impl Job {
    pub async fn answer(self) -> (Answer, Vec<u8>) {
        self.done.recv().await.unwrap_or((Answer::Failed, vec![]))
    }
}

impl Book {
    /// `desk` is where the file lies, when it is one we made ourselves.
    pub fn new(file: &Path, kind: Kind, desk: Option<Desk>) -> Self {
        let state = State { file: file.into(), kind, password: String::new(), jobs: vec![], closed: false, plain: true, sizes: vec![], poor: HashSet::new() };
        let shared = Arc::new(Shared { state: Mutex::new(state), bell: Condvar::new(), desk: desk.or_else(Desk::new) });
        // A comic keeps what it read from the archive, so it is only worth one process.
        for _ in 0..if kind == Kind::Comic { 1 } else { 2 } {
            let shared = shared.clone();
            let _ = std::thread::Builder::new().name("pages".into()).spawn(move || shared.work());
        }
        Book(shared)
    }

    pub fn ask(&self, rank: i32, ask: Ask) -> Job {
        let (done, answer) = async_channel::bounded(1);
        let rank = Arc::new(AtomicI32::new(rank));
        let mut state = self.0.lock();
        state.jobs.retain(|t| !t.done.is_closed());
        state.jobs.push(Task { rank: rank.clone(), ask, done });
        drop(state);
        self.0.bell.notify_one();
        Job { rank, done: answer }
    }

    pub async fn open(&self, password: &str) -> Opened {
        match self.ask(i32::MIN, Ask::Open { password: password.into() }).answer().await.0 {
            Answer::Opened(o) => o,
            _ => Opened::Broken,
        }
    }

    /// The same for a thread that may wait.
    pub fn open_now(&self, gone: &dyn Fn() -> bool) -> Opened {
        let job = self.ask(i32::MIN, Ask::Open { password: String::new() });
        loop {
            match job.done.try_recv() {
                Ok((Answer::Opened(o), _)) => return o,
                Err(async_channel::TryRecvError::Empty) if !gone() => std::thread::sleep(Duration::from_millis(5)),
                _ => return Opened::Broken,
            }
        }
    }

    /// All words of the pages from `count`, as far as there was time, for a thread that may wait.
    fn read_now(&self, count: usize, gone: &dyn Fn() -> bool) -> String {
        let mut all = String::new();
        for page in 0..count {
            let job = self.ask(0, Ask::Text { page, turn: 0 });
            loop {
                match job.done.try_recv() {
                    Ok((Answer::Text(t), _)) => {
                        all.push_str(&t.text);
                        all.push('\n');
                        break;
                    }
                    Err(async_channel::TryRecvError::Empty) if !gone() => std::thread::sleep(Duration::from_millis(1)),
                    Err(async_channel::TryRecvError::Empty) => return all,
                    // One page that breaks does not end the search.
                    _ => break,
                }
            }
            if all.len() > SAID {
                break;
            }
        }
        all
    }

    pub async fn more(&self, rank: i32) -> More {
        match self.ask(rank, Ask::More).answer().await.0 {
            Answer::More(m) => m,
            _ => More::default(),
        }
    }

    pub async fn text(&self, rank: i32, page: usize, turn: u8) -> Text {
        match self.ask(rank, Ask::Text { page, turn }).answer().await.0 {
            Answer::Text(t) => t,
            _ => Text::default(),
        }
    }
}

impl Drop for Book {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.closed = true;
        state.jobs.clear();
        self.0.bell.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn next(&self) -> Option<Task> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            state.jobs.retain(|t| !t.done.is_closed());
            if let Some(at) = (0..state.jobs.len()).min_by_key(|&i| state.jobs[i].rank.load(Relaxed)) {
                return Some(state.jobs.remove(at));
            }
            state = self.bell.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// One thread with one process, which it starts when there is something to do.
    fn work(&self) {
        let mut helper = None;
        while let Some(task) = self.next() {
            let started = Instant::now();
            let gone = || self.lock().closed || (task.done.is_closed() && started.elapsed() > LEFT);
            let answer = match &task.ask {
                Ask::Open { password } => (Answer::Opened(self.open(&mut helper, password, &gone)), vec![]),
                Ask::Draw { page, turn, scale, put } => self.draw(&mut helper, *page, *turn, *scale, *put, &gone),
                ask => self.ask(&mut helper, ask, LONG, &gone).unwrap_or((Answer::Failed, vec![])),
            };
            let _ = task.done.send_blocking(answer);
        }
    }

    fn open(&self, helper: &mut Option<Helper>, password: &str, gone: &dyn Fn() -> bool) -> Opened {
        let (file, kind) = {
            let mut state = self.lock();
            state.password = password.into();
            // Names lie, or say nothing.
            state.kind = state.kind.look_at(&state.file);
            (state.file.clone(), state.kind)
        };
        let Some(desk) = &self.desk else { return Opened::Broken };
        let opened = match kind {
            Kind::Djvu => tools::djvu_sizes(desk, &file, gone),
            Kind::Print => match tools::to_pdf(desk, &file, false, gone) {
                Ok(made) => {
                    let mut state = self.lock();
                    (state.file, state.kind) = (made, Kind::Pdf);
                    drop(state);
                    return self.open(helper, password, gone);
                }
                Err(why) => why,
            },
            Kind::Pdf | Kind::Comic => {
                *helper = None;
                match self.ask(helper, &Ask::Open { password: password.into() }, OPEN, gone) {
                    Some((Answer::Opened(Opened::Broken) | Answer::Failed, _)) | None if kind == Kind::Pdf => tools::pdf_sizes(desk, &file, gone),
                    Some((Answer::Opened(o), _)) => o,
                    _ => Opened::Broken,
                }
            }
        };
        if let Opened::Ready(sizes) = &opened {
            let mut state = self.lock();
            state.plain = helper.is_some();
            state.sizes = sizes.clone();
            state.poor.clear();
        }
        opened
    }

    /// Asks the process. One that was there before and is suddenly gone may have died of something else, such as a full
    /// memory, so a new one is asked once more.
    fn ask(&self, helper: &mut Option<Helper>, ask: &Ask, limit: Duration, gone: &dyn Fn() -> bool) -> Option<(Answer, Vec<u8>)> {
        let (old, started) = (helper.is_some(), Instant::now());
        let answer = self.ask_once(helper, ask, limit, gone);
        if answer.is_none() && old && started.elapsed() < limit && !gone() { self.ask_once(helper, ask, limit, gone) } else { answer }
    }

    /// Starts it first when it is not there. None when it gave no answer and had to go.
    fn ask_once(&self, helper: &mut Option<Helper>, ask: &Ask, limit: Duration, gone: &dyn Fn() -> bool) -> Option<(Answer, Vec<u8>)> {
        let first = matches!(ask, Ask::Open { .. });
        if helper.is_none() {
            let (file, kind, password, plain) = {
                let s = self.lock();
                (s.file.clone(), s.kind, s.password.clone(), s.plain)
            };
            if !first && !plain {
                return None;
            }
            let mut made = Helper::start(self.desk.as_ref()?, &file, kind)?;
            if !first {
                let Some((Answer::Opened(Opened::Ready(_)), _)) = made.ask(&Ask::Open { password }, OPEN, gone) else { return None };
            }
            *helper = Some(made);
        }
        let answer = helper.as_mut()?.ask(ask, limit, gone);
        if answer.is_none() || (first && !matches!(answer, Some((Answer::Opened(Opened::Ready(_)), _)))) {
            *helper = None;
        }
        answer
    }

    fn draw(&self, helper: &mut Option<Helper>, page: usize, turn: u8, scale: f32, put: Put, gone: &dyn Fn() -> bool) -> (Answer, Vec<u8>) {
        const NOTHING: (Answer, Vec<u8>) = (Answer::Failed, vec![]);
        if put.w == 0 || put.h == 0 || put.w as u64 * put.h as u64 > PIXELS {
            return NOTHING;
        }
        let (file, kind, poor, open, size) = {
            let s = self.lock();
            (s.file.clone(), s.kind, !s.plain || s.poor.contains(&page), s.password.is_empty(), s.sizes.get(page).copied())
        };
        // A password would show in the list of processes.
        let other = || {
            let p = tools::draw(self.desk.as_ref()?, &file, kind, page, turn, scale, put, size?, gone)?;
            Some((Answer::Picture { w: p.w, h: p.h, poor: false }, p.rgb))
        };
        if poor && open && let Some(made) = other() {
            return made;
        }
        let whole = put.w as usize * put.h as usize * 3;
        let mine = self.ask(helper, &Ask::Draw { page, turn, scale, put }, DRAW, gone).filter(|(a, rgb)| matches!(a, Answer::Picture { w, h, .. } if (*w, *h) == (put.w, put.h)) && rgb.len() == whole);
        if gone() || poor || !open || kind != Kind::Pdf || matches!(mine, Some((Answer::Picture { poor: false, .. }, _))) {
            return mine.unwrap_or(NOTHING);
        }
        match other() {
            Some(made) => {
                self.lock().poor.insert(page);
                made
            }
            None => mine.unwrap_or(NOTHING),
        }
    }
}

/// This program again, reading one file in the sandbox.
struct Helper {
    child: Child,
    ahead: Vec<u8>,
}

impl Helper {
    fn start(desk: &Desk, file: &Path, kind: Kind) -> Option<Self> {
        let me = crate::bundle::me()?;
        let child = desk.stay(&me, &["--page-worker".into(), if kind == Kind::Comic { "comic" } else { "pdf" }.into(), file.into()], file).ok()?;
        Some(Helper { child, ahead: vec![] })
    }

    fn ask(&mut self, ask: &Ask, limit: Duration, gone: &dyn Fn() -> bool) -> Option<(Answer, Vec<u8>)> {
        let until = Instant::now() + limit;
        let mut line = serde_json::to_vec(ask).ok()?;
        line.push(b'\n');
        self.child.stdin.as_mut()?.write_all(&line).ok()?;
        let mut looked = 0;
        let at = loop {
            if let Some(at) = self.ahead[looked..].iter().position(|&b| b == b'\n') {
                break looked + at;
            }
            looked = self.ahead.len();
            if looked > SAID {
                return None;
            }
            self.more(until, gone)?;
        };
        let answer: Answer = serde_json::from_slice(&self.ahead[..at]).ok()?;
        self.ahead.drain(..=at);
        let size = match answer {
            Answer::Picture { w, h, .. } if w as u64 * h as u64 <= PIXELS => w as usize * h as usize * 3,
            Answer::Picture { .. } => return None,
            _ => 0,
        };
        self.ahead.reserve_exact(size.saturating_sub(self.ahead.len()));
        while self.ahead.len() < size {
            self.more(until, gone)?;
        }
        // It only speaks when asked, so there is nothing after it.
        Some((answer, std::mem::take(&mut self.ahead)))
    }

    /// Waits for the next bytes.
    fn more(&mut self, until: Instant, gone: &dyn Fn() -> bool) -> Option<()> {
        let out = self.child.stdout.as_mut()?;
        loop {
            let mut poll = libc::pollfd { fd: out.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd that outlives the call.
            let ready = unsafe { libc::poll(&mut poll, 1, 50) };
            if ready > 0 {
                break;
            }
            if Instant::now() > until || gone() {
                return None;
            }
        }
        let from = self.ahead.len();
        self.ahead.resize(from + (256 << 10), 0);
        let n = out.read(&mut self.ahead[from..]).unwrap_or(0);
        self.ahead.truncate(from + n);
        (n > 0).then_some(())
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        end(&mut self.child);
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;

    #[test]
    fn kinds_by_name_first() {
        assert_eq!(Kind::of("a.CBZ", "application/zip"), Some(Kind::Comic));
        assert_eq!(Kind::of("a.cbr", "application/pdf"), Some(Kind::Comic));
        assert_eq!(Kind::of("scan", "application/pdf"), Some(Kind::Pdf));
        assert_eq!(Kind::of("a.txt", "text/plain"), None);
    }
}
