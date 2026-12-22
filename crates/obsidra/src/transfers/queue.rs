//! Big copies on the same drive run one after the other: two at once make a disk jump back and forth
//! and both take longer. Also remembers what was being copied, for the start after a crash.

use obsidra_core::ops::{self, Control, Request, Start, sys};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Less than this is over before anyone could wait for it.
const SMALL: u64 = 32 << 20;

struct Ticket {
    id: u64,
    drives: [PathBuf; 2],
    running: bool,
}

#[derive(Default)]
struct Line(Vec<Ticket>);

impl Line {
    /// The first in line on its drives goes; a running one blocks everybody who needs its drives.
    fn may_run(&self, id: u64) -> bool {
        let Some(at) = self.0.iter().position(|t| t.id == id) else { return true };
        let me = &self.0[at];
        me.running || !self.0.iter().enumerate().any(|(i, t)| i != at && (t.running || i < at) && t.drives.iter().any(|d| me.drives.contains(d)))
    }

    /// Before the waiting one ahead of it.
    fn sooner(&mut self, id: u64) {
        if let Some(at) = self.0.iter().position(|t| t.id == id)
            && let Some(ahead) = self.0[..at].iter().rposition(|t| !t.running)
        {
            self.0.swap(at, ahead);
        }
    }

    fn can_be_sooner(&self, id: u64) -> bool {
        self.0.iter().filter(|t| !t.running).position(|t| t.id == id).is_some_and(|at| at > 0)
    }
}

static LINE: Mutex<Line> = Mutex::new(Line(vec![]));
static MOVED: Condvar = Condvar::new();

fn line() -> MutexGuard<'static, Line> {
    LINE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Blocks a worker until it is this job's turn. True when it had to wait.
fn wait(id: u64, start: &Start, control: &Control) -> bool {
    if start.bytes < SMALL {
        return false;
    }
    let drives = [sys::drive(start.from.parent().unwrap_or(start.from)), sys::drive(start.to)];
    let mut line = line();
    line.0.push(Ticket { id, drives, running: false });
    let mut waited = false;
    while !line.may_run(id) && !control.canceller().is_cancelled() {
        waited = true;
        line = MOVED.wait_timeout(line, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
    }
    line.0.iter_mut().filter(|t| t.id == id).for_each(|t| t.running = true);
    waited
}

pub fn leave(id: u64) {
    line().0.retain(|t| t.id != id);
    MOVED.notify_all();
}

pub fn is_waiting(id: u64) -> bool {
    line().0.iter().any(|t| t.id == id && !t.running)
}

/// Does not wait for its turn.
pub fn start_now(id: u64) {
    line().0.iter_mut().filter(|t| t.id == id).for_each(|t| t.running = true);
    MOVED.notify_all();
}

pub fn sooner(id: u64) {
    line().sooner(id);
    MOVED.notify_all();
}

pub fn can_be_sooner(id: u64) -> bool {
    line().can_be_sooner(id)
}

// ---- after a crash

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unfinished {
    pid: u32,
    pub transfer: Transfer,
    #[serde(skip)]
    file: PathBuf,
}

/// The two requests that are worth going on with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transfer {
    #[serde(with = "obsidra_core::wire::list")]
    pub sources: Vec<PathBuf>,
    #[serde(with = "obsidra_core::wire")]
    pub to: PathBuf,
    pub moving: bool,
}

impl Transfer {
    fn of(request: &Request) -> Option<Self> {
        let (sources, to, moving) = match request {
            Request::Copy { sources, to } => (sources, to.clone(), false),
            Request::Move { sources, to } => (sources, to.clone(), true),
            _ => return None,
        };
        Some(Transfer { sources: sources.clone(), to, moving })
    }

    pub fn request(&self) -> Request {
        let (sources, to) = (self.sources.clone(), self.to.clone());
        if self.moving { Request::Move { sources, to } } else { Request::Copy { sources, to } }
    }
}

fn folder() -> PathBuf {
    crate::settings::config_dir().join("unfinished")
}

