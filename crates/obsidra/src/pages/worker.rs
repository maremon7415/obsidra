//! The process that reads the file: `obsidra --page-worker KIND FILE`. It answers one question after the other, and may die of any of them.

use super::{Answer, Ask, More, Opened, Picture, Put, Text, comic::Comic, notes::{Field, Seen}, pdf::Paper, words};
use std::io::{BufRead, Write};
use std::os::fd::AsRawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

pub trait Doc {
    fn sizes(&mut self) -> Vec<[f32; 2]>;
    fn more(&mut self) -> More;
    fn draw(&mut self, page: usize, turn: u8, scale: f32, put: Put) -> Option<Picture>;
    fn text(&mut self, page: usize, turn: u8) -> Option<Text>;
    fn notes(&mut self, _page: usize) -> Vec<Seen> {
        vec![]
    }
    fn fields(&mut self) -> Vec<Field> {
        vec![]
    }
}

pub fn open(kind: &str, file: &Path, password: &str) -> Result<Box<dyn Doc>, Opened> {
    if kind == "comic" { Ok(Box::new(Comic::open(file, password)?)) } else { Ok(Box::new(Paper::open(file, password)?)) }
}

/// What deeply nested files need.
const STACK: usize = 128 << 20;
/// Words kept for the next search.
const KEEP: usize = 32 << 20;

pub fn run() -> bool {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    let [kind, file] = &args[..] else { return false };
    let (kind, file) = (kind.to_string_lossy().into_owned(), std::path::PathBuf::from(file));
    std::thread::Builder::new().stack_size(STACK).spawn(move || serve(&kind, &file)).is_ok_and(|t| t.join().is_ok())
}

/// The first page to fit `px`, for a thumbnail.
pub fn first(file: &Path, kind: &str, px: i32) -> Option<Picture> {
    let (file, kind) = (file.to_owned(), kind.to_owned());
    let draw = move || {
        let mut doc = open(&kind, &file, "").ok()?;
        let [w, h] = *doc.sizes().first()?;
        // Of a long strip the top says more than a thread of all of it.
        let h = if h > w * 2.5 { w * 1.5 } else { h };
        let scale = px as f32 / w.max(h).max(1.0);
        doc.draw(0, 0, scale, Put { x: 0, y: 0, w: (w * scale).round().max(1.0) as u32, h: (h * scale).round().max(1.0) as u32 }).filter(|p| !p.poor)
    };
    std::thread::Builder::new().stack_size(STACK).spawn(draw).ok()?.join().ok()?
}

fn serve(kind: &str, file: &Path) {
    let mut doc: Option<Box<dyn Doc>> = None;
    let mut texts = Default::default();
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Some(ask) = line.ok().and_then(|l| serde_json::from_str::<Ask>(&l).ok()) else { return };
        let answered = catch_unwind(AssertUnwindSafe(|| answer(&mut doc, &mut texts, kind, file, ask)));
        let (answer, bytes) = answered.ok().flatten().unwrap_or((Answer::Failed, vec![]));
        let mut head = serde_json::to_vec(&answer).unwrap_or_default();
        head.push(b'\n');
        if out.write_all(&head).and_then(|()| out.write_all(&bytes)).and_then(|()| out.flush()).is_err() {
            return;
        }
    }
}

type Texts = (std::collections::HashMap<usize, String>, usize);

fn answer(doc: &mut Option<Box<dyn Doc>>, texts: &mut Texts, kind: &str, file: &Path, ask: Ask) -> Option<(Answer, Vec<u8>)> {
    if let Ask::Open { password } = ask {
        let opened = match open(kind, file, &password) {
            Ok(mut made) => {
                let sizes = made.sizes().into_iter().map(|s| s.map(|n| if n.is_finite() { n.clamp(1.0, 20_000.0) } else { 600.0 })).collect();
                *doc = Some(made);
                Opened::Ready(sizes)
            }
            Err(why) => why,
        };
        return Some((Answer::Opened(opened), vec![]));
    }
    let doc = doc.as_mut()?;
    let answer = match ask {
        Ask::Open { .. } => return None,
        Ask::More => Answer::More(doc.more()),
        Ask::Draw { page, turn, scale, put } => {
            let made = doc.draw(page, turn, scale, put)?;
            return Some((Answer::Picture { w: made.w, h: made.h, poor: made.poor }, made.rgb));
        }
        Ask::Text { page, turn } => Answer::Text(doc.text(page, turn)?),
        Ask::Notes { page } => Answer::Notes(doc.notes(page)),
        Ask::Fields => Answer::Fields(doc.fields()),
        Ask::Find { from, to, turn, words } => {
            let mut page = |n: usize| {
                if let Some(known) = texts.0.get(&n) && words::find(known, &words).is_empty() {
                    return vec![];
                }
                // One page that breaks does not end the search.
                let Some(t) = catch_unwind(AssertUnwindSafe(|| doc.text(n, turn))).ok().flatten() else { return vec![] };
                let found = words::find(&t.text, &words).into_iter().map(|(a, b)| words::spans(&t.boxes, a, b)).collect();
                if texts.1 + t.text.len() < KEEP && !texts.0.contains_key(&n) {
                    texts.1 += t.text.len();
                    texts.0.insert(n, t.text);
                }
                found
            };
            Answer::Found((from..to).map(&mut page).collect())
        }
    };
    Some((answer, vec![]))
}

/// How much memory this process has in use.
pub fn memory() -> usize {
    let pages = std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| s.split(' ').nth(1)?.parse::<usize>().ok());
    pages.unwrap_or(0) * 4096
}

pub struct Mapped(*const u8, usize);

// SAFETY: nothing writes through the pointer, and it stays valid until the value is dropped.
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: a mapping of this many bytes that is never written here. A file cut short meanwhile ends this process,
        // which its parent expects of it.
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: what `map` got from the system.
        unsafe { libc::munmap(self.0 as *mut _, self.1) };
    }
}

/// The file without reading it, so a large one opens at once and costs no memory of its own.
pub fn map(file: &Path) -> std::io::Result<Arc<Mapped>> {
    let file = std::fs::File::open(file)?;
    let size = file.metadata()?.len() as usize;
    if size == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    // SAFETY: a new private mapping of an open file; the result is checked.
    let at = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
    if at == libc::MAP_FAILED { Err(std::io::Error::last_os_error()) } else { Ok(Arc::new(Mapped(at as *const u8, size))) }
}
