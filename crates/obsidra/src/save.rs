//! Small files of our own, written by a thread: while a large copy goes to the same disk, even those can take seconds.

use crate::settings::{config_dir, write_atomic};
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Waiting = (&'static str, Arc<Vec<u8>>);

struct Queue {
    /// By name, in the order they were given. One stays in here until it is on the disk.
    waiting: Mutex<Vec<Waiting>>,
    /// Whoever writes: two threads would mix up the order.
    writing: Mutex<()>,
    put: fn(&str, &[u8]) -> std::io::Result<()>,
}

static OURS: Queue = Queue::new(write_atomic);

/// Returns at once. When a file changes faster than the disk writes, only its last state gets there.
pub fn write(name: &'static str, bytes: Vec<u8>) {
    OURS.write(name, bytes);
}

/// What is in the file, or will be in a moment.
pub fn read(name: &str) -> Option<Vec<u8>> {
    OURS.waiting(name).or_else(|| std::fs::read(config_dir().join(name)).ok())
}

/// Comes back when everything is on the disk. Before the process ends or becomes another one, this has to be called.
pub fn finish() {
    OURS.finish();
}

fn hold<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Queue {
    const fn new(put: fn(&str, &[u8]) -> std::io::Result<()>) -> Self {
        Queue { waiting: Mutex::new(vec![]), writing: Mutex::new(()), put }
    }

    fn waiting(&self, name: &str) -> Option<Vec<u8>> {
        hold(&self.waiting).iter().find(|w| w.0 == name).map(|w| w.1.to_vec())
    }

    fn write(&'static self, name: &'static str, bytes: Vec<u8>) {
        let mut waiting = hold(&self.waiting);
        let idle = waiting.is_empty();
        waiting.retain(|w| w.0 != name);
        waiting.push((name, Arc::new(bytes)));
        drop(waiting);
        if idle && std::thread::Builder::new().name("save".into()).spawn(|| self.finish()).is_err() {
            self.finish();
        }
    }

    /// Works from any thread, so nothing is lost with the one that was started for it.
    fn finish(&self) {
        let _turn = hold(&self.writing);
        loop {
            let Some((name, bytes)) = hold(&self.waiting).first().cloned() else { return };
            if let Err(e) = (self.put)(name, &bytes) {
                // Not `eprintln`, which panics when nobody listens, and then the others would not be written.
                let _ = writeln!(std::io::stderr(), "obsidra: {name} was not saved: {e}");
            }
            hold(&self.waiting).retain(|w| !Arc::ptr_eq(&w.1, &bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    static DISK: Mutex<Vec<(String, Vec<u8>)>> = Mutex::new(vec![]);

    fn slow(name: &str, bytes: &[u8]) -> std::io::Result<()> {
        std::thread::sleep(Duration::from_millis(20));
        DISK.lock().unwrap().push((name.into(), bytes.into()));
        if name == "full" { Err(std::io::ErrorKind::StorageFull.into()) } else { Ok(()) }
    }

    #[test]
    fn the_last_state_of_every_file_is_written() {
        static QUEUE: Queue = Queue::new(slow);
        let started = Instant::now();
        for n in 0..=200u8 {
            QUEUE.write("a", vec![n]);
            QUEUE.write("full", vec![n]);
            QUEUE.write("b", vec![n]);
            assert_eq!(QUEUE.waiting("a"), Some(vec![n]));
        }
        assert!(started.elapsed() < Duration::from_secs(2));
        QUEUE.finish();
        let last = |name: &str| DISK.lock().unwrap().iter().rev().find(|w| w.0 == name).map(|w| w.1.clone());
        assert!(["a", "full", "b"].iter().all(|n| last(n) == Some(vec![200])));
        assert!(DISK.lock().unwrap().len() < 60 && QUEUE.waiting("a").is_none());
        // It begins again after a rest, and what a crashed thread left is written by whoever finishes.
        QUEUE.write("b", vec![7]);
        QUEUE.finish();
        assert_eq!(last("b"), Some(vec![7]));
        let _ = std::thread::spawn(|| {
            let _turn = QUEUE.writing.lock();
            hold(&QUEUE.waiting).push(("a", Arc::new(vec![8])));
            panic!("on purpose");
        }).join();
        QUEUE.finish();
        assert_eq!(last("a"), Some(vec![8]));
    }
}