/// Runs `request` when its turn comes, with a note on the disk for as long as it takes.
pub fn run(id: u64, request: &Request, control: &Control, ask: &super::Ask, queued: bool) -> ops::Report {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let note = Transfer::of(request).map(|transfer| {
        let pid = std::process::id();
        let file = folder().join(format!("{pid}-{}.json", NEXT.fetch_add(1, Relaxed)));
        Unfinished { pid, transfer, file }
    });
    let gate = {
        let (note, control) = (note.clone(), control.clone());
        move |start: &Start| {
            let waited = queued && wait(id, start, &control);
            if let Some(note) = note.as_ref().filter(|_| start.bytes >= SMALL) {
                // Only a comfort after a crash, so no reason to stop a copy.
                let _ = std::fs::create_dir_all(folder()).and_then(|()| std::fs::write(&note.file, serde_json::to_vec(note).expect("plain data")));
            }
            waited
        }
    };
    control.hold_at(gate);
    let report = ops::run(request, control, ask);
    // The gate knows the control, so they would keep each other forever.
    control.hold_at(|_| false);
    leave(id);
    if let Some(note) = note {
        // A drive that went away leaves the beginning of a big file there, for the next try.
        let _ = std::fs::remove_file(&note.file);
    }
    report
}

/// Copies that were cut off by a crash and left something behind, with those files and their size.
/// Reads the disk.
pub fn unfinished() -> Vec<(Unfinished, Vec<(PathBuf, u64)>)> {
    let read = |file: PathBuf| {
        let mut note: Unfinished = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
        note.file = file;
        // SAFETY: signal 0 only asks whether the process is there.
        let alive = unsafe { libc::kill(note.pid as i32, 0) } == 0 && note.pid != std::process::id();
        if alive && is_obsidra(note.pid) {
            return None;
        }
        let left = ops::leftovers(&note.transfer.to, note.pid);
        if left.is_empty() && note.transfer.to.is_dir() {
            let _ = std::fs::remove_file(&note.file);
        }
        (!left.is_empty()).then_some((note, left))
    };
    std::fs::read_dir(folder()).into_iter().flatten().flatten().filter_map(|e| read(e.path())).collect()
}

/// Numbers of processes are used again.
fn is_obsidra(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == "obsidra")
}

impl Unfinished {
    /// Removes what is left behind. With `keep` the start of a big file stays for the copy to go on with.
    pub fn clean(&self, left: &[(PathBuf, u64)], keep: bool) -> ops::Report {
        let resumable = |p: &Path| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{}r", ops::TEMP)));
        let gone: Vec<_> = left.iter().map(|l| l.0.clone()).filter(|p| !(keep && resumable(p))).collect();
        let report = if gone.is_empty() { ops::Report::default() } else { ops::run(&Request::Delete(gone), &Control::default(), &|_| unreachable!("deleting asks nothing")) };
        if report.failed.is_empty() {
            let _ = std::fs::remove_file(&self.file);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time_on_a_drive() {
        let ticket = |id, from: &str, to: &str, running| Ticket { id, drives: [from.into(), to.into()], running };
        let mut line = Line(vec![ticket(1, "a", "b", true), ticket(2, "b", "c", false), ticket(3, "c", "c", false), ticket(4, "d", "d", false)]);
        assert!(line.may_run(1) && line.may_run(4), "different drives do not wait for each other");
        assert!(!line.may_run(2) && !line.may_run(3));
        assert!(!line.can_be_sooner(2) && line.can_be_sooner(3));
        line.sooner(3);
        assert!(line.may_run(3) && !line.may_run(2));
        line.0.retain(|t| t.id != 1 && t.id != 3);
        assert!(line.may_run(2));
    }

    #[test]
    fn a_note_survives() {
        let transfer = Transfer { sources: vec!["/a b".into()], to: "/c".into(), moving: true };
        let note = Unfinished { pid: 7, transfer, file: PathBuf::new() };
        assert_eq!(serde_json::from_slice::<Unfinished>(&serde_json::to_vec(&note).unwrap()).unwrap(), note);
    }
}
